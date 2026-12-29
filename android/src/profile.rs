//! Профиль и настройки.

use crate::{settings, sys, App, Prof, T};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use yamusic_core::api::{self, Api};
use yamusic_core::audio::eq;
use yamusic_core::config::log;
use yamusic_core::diagnostics::{self, event};
use yamusic_core::player::{Cmd, Player};

const SUPPORT_CHAT: &str =
    "https://yandex.ru/chat?context=%7B%22entrypoint%22%3A%22web_desktop%22%7D#/user/ee219503-b69b-9484-405b-6877a510e13c";

thread_local! {
    static API: RefCell<Option<Arc<Api>>> = const { RefCell::new(None) };
    static AVATAR: RefCell<Option<String>> = const { RefCell::new(None) };
    static LESS_AI_EDIT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn apply_fps(ui: &App) {
    let p = ui.global::<Prof>();
    let limit = yamusic_core::config::display::limit(
        p.get_limit_fps(), p.get_target_fps() as u16, p.get_fps_max() as u16,
    );
    ui.window().set_frame_rate_limit(limit);
}

pub fn refresh_display(ui: &App) {
    let p = ui.global::<Prof>();
    p.set_fps_max(sys::maximum_frame_rate().into());
    apply_fps(ui);
}

fn apply_saving(ui: &App, config: &yamusic_core::config::Config) {
    let art = !config.power_saving || config.save_allow_art;
    let preload = config.preload();
    yamusic_core::player::PREFETCH.store(preload, std::sync::atomic::Ordering::Release);
    let changed = yamusic_core::data::images::artwork() != art;
    yamusic_core::data::images::set_artwork(art);
    ui.global::<crate::Now>().set_artwork(art);
    if changed {
        crate::media::changed();
        ui.global::<crate::Now>().set_queue(slint::ModelRc::default());
        crate::request_refresh();
        if art {
            refresh_avatar(ui);
            crate::pages::refresh_art();
        } else {
            crate::IMAGES.with(|images| images.reset());
        }
        crate::now::refresh_art();
    }
}

fn bind_diagnostics(ui: &App, enabled: bool) {
    let p = ui.global::<Prof>();
    p.set_diagnostics(enabled);
    p.on_set_diagnostics(|enabled| {
        let mut c = settings::load();
        c.diagnostics = enabled;
        diagnostics::set_enabled(enabled);
        event("Журнал", "Запись включена");
        settings::save(c);
    });
    let weak = ui.as_weak();
    let in_alpha = std::cell::Cell::new(false);
    p.on_screen_changed(move |screen| {
        if in_alpha.replace(screen == 11) != (screen == 11) {
            sys::alpha_action(if screen == 11 { 0 } else { -1 });
        }
        if let Some(ui) = weak.upgrade() {
            // Загружаем встроенную историю один раз, когда открыли обновления.
            let p = ui.global::<Prof>();
            if screen == 5 && p.get_history().row_count() == 0 {
                p.set_history(ModelRc::new(VecModel::from(crate::updates::history::releases())));
            }
            if screen != 8 {
                p.set_log_text("".into());
            }
        }
        event("Экран", match screen {
            1 => "Профиль",
            2 => "Настройки",
            3 => "Качество звука",
            4 => "Эквалайзер",
            5 => "Обновления",
            6 => "Память",
            7 => "Нижняя панель",
            8 => "Журнал",
            9 => "Настройки обновлений",
            10 => "Оптимизация",
            11 => "RS Alpha",
            _ => "Профиль закрыт",
        });
    });
    p.on_export_log(sys::export_log);
    let weak = ui.as_weak();
    p.on_read_log(move |clear| {
        let Some(ui) = weak.upgrade() else { return };
        let p = ui.global::<Prof>();
        if p.get_log_busy() { return; }
        p.set_log_busy(true);
        let issues = p.get_log_issues();
        let weak = ui.as_weak();
        let task = std::thread::Builder::new().name("log-view".into()).spawn(move || {
            let result = diagnostics::read(clear, issues);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let p = ui.global::<Prof>();
                p.set_log_busy(false);
                if p.get_screen() != 8 { return; }
                match result {
                    Ok(preview) => {
                        p.set_log_size(preview.size.into());
                        p.set_log_used(preview.megabytes);
                        p.set_log_text(preview.text.into());
                        if clear { crate::toast("Журнал очищен"); }
                    }
                    Err(_) => {
                        p.set_log_size("".into());
                        p.set_log_used(0.);
                        p.set_log_text("Не удалось открыть журнал".into());
                    }
                }
            });
        });
        if task.is_err() {
            p.set_log_busy(false);
            crate::toast("Не удалось открыть журнал");
        }
    });
}

