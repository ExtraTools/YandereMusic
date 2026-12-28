//! Вход, меню аккаунта, настройки и скачивание треков.

use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};
use yamusic_core::config::{log, Config};
use yamusic_core::player::{Cmd, Loudness};

use crate::platform::sys;

use super::{keys, with_ctx, App, Ctx, Page, T, Theme};
use super::shell::{apply_mode, check_updates_now, clear_update};

/// Чат поддержки, как `createSupportChatUrl` оригинала.
pub(super) const SUPPORT_CHAT: &str =
    "https://yandex.ru/chat?context=%7B%22entrypoint%22%3A%22web_desktop%22%7D#/user/ee219503-b69b-9484-405b-6877a510e13c";

pub(super) fn music_dir(cfg: &Config) -> std::path::PathBuf {
    if !cfg.download_dir.is_empty() {
        return cfg.download_dir.clone().into();
    }
    sys::music_dir().join("YandexMusic")
}

impl Ctx {
    // ---------- вход ----------

    /// Показать экран входа и запросить код устройства; дальше поток ждёт подтверждения.
    pub(super) fn login_start(self: &Rc<Self>) {
        static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let gen = GEN.fetch_add(1, Ordering::SeqCst) + 1;
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_logged_out(true);
        app.set_login_code(SharedString::new());
        app.set_login_error(SharedString::new());
        let weak = self.ui.clone();
        std::thread::spawn(move || {
            let alive = move || GEN.load(Ordering::SeqCst) == gen;
            let set = move |code: String, err: String| {
                let w = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = w.upgrade() {
                        if GEN.load(Ordering::SeqCst) != gen { return; }
                        let app = ui.global::<App>();
                        let chars: Vec<SharedString> = code.chars().map(|c| SharedString::from(c.to_string())).collect();
                        app.set_login_code_chars(ModelRc::from(Rc::new(VecModel::from(chars))));
                        app.set_login_code(code.into());
                        app.set_login_error(err.into());
                    }
                });
            };
            let dc = match yamusic_core::api::auth::device_code(env!("APP_NAME"), crate::platform::sys::hostname().as_deref()) {
                Ok(dc) => dc,
                Err(e) => return set(String::new(), format!("Не удалось получить код: {e}")),
            };
            set(dc.user_code.clone(), String::new());
            let deadline = Instant::now() + Duration::from_secs(dc.expires_in);
            while alive() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_secs(dc.interval));
                if !alive() {
                    return;
                }
                match yamusic_core::api::auth::poll(&dc.device_code) {
                    yamusic_core::api::auth::Poll::Pending => continue,
                    yamusic_core::api::auth::Poll::Failed(e) => return set(String::new(), format!("Вход не удался: {e}")),
                    yamusic_core::api::auth::Poll::Done(t) => {
                        let _ = slint::invoke_from_event_loop(move || { if alive() { with_ctx(|c| c.login_done(t)); } });
                        return;
                    }
                }
            }
            if alive() {
                set(String::new(), "Код устарел".into());
            }
        });
    }

    fn login_done(self: &Rc<Self>, t: yamusic_core::api::auth::Token) {
        {
            let mut st = self.st.borrow_mut();
            st.cfg.token = Some(t.access.clone());
            if t.refresh.is_some() {
                st.cfg.refresh_token = t.refresh;
            }
            st.cfg.token_expires = t.expires_in.map(|s| yamusic_core::config::now_secs() + s);
            st.cfg.save();
        }
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_logged_out(false);
        app.set_login_code(SharedString::new());
        self.player.send(Cmd::Login(t.access));
    }

    /// Токен живёт около года: за месяц до конца продлеваем его в фоне.
    pub(super) fn refresh_token_if_needed(self: &Rc<Self>) {
        let (refresh, expires) = {
            let st = self.st.borrow();
            (st.cfg.refresh_token.clone(), st.cfg.token_expires)
        };
        let (Some(refresh), Some(expires)) = (refresh, expires) else { return };
        if expires > yamusic_core::config::now_secs() + 30 * 86400 {
            return;
        }
        std::thread::spawn(move || match yamusic_core::api::auth::refresh(&refresh) {
            Ok(t) => {
                let _ = slint::invoke_from_event_loop(move || {
                    with_ctx(|c| {
                        let mut st = c.st.borrow_mut();
                        st.cfg.token = Some(t.access);
                        if t.refresh.is_some() {
                            st.cfg.refresh_token = t.refresh;
                        }
                        st.cfg.token_expires = t.expires_in.map(|s| yamusic_core::config::now_secs() + s);
                        st.cfg.save();
                    })
                });
            }
            Err(e) => log(format!("продление токена: {e}")),
        });
    }

    fn logout(self: &Rc<Self>) {
        self.logout_downloads();
        self.player.send(Cmd::Logout);
        {
            let mut st = self.st.borrow_mut();
            if let Some(token) = st.cfg.token.clone() {
                std::thread::spawn(move || match yamusic_core::api::auth::revoke(&token) {
                    Ok(()) => log("выход: токен отозван"),
                    Err(e) => log(format!("выход: токен не отозван: {e}")),
                });
            }
            st.cfg.forget_token();
            st.cfg.forget_refresh();
            st.cfg.token_expires = None;
            st.cfg.save();
            st.net = None;
            st.started = false;
            st.plus_warned = false;
            st.likes_private = false;
            st.uid.clear();
            st.playing_card = None;
            st.collection = Default::default();
            st.list = Default::default();
            st.wave.liked.clear();
            st.experiments.clear();
            st.browse.play_target_request = st.browse.play_target_request.wrapping_add(1);
            st.nav.history.clear();
            st.nav.forward.clear();
        }
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_log_open(false);
        app.set_log_text(SharedString::new());
        app.set_timer_open(false);
        app.set_login(SharedString::new());
        app.set_plus(false);
        app.set_cover(Image::default());
        app.set_cover_big(Image::default());
        app.set_cutout(Image::default());
        app.set_has_cutout(false);
        app.set_avatar(Image::default());
        app.set_pins(ModelRc::default());
        app.set_fullscreen(false);
        self.navigate(Page::Wave, None, false);
        self.login_start();
    }

    // ---------- аккаунт и настройки ----------

    fn account_action(self: &Rc<Self>, id: &str) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if let Some(l) = id.strip_prefix("lang:") {
            yamusic_core::api::set_lang(l);
            crate::i18n::set_lang(l);
            app.set_lang(l.into());
            ui.global::<T>().set_lang(l.into());
            keys::show(&app);
            let mut st = self.st.borrow_mut();
            st.cfg.lang = l.to_string();
            st.cfg.save();
            return;
        }
        if let Some(mode) = id.strip_prefix("theme:") {
            let dark = match mode {
                "dark" | "amoled" => true,
                "light" => false,
                _ => !sys::system_light_theme(),
            };
            app.set_theme_mode(mode.into());
            ui.global::<Theme>().set_amoled(mode == "amoled");
            {
                let mut st = self.st.borrow_mut();
                st.dark = dark;
                st.cfg.theme = mode.to_string();
                st.cfg.save();
            }
            ui.global::<Theme>().set_dark(self.page_dark(app.get_page()));
            super::shell::sync_titlebar(&ui);
            return;
        }
        if id == "explicit" {
            let allow = !app.get_allow_explicit();
            app.set_allow_explicit(allow);
            self.player.send(Cmd::AllowExplicit(allow));
            let mut st = self.st.borrow_mut();
            st.cfg.allow_explicit = allow;
            st.cfg.save();
            return;
        }
        app.set_account_open(false);
        match id {
            "account" => sys::open_url("https://id.yandex.ru"),
            "settings" => self.navigate(Page::Settings, None, true),
            "support" => sys::open_url(SUPPORT_CHAT),
            _ => {}
        }
    }

    fn read_events(&self, clear: bool) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_reading_log() { return; }
        app.set_reading_log(true);
        app.set_log_open(true);
        let issues = app.get_log_issues();
        let weak = ui.as_weak();
        std::thread::spawn(move || {
            let result = yamusic_core::diagnostics::read(clear, issues);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let app = ui.global::<App>();
                app.set_reading_log(false);
                if !app.get_log_open() { return; }
                let text = match result {
                    Ok(preview) => {
                        app.set_log_size(preview.size.into());
                        if !preview.text.is_empty() { preview.text }
                        else if issues { "Ошибок и предупреждений нет".to_string() }
                        else { "Пока нет событий".to_string() }
                    }
                    Err(_) => {
                        app.set_log_size(SharedString::new());
                        "Не удалось открыть журнал".to_string()
                    }
                };
                app.set_log_text(text.into());
            });
        });
    }

    fn export_events(self: &Rc<Self>) {
        use yamusic_core::diagnostics as diag;
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_exporting_log() { return; }
        let Some(dir) = sys::pick_folder(ui.window(), "Сохранить журнал в папку", "") else { return };
        app.set_exporting_log(true);
        let task = std::thread::Builder::new().name("log-export".into()).spawn(move || {
            let result = diag::export_folder(std::path::Path::new(&dir));
            let _ = slint::invoke_from_event_loop(move || with_ctx(|c| {
                c.ui().global::<App>().set_exporting_log(false);
                match result {
                    Ok(path) => {
                        diag::event("Журнал", "Сохранён в TXT");
                        c.toast_saved(&path);
                    }
                    Err(_) => {
                        diag::error("Журнал", "Сбой экспорта в TXT", &[]);
                        c.toast("Не удалось сохранить журнал");
                    }
                }
            }));
        });
        if task.is_err() {
            app.set_exporting_log(false);
            self.toast("Не удалось запустить экспорт");
        }
    }

    fn setting(self: &Rc<Self>, id: &str) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let category = match id {
            "clear" => Some("Очистка памяти"),
            "mode:smooth" | "mode:lite" => Some("Производительность"),
            "skin:modern" | "skin:wide" | "skin:classic" => Some("Интерфейс"),
            "wave-motion" => Some("Анимация волны"),
            "fps" => Some("Частота кадров"),
            "preload" => Some("Предзагрузка"),
            "system-frame" => Some("Системная рамка"),
            "autostart" => Some("Автозапуск"),
            "read-log" => Some("Журнал"),
            "download-dir" => Some("Выбор папки"),
            "update-notify-only" | "check-updates" => Some("Обновления"),
            "nav-trends" | "nav-concerts" | "nav-nonmusic" => Some("Разделы"),
            "news" => Some("Новости"),
            _ => None,
        };
        if let Some(name) = category { yamusic_core::diagnostics::event("Настройки", name); }
        match id {
            "clear" => {
                self.images.clear();
                sys::release_memory();
                self.toast("Память очищена");
            }
            "mode:smooth" | "mode:lite" => {
                let lite = id == "mode:lite";
                apply_mode(&ui, lite);
                self.lite.set(lite);
                self.images.set_lite(lite);
                if lite {
                    sys::release_memory();
                }
                let mut st = self.st.borrow_mut();
                st.cfg.mode = if lite { "lite" } else { "smooth" }.to_string();
                st.cfg.save();
            }
            "skin:modern" | "skin:wide" | "skin:classic" => {
                let classic = id == "skin:classic";
                app.set_classic(classic);
                app.set_wide_wave(id == "skin:wide");
                yamusic_core::api::CLASSIC.store(classic, Ordering::Relaxed);
                super::shell::rescale(&ui, true);
                let mut st = self.st.borrow_mut();
                st.wave.vibe_key = None;
                st.playing_card = None;
                st.cfg.skin = id.trim_start_matches("skin:").into();
                st.cfg.save();
                drop(st);
                self.sync_player();
            }
            "system-frame" => {
                let on = !app.get_system_frame();
                app.set_system_frame(on);
                super::shell::sync_decorations(&ui);
                let mut st = self.st.borrow_mut();
                st.cfg.system_frame = on;
                st.cfg.save();
            }
            "less-ai" => {
                let on = !app.get_less_ai();
                app.set_less_ai(on);
                yamusic_core::api::LESS_AI.store(on, std::sync::atomic::Ordering::Relaxed);
                let Some(net) = self.st.borrow().net.clone() else { return };
                std::thread::spawn(move || {
                    if let Err(e) = net.api.set_account_setting("aiContentReductionEnabled", if on { "true" } else { "false" }) {
                        net.say(format!("Не удалось сохранить настройку: {e}"));
                    }
                });
            }
            "download-dir" => {
                if super::downloads::busy() {
                    self.toast("Сначала заверши загрузку");
                    return;
                }
                let cur = music_dir(&self.st.borrow().cfg).display().to_string();
                let Some(dir) = sys::pick_folder(ui.window(), &crate::i18n::tr("Папка для скачивания"), &cur) else { return };
                if !self.change_music_dir(&dir) { return; }
                app.set_download_dir(dir.clone().into());
                let mut st = self.st.borrow_mut();
                st.cfg.download_dir = dir;
                st.cfg.save();
            }
            "log-volume" => {
                let on = !app.get_log_volume();
                app.set_log_volume(on);
                self.player.send(Cmd::Loudness(if on { Loudness::Decibels } else { Loudness::Square }));
                let mut st = self.st.borrow_mut();
                st.cfg.log_volume = on;
                st.cfg.save();
            }
            "crossfade" => {
                let on = !app.get_crossfade();
                app.set_crossfade(on);
                let mut st = self.st.borrow_mut();
                st.cfg.crossfade_secs = if on { st.cfg.crossfade_len() } else { 0 };
                self.player.send(Cmd::Crossfade(st.cfg.crossfade()));
                st.cfg.save();
            }
            "fps" => {
                super::shell::apply_fps(&ui);
                let mut st = self.st.borrow_mut();
                st.cfg.limit_fps = app.get_limit_fps();
                st.cfg.target_fps = app.get_target_fps().clamp(15, 1000) as u16;
                st.cfg.save();
            }
            "preload" => {
                let on = !app.get_preload();
                app.set_preload(on);
                yamusic_core::player::PREFETCH.store(on, Ordering::Release);
                let mut st = self.st.borrow_mut();
                st.cfg.preload_tracks = on;
                st.cfg.save();
            }
            "wave-motion" => {
                let on = !app.get_wave_motion();
                app.set_wave_motion(on);
                let mut st = self.st.borrow_mut();
                st.cfg.wave_motion = on;
                st.cfg.save();
            }
            "nav-trends" | "nav-concerts" | "nav-nonmusic" => {
                let mut st = self.st.borrow_mut();
                let cfg = &mut st.cfg;
                match id {
                    "nav-trends" => {
                        cfg.hide_nav_trends = !cfg.hide_nav_trends;
                        app.set_hide_nav_trends(cfg.hide_nav_trends);
                    }
                    "nav-concerts" => {
                        cfg.hide_nav_concerts = !cfg.hide_nav_concerts;
                        app.set_hide_nav_concerts(cfg.hide_nav_concerts);
                    }
                    _ => {
                        cfg.hide_nav_nonmusic = !cfg.hide_nav_nonmusic;
                        app.set_hide_nav_nonmusic(cfg.hide_nav_nonmusic);
                    }
                }
                cfg.save();
            }
            "download-flac" => {
                self.set_save_quality(if app.get_download_flac() { 1 } else { 0 });
            }
            "hidden-blocks" => {
                {
                    let mut st = self.st.borrow_mut();
                    st.cfg.hidden_blocks.clear();
                    st.cfg.save();
                }
                app.set_hidden_blocks(SharedString::new());
                self.toast("Скрытые блоки снова на главной");
            }
            "diagnostics" => {
                let on = !app.get_diagnostics();
                app.set_diagnostics(on);
                yamusic_core::diagnostics::set_enabled(on);
                if on { yamusic_core::diagnostics::event("Журнал", "Запись включена"); }
                let mut st = self.st.borrow_mut();
                st.cfg.diagnostics = on;
                st.cfg.save();
            }
            "read-log" | "clear-log" => self.read_events(id == "clear-log"),
            "copy-log" => sys::copy_text(&app.get_log_text()),
            "export-log" => self.export_events(),
            "update-check" => check_updates_now(&ui),
            "releases" => sys::open_url(concat!(env!("CARGO_PKG_REPOSITORY"), "/releases")),
            "discord" => {
                let on = !app.get_discord_on();
                app.set_discord_on(on);
                self.platform.set_discord_enabled(on);
                let mut st = self.st.borrow_mut();
                st.cfg.discord_enabled = on;
                st.cfg.save();
            }
            "autostart" => {
                let on = !app.get_autostart();
                if sys::set_autostart(on) {
                    app.set_autostart(on);
                } else {
                    self.toast("Не удалось изменить автозапуск");
                }
            }
            "update-notify-only" => {
                let on = !app.get_update_notify_only();
                app.set_update_notify_only(on);
                let mut st = self.st.borrow_mut();
                st.cfg.update_notify_only = on;
                st.cfg.save();
            }
            "news" => {
                let news = ui.global::<super::News>();
                news.set_enabled(!news.get_enabled());
                let mut st = self.st.borrow_mut();
                st.cfg.announcements = Some(news.get_enabled());
                st.cfg.save();
            }
            "check-updates" => {
                let on = !app.get_check_updates();
                app.set_check_updates(on);
                super::shell::schedule_update(&ui, Duration::from_secs(1));
                if !on {
                    app.set_update_version(SharedString::new());
                    app.set_update_status(SharedString::new());
                    app.set_update_failed(false);
                    app.set_update_can_install(false);
                    clear_update();
                }
                let mut st = self.st.borrow_mut();
                st.cfg.announcements = Some(ui.global::<super::News>().get_enabled());
                st.cfg.check_updates = on;
                st.cfg.save();
            }
            "logout" => self.logout(),
            _ => {
                let Some(secs) = id.strip_prefix("crossfade:").and_then(|n| n.parse::<u32>().ok()) else { return };
                let mut st = self.st.borrow_mut();
                st.cfg.crossfade_len = secs;
                let secs = st.cfg.crossfade_len();
                app.set_crossfade_secs(secs as i32);
                if st.cfg.crossfade_secs > 0 {
                    st.cfg.crossfade_secs = secs;
                    self.player.send(Cmd::Crossfade(st.cfg.crossfade()));
                }
                st.cfg.save();
            }
        }
    }

}

/// Привязать колбэки входа, аккаунта, настроек и скачивания списка.
pub(super) fn bind(app: &App) {
    app.on_account_action(|id| with_ctx(|c| c.account_action(&id)));
    app.on_setting(|id| with_ctx(|c| c.setting(&id)));
    app.on_login_start(|| with_ctx(|c| c.login_start()));
    app.on_login_open(|| sys::open_url("https://ya.ru/device"));
    app.on_login_copy(|| {
        with_ctx(|c| {
            sys::copy_text(&c.ui().global::<App>().get_login_code());
            c.toast("Код скопирован");
        })
    });
}
