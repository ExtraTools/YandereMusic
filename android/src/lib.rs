//! YandexMusicRS для Android: окно, системные вызовы и фон «Моей волны» поверх `yamusic-core`.

mod blob;
mod covers;
mod download;
mod home;
mod icons;
mod media;
mod mood;
mod navigation;
mod now;
mod original;
mod pages;
mod profile;
mod progress;
mod queue;
mod settings;
mod sys;
mod updates;
mod vector;
mod wave_gl;

use covers::Images;
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use yamusic_core::api::{self, auth, Api, Track};
use yamusic_core::config::{self, log};
use yamusic_core::data::assets;
use yamusic_core::diagnostics;
use yamusic_core::player::{After, Cmd, ListKind, Player, Repeat, Shared, SleepTimer, Source, Status};

slint::include_modules!();

#[path = "../../shared/announcements.rs"]
mod announcements;

// Одна отложенная перерисовка на окно. При частых событиях читаем уже свежий снимок.
struct Window {
    weak: slint::Weak<App>,
    pending: Arc<AtomicBool>,
    progress_pending: Arc<AtomicBool>,
}
static UI: Mutex<Option<Window>> = Mutex::new(None);
static PLAYER: OnceLock<Player> = OnceLock::new();
static VISIBLE: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn ui_weak() -> Option<slint::Weak<App>> {
    UI.lock().ok()?.as_ref().map(|w| w.weak.clone())
}

/// Номер привязки окна к аккаунту. Проверяем его и до постановки в очередь, и при обработке.
#[derive(Clone, Copy)]
struct Session(u64);

impl Session {
    fn current() -> Self {
        Self(GENERATION.load(Ordering::Acquire))
    }

    fn next() -> Self {
        Self(GENERATION.fetch_add(1, Ordering::AcqRel).wrapping_add(1))
    }

    fn spawn(f: impl FnOnce(Self) + Send + 'static) {
        let session = Self::current();
        std::thread::spawn(move || {
            if session.active() { f(session); }
        });
    }

    fn active(self) -> bool {
        self.0 == Self::current().0
    }

    fn post(self, f: impl FnOnce() + Send + 'static) {
        if self.active() {
            let _ = slint::invoke_from_event_loop(move || {
                if self.active() {
                    f();
                }
            });
        }
    }
}

fn request_refresh() {
    if !VISIBLE.load(Ordering::Acquire) {
        return;
    }
    let (weak, pending) = {
        let Ok(ui) = UI.lock() else { return };
        let Some(window) = ui.as_ref() else { return };
        if window.pending.swap(true, Ordering::AcqRel) { return; }
        (window.weak.clone(), window.pending.clone())
    };
    let queued = pending.clone();
    if slint::invoke_from_event_loop(move || {
        queued.store(false, Ordering::Release);
        if let Some(ui) = weak.upgrade() {
            ui.invoke_refresh();
        }
    }).is_err() {
        pending.store(false, Ordering::Release);
    }
}

static PLUS_WARNED: AtomicBool = AtomicBool::new(false);

/// Предупредить один раз за сессию, если нет подписки Яндекс Плюс.
pub(crate) fn warn_no_plus(s: &yamusic_core::player::Shared) {
    if s.status == Status::Ready && !s.has_plus && !PLUS_WARNED.swap(true, Ordering::Relaxed) {
        toast("Нет активной подписки Яндекс Плюс — сервер отдаёт рекламу вместо треков");
    }
}

/// Короткое сообщение над мини-плеером, с любого потока.
pub fn toast(text: impl Into<String>) {
    let text = text.into();
    let Some(weak) = ui_weak() else { return };
    Session::current().post(move || {
        let Some(ui) = weak.upgrade() else { return };
        ui.global::<Now>().set_toast(text.as_str().into());
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_secs(3), move || {
            if let Some(ui) = weak.upgrade() {
                if ui.global::<Now>().get_toast() == text.as_str() {
                    ui.global::<Now>().set_toast("".into());
                }
            }
        });
    });
}

thread_local! {
    static IMAGES: Images = Images::new();
}

#[no_mangle]
fn android_main(app: slint::android::AndroidApp) {
    // NativeActivity может создать новое окно, пока сервис продолжает воспроизведение.
    let Some(()) = sys::init(&app) else { return };
    static PANIC_HOOK: std::sync::Once = std::sync::Once::new();
    PANIC_HOOK.call_once(|| {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            diagnostics::panic_report(info);
            default(info);
        }));
    });
    config::init(config::resolve_app_dir(&sys::config_base()), sys::cache_base().join("yamusic-rs"), settings::SECRETS);
    // cpal на Android сам берёт 44,1 кГц. Пока выход не на частоте микшера, sinc не запускается,
    // а систему слышно: она пересчитывает поток быстрым ресемплером.
    let rate = match sys::output_sample_rate() {
        Some(rate) => rate,
        None => {
            log("частота устройства не прочиталась, берём 48 кГц");
            48_000
        }
    };
    yamusic_core::audio::output::set_device_rate(rate);
    if let Err(e) = slint::android::init_with_event_listener(app, on_lifecycle) {
        log(format!("slint: {e}"));
        return;
    }
    if let Err(e) = run() {
        log(format!("окно: {e}"));
    }
    VISIBLE.store(false, Ordering::Release);
    Session::next();
    *UI.lock().unwrap() = None;
}

