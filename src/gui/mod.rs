//! Окно на Slint: связывает интерфейс с плеером и данными.

slint::include_modules!();

#[path = "../../shared/announcements.rs"]
mod announcements;

mod album_about;
mod classic;
mod covers;
mod downloads;
mod fullscreen;
mod keys;
mod light;
mod lyric_timing;
mod menus;
mod modals;
mod nav;
mod pages;
mod player_ui;
mod playlist_cards;
mod scroll_memory;
mod shell;
#[path = "../../shared/history.rs"]
mod release_history;
mod state;
#[path = "../../shared/version.rs"]
mod version;
mod track_about;
mod track_card;
mod wheel;

use yamusic_core::api::{Card, Track};
use yamusic_core::config::Config;
use yamusic_core::fmt::{group_digits, mm_ss};
use crate::platform::{sys, PlatformHandles};
use yamusic_core::player::{Cmd, Loudness, Player};
use covers::{CoverModel, Images};
use modals::music_dir;
use shell::{apply_mode, load_assets, load_id_icons, notifier, Places, reveal, save_places, start_updates};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};
use state::State;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering;

struct Ctx {
    ui: slint::Weak<AppWindow>,
    /// Лёгкий режим работы: без анимаций, кэши меньше.
    lite: Cell<bool>,
    player: Player,
    clock: shell::Clock,
    platform: PlatformHandles,
    images: Images,
    tracks: Rc<VecModel<TrackItem>>,
    list_covers: RefCell<covers::Recent>,
    st: RefCell<State>,
}

thread_local! {
    static CTX: RefCell<Option<Rc<Ctx>>> = const { RefCell::new(None) };
}

fn with_ctx(f: impl FnOnce(&Rc<Ctx>)) {
    let c = CTX.with(|c| c.borrow().clone());
    if let Some(c) = c {
        f(&c);
    }
}

impl Ctx {
    fn ui(&self) -> AppWindow {
        self.ui.upgrade().expect("окно живо")
    }

    /// Ближайший размер обложки для `css` логических пикселей.
    fn size_for(&self, css: f32) -> u32 {
        // Ровно под экран: картинка 1:1 рисуется без сглаживания, а это вдвое быстрее.
        // Адрес на сервере округляет `api::pic`.
        ((css * self.ui().window().scale_factor()).round() as u32).clamp(1, 1000)
    }

    fn load_cover<T: Clone + 'static>(&self, model: &Rc<VecModel<T>>, i: usize, uri: Option<&str>, css: f32, set: fn(&mut T, Image)) {
        let Some(uri) = uri else { return };
        let size = self.size_for(css);
        let m = Rc::downgrade(model);
        self.images.get(&yamusic_core::api::pic(uri, size), size, move |img| {
            let Some(m) = m.upgrade() else { return };
            if let Some(mut row) = m.row_data(i) {
                set(&mut row, img.clone());
                m.set_row_data(i, row);
            }
        });
    }

    /// Обложка строки `CoverModel`: сторона `css` — в пикселях макета.
    fn cover<T>(&self, uri: Option<&str>, css: f32, set: fn(&mut T, Image)) -> Option<covers::Cover<T>> {
        let px = self.size_for(css);
        uri.filter(|u| !u.is_empty()).map(|u| covers::Cover { url: yamusic_core::api::pic(u, px), px, set })
    }

    fn track_item(&self, t: &Track) -> TrackItem {
        Self::make_track_item(t, self.ui().global::<App>().get_classic())
    }

    fn make_track_item(t: &Track, classic: bool) -> TrackItem {
        TrackItem {
            id: t.id.as_str().into(),
            sleeve: t.sleeve(),
            title: t.title.as_str().into(),
            version: t.version.as_str().into(),
            artists: t.artists.as_str().into(),
            album: t.album_title.as_str().into(),
            duration: if t.duration_ms == 0 && t.from_device() {
                SharedString::new()
            } else if classic { classic::m_ss(t.duration_ms / 1000).into() } else { mm_ss(t.duration_ms).into() },
            cover: Image::default(),
            explicit: t.explicit,
            best: t.best,
            available: true,
            artist_names: if t.artist_list.iter().all(|a| a.id.is_empty()) {
                ModelRc::default()
            } else {
                ModelRc::from(Rc::new(VecModel::from(t.artist_list.iter().map(|a| SharedString::from(a.name.as_str())).collect::<Vec<_>>())))
            },
            shift: 0,
            num: 0,
            date: SharedString::new(),
            soon: false,
            local_key: downloads::local_key(t).into(),
        }
    }

    fn card_model(self: &Rc<Self>, block: &str, cards: &[Card], css: f32) -> ModelRc<CardItem> {
        let rows = cards
            .iter()
            .map(|c| {
                let item = CardItem {
                    title: c.title.clone().into(),
                    playlist_target: playlist_cards::card_target(&c.target, &c.kind),
                    subtitle: c.subtitle.clone().into(),
                    round: c.round,
                    year: c.year.clone().into(),
                    likes: c.likes.map(group_digits).unwrap_or_default().into(),
                    explicit: c.explicit,
                    line2: if c.lines[0].is_empty() { c.subtitle.clone() } else { c.lines[0].clone() }.into(),
                    line3: if c.lines[1].is_empty() { c.year.to_lowercase() } else { c.lines[1].clone() }.into(),
                    ..Default::default()
                };
                let uri = |i: usize| c.covers.get(i).map(|s| s.as_str());
                let pics = [
                    self.cover(uri(0), css, |r: &mut CardItem, img| r.cover = img),
                    self.cover(uri(1), css * 0.6, |r: &mut CardItem, img| r.cover2 = img),
                    self.cover(uri(2), css * 0.6, |r: &mut CardItem, img| r.cover3 = img),
                ];
                (item, pics.into_iter().flatten().collect())
            })
            .collect();
        self.st.borrow_mut().browse.cards.insert(block.to_string(), cards.to_vec());
        ModelRc::from(CoverModel::new(&self.images, rows))
    }

    fn covered_track(track: &Track, classic: bool, px: u32) -> (TrackItem, Vec<covers::Cover<TrackItem>>) {
        let cover = track.cover.as_deref().filter(|uri| !uri.is_empty()).map(|uri| covers::Cover {
            url: yamusic_core::api::pic(uri, px),
            px,
            set: |row: &mut TrackItem, image| row.cover = image,
        });
        (Self::make_track_item(track, classic), cover.into_iter().collect())
    }

    /// Обложка нужна только при чтении строки видимым компонентом.
    fn track_model(&self, tracks: &[Track]) -> ModelRc<TrackItem> {
        let px = self.size_for(40.0);
        let classic = self.ui().global::<App>().get_classic();
        let rows = tracks.iter().map(|t| Self::covered_track(t, classic, px)).collect();
        ModelRc::from(CoverModel::new(&self.images, rows))
    }

    /// Одна ссылка на очередь ядра. Не создаём строки, списки исполнителей
    /// и адреса обложек для всей очереди на каждой смене трека.
    fn queue_model(&self, tracks: std::sync::Arc<[Track]>) -> ModelRc<TrackItem> {
        let px = self.size_for(40.0);
        let classic = self.ui().global::<App>().get_classic();
        ModelRc::from(CoverModel::window(&self.images, tracks.len(), move |i| {
            Self::covered_track(&tracks[i], classic, px)
        }))
    }
}