const THEMES: [&str; 4] = ["system", "light", "dark", "amoled"];

fn theme_index(name: &str) -> i32 {
    THEMES.iter().position(|&theme| theme == name).unwrap_or_default() as i32
}

fn theme_name(index: i32) -> &'static str {
    THEMES.get(index as usize).copied().unwrap_or(THEMES[0])
}

// Отказ Android не должен затирать выбор приложения при изменении других настроек.
pub fn refresh_release_alerts(ui: &App) {
    let p = ui.global::<Prof>();
    let enabled = p.get_auto_check() && settings::release_alerts();
    p.set_release_alerts(enabled && sys::release_notifications_allowed());
}

fn configure_release_alerts(p: &Prof<'_>, enabled: bool) {
    sys::configure_release_notifications(enabled);
    p.set_release_alerts(enabled && sys::release_notifications_allowed());
}

fn bind_release_alerts(ui: &App, enabled: bool) {
    let p = ui.global::<Prof>();
    configure_release_alerts(&p, enabled);
    let weak = ui.as_weak();
    p.on_set_release_alerts(move |requested| {
        let Some(ui) = weak.upgrade() else { return };
        let p = ui.global::<Prof>();
        if !p.get_auto_check() { return; }
        let mut c = settings::load();
        if c.release_alerts != requested {
            c.release_alerts = requested;
            settings::save(c);
        }
        configure_release_alerts(&p, requested);
        if requested && !p.get_release_alerts() {
            if sys::can_request_notifications() {
                sys::request_download_notifications();
            } else {
                crate::toast("Разреши уведомления об обновлениях в настройках Android");
            }
        }
    });
}