/// При нехватке памяти освобождаем декодированные обложки, оставляя сжатые на диске.
fn on_lifecycle(event: &slint::android::android_activity::PollEvent<'_>) {
    use slint::android::android_activity::{MainEvent, PollEvent};
    // Изменение uiMode обрабатываем без пересоздания окна. При возврате
    // из настроек Android перечитываем также системный запрет анимаций.
    if matches!(event, PollEvent::Main(MainEvent::Resume { .. } | MainEvent::ConfigChanged { .. })) {
        if let Some(ui) = ui_weak().and_then(|weak| weak.upgrade()) {
            ui.set_system_motion(sys::animations_enabled());
            ui.global::<T>().set_font_scale(sys::font_scale());
            profile::refresh_display(&ui);
            profile::apply_theme(&ui);
            sys::set_light_bars(ui.get_light_status(), ui.get_light_navigation());
            if matches!(event, PollEvent::Main(MainEvent::Resume { .. })) && ui.get_logged_in() {
                profile::refresh_release_alerts(&ui);
            }
        }
    }
    match event {
        PollEvent::Main(MainEvent::Start | MainEvent::Resume { .. }) => {
            if !VISIBLE.swap(true, Ordering::AcqRel) {
                if let Some(ui) = ui_weak().and_then(|weak| weak.upgrade()) {
                    ui.set_foreground(true);
                }
                diagnostics::event("Окно", "На экране");
                if let Some(p) = PLAYER.get() { p.send(Cmd::Visible(true)); }
                updates::resume();
                // При возврате из файлового менеджера музыка могла измениться.
                if let Some(ui) = ui_weak().and_then(|weak| weak.upgrade()).filter(|ui| ui.get_logged_in()) {
                    download::refresh_on_return(&ui);
                }
            }
            request_refresh();
        }
        PollEvent::Main(MainEvent::Stop | MainEvent::Destroy) => {
            if matches!(event, PollEvent::Main(MainEvent::Destroy)) && sys::changing_configuration() {
                diagnostics::event("Окно", "Пересоздание");
                pages::recreation::retain();
            }
            if VISIBLE.swap(false, Ordering::AcqRel) {
                if let Some(ui) = ui_weak().and_then(|weak| weak.upgrade()) {
                    let pages = ui.global::<Pages>();
                    yamusic_core::player::DEVICE_PAGE.store(
                        pages.get_shown() && pages.get_device_mode() && ui.global::<Prof>().get_screen() == 0,
                        Ordering::Relaxed,
                    );
                    ui.set_foreground(false);
                }
                if let Some(p) = PLAYER.get() { p.send(Cmd::Visible(false)); }
            }
            diagnostics::event("Окно", "В фоне или закрыто");
            diagnostics::flush();
            settings::flush();
        }
        _ => {}
    }
    if let PollEvent::Main(MainEvent::LowMemory) = event {
        pages::trim();
        diagnostics::event("Память", "Система запросила очистку");
        IMAGES.with(|i| i.clear());
        // Полную очистку аллокатора запрашиваем только при нехватке памяти.
        // M_PURGE_ALL у scudo, Android 12+. На старых версиях вызов просто ничего не делает.
        const M_PURGE_ALL: i32 = -104;
        unsafe extern "C" {
            fn mallopt(param: i32, value: i32) -> i32;
        }
        unsafe { mallopt(M_PURGE_ALL, 0) };
    }
}