pub fn run(start_hidden: bool) -> Result<(), slint::PlatformError> {
    // Настроек ещё нет — первый запуск: язык берём из языков системы, как оригинал. Дальше
    // он сохраняется вместе с остальными настройками и уже не меняется сам.
    let started = std::time::Instant::now();
    let first_run = !yamusic_core::config::dir().join("config.json").exists();
    let mut cfg = Config::load();
    yamusic_core::diagnostics::init(cfg.diagnostics);
    yamusic_core::diagnostics::event("Приложение", concat!("Запуск · ", env!("CARGO_PKG_VERSION")));
    yamusic_core::diagnostics::session(&cfg, started.elapsed());
    if first_run {
        let preferred = sys::preferred_languages();
        cfg.lang = crate::i18n::system_lang(&preferred, crate::i18n::available()).into();
        yamusic_core::diagnostics::event("Настройки", "Язык выбран автоматически");
    }
    yamusic_core::api::set_lang(&cfg.lang);
    crate::i18n::set_lang(&cfg.lang);
    let dark = match cfg.theme.as_str() {
        "dark" | "amoled" => true,
        "light" => false,
        _ => !sys::system_light_theme(),
    };
    crate::sprites::register_defaults();
    let ui = AppWindow::new()?;
    yamusic_core::diagnostics::detail("Окно", "Создано", &[
        ("Время от запуска мс", started.elapsed().as_millis() as u64),
        ("Первый запуск", first_run as u64), ("В трее", start_hidden as u64),
    ]);
    ui.global::<Theme>().set_amoled(cfg.theme == "amoled");
    ui.global::<Theme>().set_dark(dark || cfg.skin != "classic");
    let lite = cfg.mode == "lite";
    apply_mode(&ui, lite);
    load_assets(&ui);
    load_id_icons(&ui);

    yamusic_core::api::ALLOW_EXPLICIT.store(cfg.allow_explicit, Ordering::Relaxed);
    downloads::init(&cfg);
    yamusic_core::player::PREFETCH.store(cfg.preload_tracks, std::sync::atomic::Ordering::Release);
    let player = Player::spawn(notifier());
    player.send(Cmd::Volume(cfg.volume));
    if cfg.log_volume {
        player.send(Cmd::Loudness(Loudness::Decibels));
    }
    player.send(Cmd::Crossfade(cfg.crossfade()));
    if let Some(t) = cfg.token.clone() {
        player.send(Cmd::Login(t));
    }

    let tracks = Rc::new(VecModel::<TrackItem>::default());
    let app = ui.global::<App>();
    app.set_aura(light::glow());
    app.set_tracks(ModelRc::from(tracks.clone()));
    app.set_version(env!("APP_VERSION").into());
    app.set_app_name(env!("APP_NAME").into());
    app.set_repository(env!("CARGO_PKG_REPOSITORY").into());
    app.set_theme_mode(cfg.theme.clone().into());
    app.set_lang(cfg.lang.clone().into());
    ui.global::<T>().set_lang(cfg.lang.clone().into());
    ui.global::<T>().on_tr(|s: SharedString| SharedString::from(crate::i18n::tr(s.as_str())));
    app.set_nav_collapsed(cfg.navbar_collapsed);
    app.set_hide_nav_trends(cfg.hide_nav_trends);
    app.set_hide_nav_concerts(cfg.hide_nav_concerts);
    app.set_hide_nav_nonmusic(cfg.hide_nav_nonmusic);
    app.set_wide_wave(cfg.skin == "wide");
    app.set_classic(cfg.skin == "classic");
    app.set_system_frame(cfg.system_frame);
    app.set_mini_pinned(cfg.mini_pinned);
    yamusic_core::api::CLASSIC.store(cfg.skin == "classic", Ordering::Relaxed);

    let platform = PlatformHandles::spawn(&player, cfg.discord_enabled, cfg.discord_app_id.clone());
    app.set_discord_on(cfg.discord_enabled);
    app.set_autostart(sys::autostart_enabled());
    app.set_diagnostics(cfg.diagnostics);
    app.set_check_updates(cfg.check_updates);
    announcements::bind(&ui, cfg.announcements.unwrap_or(cfg.check_updates), crate::platform::sys::open_url);
    start_updates(&ui);
    app.set_update_install_supported(cfg!(windows));
    app.set_update_notify_only(cfg.update_notify_only);
    app.set_allow_explicit(cfg.allow_explicit);
    app.set_linux(cfg!(target_os = "linux"));
    app.set_translations(crate::i18n::available());
    app.set_download_dir(music_dir(&cfg).display().to_string().into());
    app.set_download_flac(cfg.download_flac);
    keys::init(&app, &cfg.hotkeys);
    app.set_log_volume(cfg.log_volume);
    app.set_wave_motion(cfg.wave_motion);
    app.set_preload(cfg.preload_tracks);
    app.set_limit_fps(cfg.limit_fps);
    app.set_target_fps(cfg.target_fps.clamp(15, 1000).into());
    app.set_crossfade(cfg.crossfade_secs > 0);
    app.set_crossfade_secs(cfg.crossfade_len() as i32);
    app.set_hidden_blocks(pages::landing::hidden_titles(&cfg).into());
    let places = Rc::new(Places::default());
    places.mini.set(cfg.mini_pos.map(|[x, y]| slint::PhysicalPosition::new(x, y)));
    places.classic_mini.set(cfg.mini_size.map(|[w, h]| slint::PhysicalSize::new(w, h)));
    if let Some([w, h]) = cfg.window_size {
        let size = slint::PhysicalSize::new(w, h);
        places.restored.set(Some(size));
        ui.window().set_size(size);
    }
    if let Some([x, y]) = cfg.window_pos {
        ui.window().set_position(slint::PhysicalPosition::new(x, y));
    }
    if cfg.window_maximized {
        ui.window().set_maximized(true);
        app.set_maximized(true);
    }
    let ctx = Rc::new(Ctx {
        ui: ui.as_weak(),
        lite: Cell::new(lite),
        player: player.clone(),
        clock: shell::Clock::default(),
        platform,
        images: Images::new(lite),
        tracks,
        list_covers: Default::default(),
        st: RefCell::new(State::new(cfg, dark)),
    });
    CTX.with(|c| *c.borrow_mut() = Some(ctx.clone()));
    if ctx.st.borrow().cfg.token.is_none() {
        ctx.login_start();
    } else {
        ctx.refresh_token_if_needed();
    }

    player_ui::bind(&app, &player);
    nav::bind(&app);
    fullscreen::bind(&app);
    menus::bind(&app);
    modals::bind(&app);
    downloads::bind(&app);
    pages::bind(&app);
    playlist_cards::register(&app);
    classic::register(&app);
    classic::dialogs::register(&ui);
    classic::radio::register(&app);
    scroll_memory::register(&app);
    track_about::register(&app);
    pages::landing::load_concert_assets(&app);

    shell::bind_window(&ui, &places, &player);

    if !start_hidden || !crate::platform::tray_active() {
        reveal(&ui);
    }
    slint::run_event_loop_until_quit()?;
    downloads::flush();
    player.leave();
    save_places(&ui, &places);
    sys::cleanup();
    yamusic_core::diagnostics::event("Приложение", "Выход");
    yamusic_core::diagnostics::finish();
    // Фоновые потоки (аудио, сеть, обложки) не ждём: иначе процесс может остаться
    // без окна и держать мьютекс, и следующий запуск молча закроется.
    std::process::exit(0)
}