/// Настройки из config.json в интерфейс и плеер, кнопки экранов настроек.
pub fn bind(ui: &App, player: &Player) {
    let c = settings::load();
    crate::announcements::bind(ui, c.announcements.unwrap_or(c.check_updates), sys::open_url);
    let p = ui.global::<Prof>();
    bind_diagnostics(ui, c.diagnostics);
    p.set_theme(theme_index(&c.theme));
    apply_theme(ui);
    p.set_kids(!c.allow_explicit);
    p.set_to_end(c.add_to_end);
    p.set_wave_motion(c.wave_motion);
    p.set_limit_fps(c.limit_fps);
    p.set_target_fps(c.target_fps.clamp(15, 1000).into());
    refresh_display(ui);
    p.set_transitions(c.android_transitions);
    p.set_cache_mb(c.cover_cache_mb.min(512) as i32);
    p.set_music_mb(c.audio_cache_mb.clamp(128, 2048) as i32);
    p.set_cache_music(c.cache_audio);
    p.set_fade_seconds(c.crossfade_len() as i32);
    p.on_cache_usage(settings::cache_usage);
    p.on_clear_music(|| settings::clear_audio(true));
    p.on_clear_covers(|| {
        crate::IMAGES.with(|images| images.clear());
        settings::clear_covers();
    });
    p.set_saving(c.power_saving);
    p.set_auto_check(c.check_updates);
    p.set_auto_wifi(c.update_on_wifi);
    bind_release_alerts(ui, c.check_updates && c.release_alerts);
    p.set_allow_art(c.save_allow_art);
    p.set_preload(c.preload_tracks);
    p.set_allow_preload(c.save_allow_prefetch);
    p.set_allow_motion(c.save_allow_motion);
    apply_saving(ui, &c);
    p.set_crossfade(c.crossfade_secs > 0);
    p.set_eq_on(c.eq_on);
    p.set_eq_preset(c.eq_preset.min(eq::PRESETS.len() - 1) as i32);
    p.set_eq_gains(gains_model(&c.eq_gains));
    let names: Vec<SharedString> = eq::PRESETS.iter().map(|(n, _)| (*n).into()).collect();
    p.set_eq_presets(ModelRc::from(Rc::new(VecModel::from(names))));
    p.set_version(env!("ANDROID_VERSION_NAME").into());
    if api::ALLOW_EXPLICIT.swap(c.allow_explicit, Relaxed) != c.allow_explicit {
        player.send(Cmd::AllowExplicit(c.allow_explicit));
    }
    api::ADD_TO_END.store(c.add_to_end, Relaxed);
    player.send(Cmd::Crossfade(c.crossfade()));
    player.eq.set(c.eq_on, c.eq_preamp, &c.eq_gains);

    let weak = ui.as_weak();
    let pl = player.clone();
    p.on_changed(move || {
        let Some(ui) = weak.upgrade() else { return };
        let p = ui.global::<Prof>();
        let mut c = settings::load();
        event("Настройки", "Изменены");
        let theme = theme_name(p.get_theme());
        if c.theme != theme {
            c.theme = theme.into();
            apply_theme(&ui);
        }
        let allow = !p.get_kids();
        if allow != c.allow_explicit {
            api::ALLOW_EXPLICIT.store(allow, Relaxed);
            pl.send(Cmd::AllowExplicit(allow));
        }
        c.allow_explicit = allow;
        c.add_to_end = p.get_to_end();
        c.wave_motion = p.get_wave_motion();
        c.limit_fps = p.get_limit_fps();
        c.target_fps = p.get_target_fps().clamp(15, 1000) as u16;
        apply_fps(&ui);
        c.android_transitions = p.get_transitions();
        c.cover_cache_mb = p.get_cache_mb().clamp(0, 512) as u32;
        c.audio_cache_mb = p.get_music_mb().clamp(128, 2048) as u32;
        c.cache_audio = p.get_cache_music();
        c.crossfade_len = p.get_fade_seconds().clamp(1, 10) as u32;
        let saving_changed = c.power_saving != p.get_saving();
        c.power_saving = p.get_saving();
        c.announcements = Some(ui.global::<crate::News>().get_enabled());
        if c.check_updates != p.get_auto_check() {
            configure_release_alerts(&p, p.get_auto_check() && c.release_alerts);
        }
        if (c.check_updates, c.update_on_wifi) != (p.get_auto_check(), p.get_auto_wifi()) {
            c.check_updates = p.get_auto_check();
            c.update_on_wifi = p.get_auto_wifi();
            crate::updates::changed(c.check_updates, c.update_on_wifi);
        }
        c.save_allow_art = p.get_allow_art();
        c.preload_tracks = p.get_preload();
        c.save_allow_prefetch = p.get_allow_preload();
        c.save_allow_motion = p.get_allow_motion();
        apply_saving(&ui, &c);
        if saving_changed { ui.invoke_refresh(); }
        let crossfade = if p.get_crossfade() { c.crossfade_len() } else { 0 };
        if crossfade != c.crossfade_secs {
            c.crossfade_secs = crossfade;
            pl.send(Cmd::Crossfade(c.crossfade()));
        }
        api::ADD_TO_END.store(c.add_to_end, Relaxed);
        settings::save(c);
    });

    let weak = ui.as_weak();
    p.on_less_ai_changed(move || {
        let Some(ui) = weak.upgrade() else { return };
        let on = ui.global::<Prof>().get_less_ai();
        LESS_AI_EDIT.set(LESS_AI_EDIT.get().wrapping_add(1));
        api::LESS_AI.store(on, Relaxed);
        let Some(api) = API.with(|a| a.borrow().clone()) else { return };
        std::thread::spawn(move || {
            if let Err(e) = api.set_account_setting("aiContentReductionEnabled", if on { "true" } else { "false" }) {
                log(format!("меньше ИИ: {e}"));
            }
        });
    });

    let (weak, pl) = (ui.as_weak(), player.clone());
    p.on_eq_changed(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut c = settings::load();
        c.eq_on = ui.global::<Prof>().get_eq_on();
        pl.eq.set(c.eq_on, c.eq_preamp, &c.eq_gains);
        settings::save(c);
    });

    let (weak, pl) = (ui.as_weak(), player.clone());
    p.on_eq_band(move |i, v| {
        let Some(ui) = weak.upgrade() else { return };
        let mut c = settings::load();
        let Some(g) = c.eq_gains.get_mut(i.max(0) as usize) else { return };
        *g = (v * 2.0).round() / 2.0;
        c.eq_preset = 0;
        let p = ui.global::<Prof>();
        p.get_eq_gains().set_row_data(i as usize, *g);
        p.set_eq_preset(0);
        pl.eq.set(c.eq_on, c.eq_preamp, &c.eq_gains);
        settings::save_band(c);
    });

    let (weak, pl) = (ui.as_weak(), player.clone());
    p.on_eq_pick(move |i| {
        let Some(ui) = weak.upgrade() else { return };
        let i = (i.max(0) as usize).min(eq::PRESETS.len() - 1);
        let mut c = settings::load();
        c.eq_preset = i;
        // «Своя настройка» оставляет то, что накручено руками.
        if i > 0 {
            c.eq_gains = eq::PRESETS[i].1;
        }
        let p = ui.global::<Prof>();
        p.set_eq_preset(i as i32);
        p.set_eq_gains(gains_model(&c.eq_gains));
        pl.eq.set(c.eq_on, c.eq_preamp, &c.eq_gains);
        settings::save(c);
    });

    p.on_link(|id| {
        let url = match id.as_str() {
            "plus" => "https://plus.yandex.ru/my".to_string(),
            "support" => SUPPORT_CHAT.into(),
            "account" => "https://id.yandex.ru/personal".into(),
            "help" => "https://yandex.ru/support/music-app-android/".into(),
            "terms" => "https://yandex.ru/legal/music_mobile_agreement/".into(),
            "privacy" => "https://yandex.ru/legal/confidential/".into(),
            "recommendations" => "https://music.yandex.ru/legal/recommendations/ru/#music".into(),
            "update" => concat!(env!("CARGO_PKG_REPOSITORY"), "/releases").into(),
            _ => return,
        };
        if !url.is_empty() {
            sys::open_url(&url);
        }
    });
}