fn run() -> Result<(), slint::PlatformError> {
    let started = std::time::Instant::now();
    let ui = App::new()?;
    ui.set_system_motion(sys::animations_enabled());
    ui.global::<T>().set_font_scale(sys::font_scale());
    let session = Session::next();
    *UI.lock().unwrap() = Some(Window { weak: ui.as_weak(), pending: Arc::default(), progress_pending: Arc::default() });
    if let Some(top) = sys::status_bar_height() {
        ui.set_system_top(top);
    }
    let wave: Rc<RefCell<Option<wave_gl::Wave>>> = Default::default();
    let shader = Arc::new(OnceLock::new());
    install_wave(&ui, shader.clone(), wave.clone());
    load_assets(&ui, shader);

    let player = PLAYER.get_or_init(|| {
        let player = Player::spawn(Arc::new(|| {
            media::changed();
            request_refresh();
        }));
        player.send(Cmd::Volume(1.0));
        media::start(player.clone());
        player
    });
    {
        let (weak, p) = (ui.as_weak(), player.clone());
        ui.global::<Prof>().on_logout(move || {
            let Some(ui) = weak.upgrade() else { return };
            logout(&ui, &p);
        });
    }
    bind_player(&ui, player);
    // Чтение конфигурации и первая миграция ключей не задерживают первый кадр.
    ui.set_login_hint("Открываем приложение…".into());
    let weak = ui.as_weak();
    let navigation = pages::recreation::take();
    std::thread::spawn(move || {
        let cfg = settings::load();
        diagnostics::init(cfg.diagnostics);
        diagnostics::event("Запуск", concat!("Музыка ", env!("ANDROID_VERSION_NAME"), " · сборка ", env!("ANDROID_VERSION_CODE")));
        diagnostics::session(&cfg, started.elapsed());
        diagnostics::detail("Платформа", "Android", &[("API", sys::api_level() as u64)]);
        // Первый запуск HTTP и TLS не должен блокировать касания в Slint.
        let api = cfg.token.as_deref().map(|token| Arc::new(Api::new(token)));
        let staged = sys::cache_base().join("updates").read_dir()
            .is_ok_and(|mut entries| entries.next().is_some());
        let previous = updates::previous_version();
        let synced = yamusic_core::update::restored(env!("ANDROID_VERSION_NAME"), "android");
        session.post(move || {
            let Some(ui) = weak.upgrade() else { return };
            diagnostics::detail("Окно", "Инициализация профиля", &[
                ("Время от запуска мс", started.elapsed().as_millis() as u64),
                ("Восстановление", navigation.is_some() as u64),
            ]);
            profile::bind(&ui, player);
            navigation::bind(&ui, &cfg.android_tabs);
            updates::bind(&ui, staged, previous, synced);
            download::bind(&ui);
            api::QUALITY.store(cfg.quality, Ordering::Relaxed);
            ui.global::<Now>().set_quality(quality_index(cfg.quality));
            if let (Some(token), Some(api)) = (cfg.token, api) {
                let state = player.state();
                if state.status == Status::LoggedOut {
                    player.send(Cmd::Login(token));
                }
                logged_in(&ui, api, player);
                if let Some(navigation) = navigation {
                    let link = LINK_TARGET.lock().map_or(true, |pending| pending.is_some());
                    navigation.restore(&ui, &state, link);
                }
                ui.invoke_refresh();
            } else {
                start_login(&ui, player.clone());
            }
        });
    });
    ui.on_wheel_window(home::load_visible);
    {
        let p = player.clone();
        ui.on_play_wheel(move |i| {
            let Some(w) = home::wheel_item(i as usize) else { return };
            let source = match w.station() {
                Some(station) => Source::Seed { station, header: "Моя волна".into(), title: w.name },
                None => Source::Wave,
            };
            p.send(Cmd::Wave(source));
            p.send(Cmd::Resume);
        });
    }
    {
        let weak = ui.as_weak();
        let p = player.clone();
        ui.on_retry_login(move || {
            if let Some(ui) = weak.upgrade() {
                start_login(&ui, p.clone());
            }
        });
    }
    ui.on_open_login(|| sys::open_url("https://ya.ru/device"));

    // В фоне и на паузе таймер позиции стоит. Команды приходят через notify.
    let weak = ui.as_weak();
    let queue = queue::bind(&ui);
    ui.global::<Now>().on_retry_lyrics(now::retry_lyrics);
    ui.global::<Now>().on_playlist_window(now::playlist_window);
    let last_signal = std::cell::Cell::new(None);
    let timer = Rc::new(slint::Timer::default());
    ui.on_refresh(move || {
        timer.stop();
        let Some(ui) = weak.upgrade() else { return };
        if !VISIBLE.load(Ordering::Acquire) || !ui.get_logged_in() {
            return;
        }
        let state = player.state();
        // Обновление позиции не должно заново собирать строки качества.
        if last_signal.replace(state.signal) != state.signal {
            ui.global::<Now>().set_signal(state.signal.map_or_else(TrackSignal::default, now::track_signal));
        }
        sync(&ui, player, &state, &wave, &queue);
        let clock = progress::Clock::default();
        update_position(&ui, &clock, state.position, state.duration, state.sleep_timer.as_ref());
        // Ссылка из уведомления может прийти ещё до bind или входа по коду.
        // Забираем её только здесь, когда окно видно и обработчики уже подключены.
        let target = LINK_TARGET.lock().ok().and_then(|mut slot| slot.take());
        if let Some(target) = target {
            ui.invoke_reveal_link();
            if target == "updates" {
                let p = ui.global::<Prof>();
                p.set_save_dialog(false);
                ui.invoke_refocus();
                p.set_shortcut(true);
                p.set_screen(5);
                updates::open_from_notice(&ui);
            } else {
                pages::open(&target);
            }
        }
        if state.playing || state.sleep_timer.is_some() {
            let weak = ui.as_weak();
            let interval = if !state.playing { 1000 } else if ui.global::<Prof>().get_saving() { 500 } else { 200 };
            let handle = Rc::downgrade(&timer);
            timer.start(slint::TimerMode::Repeated, Duration::from_millis(interval), move || {
                let Some(ui) = weak.upgrade() else { return };
                if !VISIBLE.load(Ordering::Acquire) || !ui.get_logged_in() {
                    if let Some(timer) = handle.upgrade() { timer.stop(); }
                    return;
                }
                let (pos, duration, sleep) = player.progress();
                update_position(&ui, &clock, pos, duration, sleep.as_ref());
            });
        }
    });
    ui.on_light_bars_changed(sys::set_light_bars);
    sys::set_light_bars(ui.get_light_status(), ui.get_light_navigation());

    ui.run()
}

fn logged_in(ui: &App, api: Arc<Api>, player: &Player) {
    let images = IMAGES.with(|i| i.clone());
    home::start(ui, api.clone(), images.clone());
    download::login(api.clone(), player.clone());
    pages::start(ui, api.clone(), player.clone());
    now::start(ui, api.clone(), images);
    let p = player.clone();
    let a = api.clone();
    ui.global::<Now>().on_download(move || {
        let s = p.state();
        if let Some(t) = s.track.clone() {
            if t.from_device() { toast("Трек уже скачан"); return; }
            download::start(a.clone(), std::path::Path::new(""), yamusic_core::data::save::Naming::Plain, vec![t]);
            warn_no_plus(&s);
        }
    });
    profile::start(ui, api);
    ui.set_login_code("".into());
    ui.set_login_hint("".into());
    ui.set_login_retry(false);
    ui.set_logged_in(true);
}

fn logout(ui: &App, player: &Player) {
    Session::next();
    pages::forget_library();
    download::logout(ui);
    settings::clear_audio(false);
    PLUS_WARNED.store(false, Ordering::Relaxed);
    player.send(Cmd::Logout);
    let mut c = settings::load();
    if let Some(token) = c.token.clone() {
        std::thread::spawn(move || {
            if let Err(e) = auth::revoke(&token) {
                log(format!("выход: токен не отозван: {e}"));
            }
        });
    }
    c.forget_token();
    c.forget_refresh();
    c.token_expires = None;
    settings::save(c);
    ui.invoke_reveal_link();
    ui.set_started(false);
    ui.global::<Now>().on_download(|| {});
    profile::clear(ui);
    home::clear(ui);
    now::clear(ui);
    pages::clear(ui);
    IMAGES.with(|images| images.reset());
    ui.set_tab(0);
    ui.global::<Pages>().set_shown(false);
    start_login(ui, player.clone());
}

/// Кнопки плеера, шторок и плашки волны.
fn bind_player(ui: &App, player: &Player) {
    let now = ui.global::<Now>();
    let p = player.clone();
    now.on_play_pause(move || p.send(Cmd::PlayPause));
    let p = player.clone();
    now.on_next(move || p.send(Cmd::Next));
    let p = player.clone();
    now.on_prev(move || p.send(Cmd::Prev));
    let p = player.clone();
    now.on_like(move || {
        if let Some(t) = p.state().track {
            p.send(Cmd::LikeTrack(t, crate::download::on_like()));
        }
    });
    let p = player.clone();
    now.on_dislike(move || p.send(Cmd::Dislike(None)));
    let p = player.clone();
    let preview = player.clone();
    now.on_preview_time(move |f| now::time(preview.progress().1 * f).into());
    now.on_seek(move |f| {
        let s = p.state();
        if s.duration > 0.0 {
            p.seek(f.clamp(0.0, 1.0) * s.duration);
        }
    });
    let p = player.clone();
    now.on_toggle_repeat(move || {
        let next = match p.state().repeat {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        };
        p.send(Cmd::Repeat(next));
    });
    let p = player.clone();
    now.on_toggle_shuffle(move || p.send(Cmd::Shuffle(!p.state().shuffle)));
    let p = player.clone();
    now.on_track_wave(move || {
        let Some(t) = p.state().track else { return };
        if t.file_only() { toast("Для этого файла нет волны"); return; }
        p.send(Cmd::Wave(Source::Seed { station: format!("track:{}", t.id), header: "Моя волна по треку".into(), title: t.title }));
        p.send(Cmd::Resume);
    });
    let p = player.clone();
    now.on_share(move || {
        if let Some(t) = p.state().track {
            if t.file_only() { toast("Для этого файла нет ссылки"); return; }
            sys::share(&track_link(&t));
        }
    });
    let p = player.clone();
    now.on_trailer(move || {
        let (Some(t), Some(api)) = (p.state().track, now::api()) else { return };
        let Some(album) = t.album_id else { return };
        let p = p.clone();
        Session::spawn(move |session| match api.trailer(&format!("albums/{album}")) {
            Ok((title, tracks)) => session.post(move || {
                p.send(Cmd::PlayList { source: Source::List { kind: ListKind::Album, id: album, title }, tracks, start: 0, after: After::Wave(Source::Wave) });
                p.send(Cmd::Resume);
            }),
            Err(e) => log(format!("трейлер: {e}")),
        });
    });
    let p = player.clone();
    now.on_play_similar(move |i| {
        let tracks = now::similar();
        if (i as usize) < tracks.len() {
            p.send(Cmd::PlayList {
                source: Source::List { kind: ListKind::Tracks, id: String::new(), title: "Похожие треки".into() },
                tracks,
                start: i as usize,
                after: After::Wave(Source::Wave),
            });
            p.send(Cmd::Resume);
        }
    });
    let p = player.clone();
    now.on_add_to_playlist(move |i| {
        let (Some(t), Some((uid, list)), Some(api)) = (p.state().track, now::playlist(i as usize), now::api()) else { return };
        if t.file_only() { toast("Этот файл есть только на устройстве"); return; }
        crate::Session::spawn(move |session| {
            let result = api.add_to_playlist(&uid, &list.kind, &[t]);
            session.post(move || match result {
                Ok(()) => {
                    crate::toast(format!("Добавлено в «{}»", list.title));
                    now::reload_playlists();
                }
                Err(e) => crate::toast(format!("Не удалось добавить в плейлист: {e}")),
            });
        });
    });
    now.on_like_artist(|i| now::toggle_artist_like(i as usize));
    let p = player.clone();
    now.on_open_artist(move |i| {
        if i < 0 {
            pages::open_artists(&p.state().track.map(|t| t.artist_list).unwrap_or_default());
        } else if let Some(id) = now::artist_id(i) {
            pages::open(&format!("artist:{id}"));
        }
    });
    let p = player.clone();
    now.on_open_album(move || {
        if let Some(a) = p.state().track.and_then(|t| t.album_id) {
            pages::open(&format!("album:{a}"));
        }
    });
    let p = player.clone();
    now.on_open_source(move || {
        let Source::List { kind, id, .. } = p.state().source else { return };
        match kind {
            ListKind::Album => pages::open(&format!("album:{id}")),
            ListKind::Playlist => pages::open(&format!("playlist:{id}")),
            ListKind::Artist => pages::open(&format!("artist:{id}")),
            ListKind::Likes => pages::open("likes:"),
            ListKind::Tracks if id == "device" => pages::open_device(),
            ListKind::Tracks => {}
        }
    });
    let p = player.clone();
    now.on_back_to_wave(move || p.send(Cmd::BackToWave));
    let p = player.clone();
    now.on_jump(move |i| p.send(Cmd::Jump(i as usize)));
    let weak = ui.as_weak();
    now.on_set_quality(move |i| {
        let q = [3, 0, 1, 2][i.clamp(0, 3) as usize];
        api::QUALITY.store(q, std::sync::atomic::Ordering::Relaxed);
        let mut c = settings::load();
        c.quality = q;
        settings::save(c);
        if let Some(ui) = weak.upgrade() {
            ui.global::<Now>().set_quality(i);
        }
    });
    let p = player.clone();
    now.on_start_timer(move |minutes, end_of_track| {
        let timer = if end_of_track {
            p.state().track.map(|t| SleepTimer::AfterTrack(t.id))
        } else {
            Some(SleepTimer::At(Instant::now() + Duration::from_secs(minutes.max(1) as u64 * 60)))
        };
        p.send(Cmd::SetSleepTimer(timer));
    });
    let p = player.clone();
    now.on_stop_timer(move || p.send(Cmd::SetSleepTimer(None)));
    now.on_load_devices(now::load_devices);
    let p = player.clone();
    now.on_select_device(move |i| {
        let session = Session::current();
        if i < 0 {
            p.send(Cmd::TransferDevice(
                None,
                Box::new(move |res| session.post(move || match res {
                    Ok(()) => now::mark_active_device(None),
                    Err(e) => toast(format!("Не удалось переключить: {e}")),
                })),
            ));
            return;
        }
        let Some(dev) = now::device(i as usize) else { return };
        let (id, title) = (dev.id, dev.title);
        p.send(Cmd::TransferDevice(
            Some(id.clone()),
            Box::new(move |res| session.post(move || match res {
                Ok(()) => {
                    toast(format!("Воспроизведение переведено на «{title}»"));
                    now::mark_active_device(Some(&id));
                }
                Err(e) => toast(format!("Не удалось переключить: {e}")),
            })),
        ));
    });
}