fn refresh_avatar(ui: &App) {
    if ui.global::<Prof>().get_avatar().size().width != 0 { return; }
    let Some(url) = AVATAR.with_borrow(Clone::clone) else { return };
    let weak = ui.as_weak();
    let session = crate::Session::current();
    crate::IMAGES.with(|images| images.get(&url, 160, move |img| {
        if let Some(ui) = weak.upgrade().filter(|_| session.active()) {
            ui.global::<Prof>().set_avatar(img.clone());
        }
    }));
}

/// Логин уже приходит от плеера. Показываем имя и фото сразу после ответа
/// профиля, без повторного /account/status и ожидания /account/settings.
pub fn start(ui: &App, api: Arc<Api>) {
    API.with(|a| *a.borrow_mut() = Some(api.clone()));
    AVATAR.set(None);
    let version = LESS_AI_EDIT.get();
    let weak = ui.as_weak();
    crate::Session::spawn(move |session| {
        let target = weak.clone();
        let about = api.about();
        session.post(move || {
            let Some(ui) = target.upgrade() else { return };
            match about {
                Ok((name, avatar)) => {
                    ui.global::<Prof>().set_name(name.into());
                    AVATAR.set(avatar.map(|url| url.replace("islands-retina-50", "islands-200")));
                    refresh_avatar(&ui);
                }
                Err(e) => log(format!("профиль: {e}")),
            }
        });
        if !session.active() { return; }
        let less_ai = api.account_settings().ok().and_then(|v| v.get("aiContentReductionEnabled").and_then(|b| b.as_bool()));
        if let Some(on) = less_ai {
            session.post(move || {
                let Some(ui) = weak.upgrade() else { return };
                if version == LESS_AI_EDIT.get() {
                    api::LESS_AI.store(on, Relaxed);
                    ui.global::<Prof>().set_less_ai(on);
                }
            });
        }
    });
}

/// Забыть аккаунт: профиль пустой до следующего входа.
pub fn clear(ui: &App) {
    API.with(|a| *a.borrow_mut() = None);
    AVATAR.set(None);
    let p = ui.global::<Prof>();
    p.set_screen(0);
    p.set_less_ai(false);
    api::LESS_AI.store(false, Relaxed);
    p.set_name("".into());
    p.set_login("".into());
    p.set_avatar(Image::default());
}

pub(crate) fn apply_theme(ui: &App) {
    let theme = ui.global::<Prof>().get_theme();
    let dark = match theme {
        1 => false,
        2 | 3 => true,
        _ => sys::night_mode(),
    };
    ui.global::<T>().set_dark(dark);
    ui.global::<T>().set_amoled(theme == 3);
}

fn gains_model(g: &[f32; 10]) -> ModelRc<f32> {
    ModelRc::from(Rc::new(VecModel::from(g.to_vec())))
}

#[test]
fn theme_survives_config_roundtrip() {
    use yamusic_core::config::Config;
    for (i, name) in ["system", "light", "dark", "amoled"].into_iter().enumerate() {
        let mut c: Config = serde_json::from_str("{}").unwrap();
        c.theme = theme_name(i as i32).into();
        let saved = serde_json::to_string(&c).unwrap();
        let restored: Config = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.theme, name);
        assert_eq!(theme_index(&restored.theme), i as i32);
    }
    assert_eq!(theme_index("unknown"), 0);
    assert_eq!(theme_name(-1), "system");
}

#[test]
fn transition_preference_is_independent_from_older_motion_settings() {
    use yamusic_core::config::Config;
    let mut c: Config = serde_json::from_str(r#"{"wave_motion":false,"power_saving":true}"#).unwrap();
    assert!(c.android_transitions);
    c.android_transitions = false;
    c.wave_motion = true;
    let restored: Config = serde_json::from_slice(&serde_json::to_vec(&c).unwrap()).unwrap();
    assert!(restored.power_saving && restored.wave_motion && !restored.android_transitions);
}