/// Качество из настроек → пункт шторки. «Автоматическое» хранится как 3, на десктопе его нет.
fn quality_index(q: u8) -> i32 {
    match q {
        3 => 0,
        0 => 1,
        1 => 2,
        _ => 3,
    }
}

pub(crate) fn track_link(t: &Track) -> String {
    match &t.album_id {
        Some(a) => format!("https://music.yandex.ru/album/{a}/track/{}", t.id),
        None => format!("https://music.yandex.ru/track/{}", t.id),
    }
}

/// Изменение позиции не требует копирования трека или следующих 30 записей.
fn update_position(ui: &App, clock: &progress::Clock, position: f32, duration: f32, sleep: Option<&SleepTimer>) {
    let now = ui.global::<Now>();
    let fraction = if duration > 0.0 { (position / duration).clamp(0.0, 1.0) } else { 0.0 };
    if clock.bar_changed(fraction, ui.get_progress_bar_width() * ui.window().scale_factor()) {
        now.set_progress(fraction);
    }
    if clock.position_changed(position) {
        now.set_position_text(now::time(position).into());
    }
    if ui.get_lyrics_visible() { now.set_lyric(now::lyric_at(position)); }
    now.set_timer_on(sleep.is_some());
    now.set_timer_after_track(matches!(sleep, Some(SleepTimer::AfterTrack(_))));
    let left = match sleep {
        Some(SleepTimer::At(at)) => at.saturating_duration_since(Instant::now()).as_secs_f32(),
        Some(SleepTimer::AfterTrack(_)) => (duration - position).max(0.0),
        None => return,
    };
    if clock.countdown_changed(left) {
        now.set_timer_left(timer_text(left.ceil()).into());
    }
}

fn timer_text(sec: f32) -> String {
    let s = sec.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

/// Состояние плеера → свойства окна и сцена волны.
fn sync(ui: &App, player: &Player, s: &Shared, wave: &RefCell<Option<wave_gl::Wave>>, queue: &RefCell<queue::View>) {
    now::set_uid(&s.uid);
    if ui.global::<Prof>().get_login().as_str() != s.login {
        ui.global::<Prof>().set_login(s.login.as_str().into());
    }
    now::track_changed(s.track.as_ref());
    pages::source_changed(s);
    let now = ui.global::<Now>();
    now.set_track_id(s.track.as_ref().map(|t| t.id.as_str()).unwrap_or("").into());
    now.set_playing(s.playing || (s.loading && !s.paused));
    now.set_loading(s.loading || s.buffering);
    if !ui.get_started() && s.resumed && s.track.as_ref().is_some_and(|t| t.from_device()) {
        ui.set_started(true);
        if s.restore_device_page && s.paused && ui.get_logged_in() && !ui.global::<Pages>().get_shown()
            && ui.global::<Prof>().get_screen() == 0 && ui.get_tab() == 0 && !ui.get_details_visible() {
            pages::restore_device();
        }
    }
    if s.playing || (s.loading && !s.paused && s.track.is_some()) {
        ui.set_started(true);
        warn_no_plus(s);
    }
    if ui.get_details_visible() || ui.get_portrait_visible() {
        now::sync_details();
    }
    now.set_liked(s.track.as_ref().is_some_and(|t| player.is_liked(&t.id)));
    now.set_duration_text(now::time(s.duration.max(0.0)).into());
    now.set_shuffle(s.shuffle);
    now.set_repeat(match s.repeat {
        Repeat::Off => 0,
        Repeat::All => 1,
        Repeat::One => 2,
    });
    let source = match &s.source {
        Source::Wave => "Моя волна",
        Source::Seed { header, .. } => header.as_str(),
        Source::List { title, .. } => title.as_str(),
    };
    now.set_source(source.into());
    let pill = match &s.source {
        Source::Wave => "",
        Source::Seed { title, .. } if !title.is_empty() => title.as_str(),
        Source::Seed { header, .. } => header.as_str(),
        Source::List { title, .. } => title.as_str(),
    };
    now.set_pill(pill.into());
    let status = match &s.status {
        Status::LoggedOut => "",
        Status::Connecting => "Подключаемся…",
        Status::Ready if s.track.is_none() => "Загружаем волну…",
        Status::Ready => "",
        Status::Failed(e) => e.as_str(),
    };
    let status = s.error.as_ref().map(|(e, _)| e.as_str()).unwrap_or(status);
    // При выбранном треке вместо статуса виден заголовок песни.
    if s.track.is_some() && s.error.is_some() && now.get_status().as_str() != status {
        toast(status);
    }
    now.set_wave_retry(s.track.is_none() && s.status == Status::Ready && s.paused && !s.loading && s.error.is_some());
    now.set_status(status.into());

    queue::sync(ui, queue, &s.upcoming);
    if wave.borrow_mut().as_mut().is_some_and(|w| w.set_mood(s.track.as_ref().and_then(|t| t.mood))) {
        ui.window().request_redraw();
    }
}

/// Вход по коду: показать код, открыть ya.ru/device, ждать подтверждения в фоне.
fn start_login(ui: &App, player: Player) {
    let session = Session::next();
    ui.set_logged_in(false);
    ui.set_login_retry(false);
    ui.set_login_code("".into());
    ui.set_login_hint("Получаем код…".into());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let set = |code: String, hint: String| {
            let weak = weak.clone();
            session.post(move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_login_retry(code.is_empty());
                    ui.set_login_code(code.into());
                    ui.set_login_hint(hint.into());
                }
            });
        };
        let code = match auth::device_code(env!("APP_NAME"), sys::hostname().as_deref()) {
            Ok(c) => c,
            Err(e) if e.starts_with("сеть") => return set(String::new(), "Не удалось подключиться к Яндексу. Проверьте интернет и попробуйте снова.".into()),
            Err(_) => return set(String::new(), "Не удалось получить код входа. Попробуйте ещё раз.".into()),
        };
        set(code.user_code.clone(), "Введите код на ya.ru/device. При открытии страницы код скопируется.".into());
        let deadline = std::time::Instant::now() + Duration::from_secs(code.expires_in);
        while session.active() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_secs(code.interval.clamp(1, 60)));
            if !session.active() || Instant::now() >= deadline { break; }
            match auth::poll(&code.device_code) {
                auth::Poll::Pending => continue,
                auth::Poll::Failed(e) => return set(String::new(), e),
                auth::Poll::Done(token) => {
                    let api = Arc::new(Api::new(&token.access));
                    session.post(move || {
                        let Some(ui) = weak.upgrade() else { return };
                        let mut c = settings::load();
                        if token.refresh.is_none() {
                            c.forget_refresh();
                        }
                        c.token = Some(token.access.clone());
                        c.refresh_token = token.refresh;
                        c.token_expires = token.expires_in.map(|s| config::now_secs().saturating_add(s));
                        settings::save(c);
                        player.send(Cmd::Login(token.access));
                        logged_in(&ui, api, &player);
                        ui.invoke_refresh();
                    });
                    return;
                }
            }
        }
        set(String::new(), "Срок действия кода истёк. Запросите новый код.".into());
    });
}

fn set_icons(ui: &App, icons: Icons) {
    ui.set_icons(icons.clone());
    ui.global::<Now>().set_icons(icons);
}

/// Чтение установленных ресурсов, распаковка и сеть не должны задерживать первый кадр.
fn load_assets(ui: &App, shader: Arc<OnceLock<String>>) {
    let mut names = Vec::new();
    set_icons(ui, load_icons(|name| {
        names.push(name.to_owned());
        icons::fallback(name)
    }));
    let scale = ui.window().scale_factor();
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        // Сразу подготавливаем кнопки и для запуска без сети, до первого обращения к HTTP.
        let buttons = icons::buttons(scale, icons::fallback);
        let target = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = target.upgrade() else { return };
            let mut icons = ui.get_icons();
            for (name, buffer) in buttons {
                let image = slint::Image::from_rgba8(buffer);
                match name {
                    "ic_play_32" => icons.play = image,
                    "ic_pause_32" => icons.pause = image,
                    "ic_like_unactive_24" => icons.like = image,
                    "ic_like_active_24" => icons.liked = image,
                    "ic_more_24" => icons.more = image,
                    "ui_kit_ic_done_24" => icons.check = image,
                    "ui_kit_ic_explicit_16" => icons.explicit = image,
                    "ic_android_my_wibe" => icons.tab_wave = image,
                    _ => {}
                }
            }
            set_icons(&ui, icons);
        });
        let mut icons = std::collections::HashMap::new();
        let mut fonts = Vec::new();
        let mut source = assets::Source::web();
        if let Some(mut apk) = original::Apk::open_installed() {
            fonts = original::fonts(&mut apk);
            for name in &names {
                if let Some(svg) = apk.icon(name) {
                    icons.insert(name.clone(), svg);
                }
            }
            if let Some(src) = original::wave_shader(&mut apk) {
                let _ = shader.set(src);
            }
        }
        let web_fonts = fonts.is_empty();
        let needs_sprite = WEB_ICONS.iter().any(|(name, _)| !icons.contains_key(*name));
        let send = |icons: std::collections::HashMap<String, String>, sprite: Option<assets::Sprite>, fonts: Vec<Vec<u8>>| {
            let weak = weak.clone();
            let mut buttons = icons::buttons(scale, |name| {
                icons.get(name).and_then(|svg| slint::Image::load_from_svg_data(svg.as_bytes()).ok())
                    .or_else(|| web_icon(sprite.as_ref()?, name))
                    .or_else(|| icons::fallback(name))
            });
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = weak.upgrade() else { return };
                let mut collection = slint::fontique_012::shared_collection();
                for data in fonts {
                    collection.register_fonts(slint::fontique_012::fontique::Blob::new(Arc::new(data)), None);
                }
                if web_fonts { ui.global::<T>().set_display_font("YS Text".into()); }
                set_icons(&ui, load_icons(|name| {
                    buttons.remove(name).map(slint::Image::from_rgba8)
                        .or_else(|| icons.get(name).and_then(|svg| slint::Image::load_from_svg_data(svg.as_bytes()).ok()))
                        .or_else(|| web_icon(sprite.as_ref()?, name))
                        .or_else(|| icons::fallback(name))
                }));
                ui.window().request_redraw();
            });
        };
        if !icons.is_empty() || !fonts.is_empty() {
            send(icons.clone(), None, fonts);
        }
        let sprite = if needs_sprite { assets::Sprite::load(&mut source) } else { None };
        if sprite.is_some() {
            send(icons, sprite, Vec::new());
        }
        if web_fonts {
            let mut web = Vec::new();
            for name in assets::FONTS {
                if let Some(font) = source.read(&format!("app/fonts/{name}.woff")).and_then(|w| assets::woff_to_sfnt(&w)) {
                    web.push(font);
                } else if web.is_empty() {
                    // Без сети не делаем ещё шесть запросов с тем же результатом.
                    break;
                }
            }
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = weak.upgrade() else { return };
                let mut collection = slint::fontique_012::shared_collection();
                for data in web {
                    collection.register_fonts(slint::fontique_012::fontique::Blob::new(Arc::new(data)), None);
                }
                ui.global::<T>().set_display_font("YS Text".into());
                ui.window().request_redraw();
            });
        }
    });
}

/// Иконка по имени из оригинала: своя или из спрайта веб-версии.
fn web_icon(sprite: &assets::Sprite, name: &str) -> Option<slint::Image> {
    let id = WEB_ICONS.iter().find(|(android, _)| *android == name)?.1;
    let vars = std::collections::HashMap::from([
        ("--ym-logo-color-primary-back", "transparent"),
        ("--ym-logo-text-color", "#fff"),
        ("currentColor", "#fff"),
    ]);
    let svg = sprite.svg(id, &vars)?;
    slint::Image::load_from_svg_data(svg.as_bytes()).ok()
}

/// Иконки Android и ближайшие к ним символы спрайта веб-версии.
const WEB_ICONS: &[(&str, &str)] = &[
    ("ic_lightning_16", "lightning_xxs"),
    ("ic_search_24", "search_xs"),
    ("ic_play_32", "play_m"),
    ("ic_pause_32", "pause_m"),
    ("ic_like_unactive_24", "like_xs"),
    ("ic_like_active_24", "liked_xs"),
    ("ic_android_my_wibe", "navigationMyVibe_xs"),
    ("ic_landing_default", "home_m"),
    ("ic_android_concerts_light_theme_default", "navigationConcerts_xs"),
    ("ic_android_my_music_test_default", "navigationCollection_xs"),
    ("ic_arrow_mid_down_24", "arrowDown_xs"),
    ("ui_kit_ic_list_24", "playQueue_xs"),
    ("ic_share_new_24", "share_m"),
    ("ic_more_24", "more_xs"),
    ("ic_dislike_24", "dislike_xs"),
    ("ic_lyrics_default_40", "syncLyrics_m"),
    ("ui_kit_ic_download_24", "download_xxs"),
    ("ic_timer_24", "history_m"),
    ("ui_kit_ic_filter_24", "filter_xs"),
    ("ic_listeners_16", "users_xxxs"),
    ("ui_kit_ic_circle_attention_outline_16", "info_xxs"),
    ("ui_kit_ic_explicit_16", "explicit_xs"),
    ("ui_kit_ic_add_24", "add_xxs"),
    ("ui_kit_ic_full_screen_24", "fullscreen_xs"),
    ("ic_arrow_right_small", "arrowRight_xxs"),
    ("ui_kit_ic_done_24", "check_xs"),
    ("ic_sort_24", "filter_xs"),
    ("ic_tracklyrics_24", "lyrics_xxs"),
    ("ic_trailer_24", "trailer_xs"),
    ("ui_kit_ic_play_24", "play_xs"),
    ("ic_chart_crown_20", "crown_xxs"),
    ("ic_book_24", "note_xs"),
    ("ui_kit_ic_kids_24", "kids_m"),
    ("ic_podcast_24", "podcasts_xxs"),
    ("ic_clip_24", "clip_xxs"),
    ("ic_playlist_24", "playlist_xs"),
    ("ic_album_24", "album_xs"),
    ("ui_kit_ic_open_new_24", "link_xxs"),
];

fn load_icons(mut icon: impl FnMut(&str) -> Option<slint::Image>) -> Icons {
    let mut icon = |name: &str| icon(name).unwrap_or_default();
    Icons {
        search: icon("ic_search_24"),
        play: icon("ic_play_32"),
        pause: icon("ic_pause_32"),
        like: icon("ic_like_unactive_24"),
        liked: icon("ic_like_active_24"),
        tab_wave: icon("ic_android_my_wibe"),
        tab_home: icon("ic_landing_default"),
        tab_concerts: icon("ic_android_concerts_light_theme_default"),
        tab_collection: icon("ic_android_my_music_test_default"),
        chevron_down: icon("ic_arrow_mid_down_24"),
        queue: icon("ui_kit_ic_list_24"),
        share: icon("ic_share_new_24"),
        more: icon("ic_more_24"),
        dislike: icon("ic_dislike_24"),
        lyrics: icon("ic_lyrics_default_40"),
        download: icon("ui_kit_ic_download_24"),
        timer: icon("ic_timer_24"),
        sound: icon("ui_kit_ic_filter_24"),
        listeners: icon("ic_listeners_16"),
        explicit: icon("ui_kit_ic_explicit_16"),
        info: icon("ui_kit_ic_circle_attention_outline_16"),
        add: icon("ui_kit_ic_add_24"),
        fullscreen: icon("ui_kit_ic_full_screen_24"),
        arrow_right: icon("ic_arrow_right_small"),
        check: icon("ui_kit_ic_done_24"),
        sort: icon("ic_sort_24"),
        text: icon("ic_tracklyrics_24"),
        trailer: icon("ic_trailer_24"),
        play_small: icon("ui_kit_ic_play_24"),
        chart: icon("ic_chart_crown_20"),
        book: icon("ic_book_24"),
        kids: icon("ui_kit_ic_kids_24"),
        podcast: icon("ic_podcast_24"),
        clip: icon("ic_clip_24"),
        best: icon("ic_lightning_16"),
        playlist: icon("ic_playlist_24"),
        album: icon("ic_album_24"),
        profile: icon("ui_kit_ic_profile_24"),
        logout: icon("ic_logout_24"),
        open: icon("ui_kit_ic_open_new_24"),
    }
}

/// Волна рисуется под интерфейсом. Непрерывное движение задаёт таймер Slint.
fn install_wave(ui: &App, fragment: Arc<OnceLock<String>>, wave: Rc<RefCell<Option<wave_gl::Wave>>>) {
    let weak = ui.as_weak();
    ui.on_redraw_wave(move || {
        if let Some(ui) = weak.upgrade().filter(|ui| ui.get_wave_moving()) {
            ui.window().request_redraw();
        }
    });
    let weak = ui.as_weak();
    // Сначала показываем элементы управления. Компиляция шейдера нужна,
    // только когда фон действительно виден. Для восстановленной страницы
    // она откладывается до первого перехода на волну.
    let mut loaded = None;
    let mut first_frame = true;
    let mut cold_start = true;
    let res = ui.window().set_rendering_notifier(move |state, api| {
        match state {
            slint::RenderingState::BeforeRendering => {
                let Some(ui) = weak.upgrade() else { return };
                if first_frame || !VISIBLE.load(Ordering::Acquire) || !ui.get_wave_visible() { return; }
                let source = fragment.get().map(String::as_str);
                if loaded != Some(source.is_some()) {
                    // После ошибки повторяем попытку только при смене шейдера
                    // или пересоздании поверхности.
                    loaded = Some(source.is_some());
                    let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = api else {
                        log("волна: рендерер не на OpenGL");
                        return;
                    };
                    // SAFETY: Slint вызывает колбэк с текущим контекстом GL своего окна.
                    let gl = unsafe { glow::Context::from_loader_function_cstr(|name| get_proc_address(name)) };
                    match unsafe { wave_gl::Wave::new(gl, source) } {
                        Ok(mut w) => {
                            let mood = PLAYER.get().and_then(|p| p.state().track.and_then(|t| t.mood));
                            w.set_mood(mood);
                            *wave.borrow_mut() = Some(w);
                        }
                        Err(e) => log(format!("волна: {e}")),
                    }
                    ui.set_wave_ready(wave.borrow().is_some());
                }
                if let Some(w) = wave.borrow_mut().as_mut() {
                    let size = ui.window().size();
                    let shift = (ui.get_wave_shift() * ui.window().scale_factor()).round() as i32;
                    let motion = if ui.get_wave_moving() { wave_gl::Motion::Moving } else { wave_gl::Motion::Still };
                    if !ui.get_wave_transitions() { w.finish_transitions(); }
                    unsafe { w.draw(size.width, size.height, shift, motion) };
                    // Во время движения следующий кадр уже запланирован таймером волны.
                    if motion == wave_gl::Motion::Still && w.needs_frame() {
                        ui.window().request_redraw();
                    }
                }
            }
            slint::RenderingState::AfterRendering if first_frame => {
                first_frame = false;
                if cold_start {
                    cold_start = false;
                    sys::first_frame();
                }
                if let Some(ui) = weak.upgrade().filter(|ui| ui.get_wave_visible()) {
                    ui.window().request_redraw();
                }
            }
            slint::RenderingState::RenderingTeardown => {
                // Возврат из фона тоже создаёт новую поверхность. Сначала
                // возвращаем управление, затем готовим фон для нового GL.
                first_frame = true;
                loaded = None;
                if let Some(ui) = weak.upgrade() {
                    ui.set_wave_ready(false);
                }
                *wave.borrow_mut() = None;
            }
            _ => {}
        }
    });
    if let Err(e) = res {
        log(format!("волна: {e:?}"));
    }
}

static LINK_TARGET: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[no_mangle]
pub extern "system" fn Java_app_local_yamusicrs_likes_MusicActivity_route(
    mut env: jni::EnvUnowned, _: jni::objects::JClass, value: jni::objects::JString,
) {
    if let jni::Outcome::Ok(s) = env.with_env(|env| value.try_to_string(env)).into_outcome() {
        if let Ok(mut pending) = LINK_TARGET.lock() {
            *pending = Some(s);
        }
        request_refresh();
    };
}
