//! Профиль и настройки.

use crate::{original, settings, sys, App, Prof, T};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedPixelBuffer, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use yamusic_core::api::{self, Api};
use yamusic_core::audio::eq;
use yamusic_core::config::log;
use yamusic_core::player::{Cmd, Player};

const SUPPORT_CHAT: &str =
    "https://yandex.ru/chat?context=%7B%22entrypoint%22%3A%22web_desktop%22%7D#/user/ee219503-b69b-9484-405b-6877a510e13c";

thread_local! {
    static RELEASE: RefCell<Option<yamusic_core::update::AndroidRelease>> = const { RefCell::new(None) };
    static API: RefCell<Option<Arc<Api>>> = const { RefCell::new(None) };
}

/// Картинки тем из APK оригинала.
pub fn load_pictures(weak: slint::Weak<App>) {
    let Some(mut apk) = original::Apk::open_density_split() else { return };
    let images = ["system_theme", "light_theme", "dark_theme"].map(|name| {
        yamusic_core::data::images::decode(&apk.raster(name)?, 768)
    });
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = weak.upgrade() else { return };
        let [system, light, dark] = images.map(|img| img.map(|img| {
            Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&img.pixels, img.width, img.height))
        }).unwrap_or_default());
        let p = ui.global::<Prof>();
        p.set_theme_system(system);
        p.set_theme_light(light);
        p.set_theme_dark(dark);
    });
}

fn apply_saving(ui: &App, config: &yamusic_core::config::Config) {
    let art = !config.power_saving || config.save_allow_art;
    let preload = !config.power_saving || config.save_allow_prefetch;
    yamusic_core::player::PREFETCH.store(preload, std::sync::atomic::Ordering::Release);
    let changed = yamusic_core::data::images::artwork() != art;
    yamusic_core::data::images::set_artwork(art);
    ui.global::<crate::Now>().set_artwork(art);
    if changed {
        crate::media::changed();
        ui.global::<crate::Now>().set_queue(slint::ModelRc::default());
        crate::request_refresh();
        if art {
            crate::now::refresh_art();
            crate::pages::refresh_art();
        } else {
            crate::IMAGES.with(|images| images.reset());
        }
    }
}

fn check_update() {
    use yamusic_core::update::{check_android, AppInfo};
    let Some(ui) = crate::ui_weak().and_then(|w| w.upgrade()) else { return };
    let p = ui.global::<Prof>();
    if p.get_checking_update() || p.get_downloading() { return; }
    RELEASE.with(|release| release.take());
    p.set_checking_update(true);
    p.set_update_status("Проверяем обновления…".into());
    p.set_apk_size("".into());
    p.set_patch_size("".into());
    // Проверка относится к окну и не должна прерываться при смене аккаунта.
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let app = AppInfo {
            name: "YandereMusic",
            version: env!("ANDROID_VERSION_NAME"),
            repository: env!("CARGO_PKG_REPOSITORY"),
        };
        let result = check_android(app, env!("ANDROID_VERSION_CODE").parse().unwrap());
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let p = ui.global::<Prof>();
            p.set_checking_update(false);
            match result {
                Ok(Some(release)) => {
                    p.set_update_status(format!("Доступна версия {}", release.version).into());
                    let size = |asset: &yamusic_core::update::AndroidAsset| {
                        SharedString::from(format!("{:.1} МБ", asset.bytes as f64 / 1_000_000.0))
                    };
                    p.set_apk_size(release.apk.as_ref().map(size).unwrap_or_default());
                    p.set_patch_size(release.patch.as_ref().map(size).unwrap_or_default());
                    RELEASE.with(|slot| slot.replace(Some(release)));
                }
                Ok(None) => p.set_update_status("Установлена актуальная версия".into()),
                Err(error) if error.starts_with("GitHub ограничил запросы") => p.set_update_status(error.into()),
                Err(_) => p.set_update_status("Не удалось проверить обновления".into()),
            }
        });
    });
}

fn download_update(patch: bool) {
    let Some(ui) = crate::ui_weak().and_then(|w| w.upgrade()) else { return };
    let p = ui.global::<Prof>();
    if p.get_downloading() || p.get_checking_update() { return; }
    let started = RELEASE.with(|slot| {
        let release = slot.borrow();
        let Some(release) = release.as_ref() else { return false };
        let file = if patch { &release.patch } else { &release.apk };
        file.as_ref().is_some_and(|asset| sys::download_update(asset, patch))
    });
    p.set_downloading(started);
    p.set_update_status(if started { "Подключаемся к GitHub…" } else { "Повтори проверку обновлений" }.into());
}

#[no_mangle]
pub extern "system" fn Java_app_local_yamusicrs_likes_MusicActivity_updateStatus(
    mut env: jni::EnvUnowned, _: jni::objects::JClass, value: jni::objects::JString, busy: i32,
) {
    if let jni::Outcome::Ok(status) = env.with_env(|env| value.try_to_string(env)).into_outcome() {
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = crate::ui_weak().and_then(|w| w.upgrade()) else { return };
            let p = ui.global::<Prof>();
            p.set_downloading(busy != 0);
            p.set_update_status(status.into());
        });
    }
}

/// Настройки из config.json в интерфейс и плеер, кнопки экранов настроек.
pub fn bind(ui: &App, player: &Player) {
    let c = settings::load();
    let p = ui.global::<Prof>();
    p.set_theme(match c.theme.as_str() {
        "light" => 1,
        "dark" => 2,
        _ => 0,
    });
    apply_theme(ui);
    p.set_kids(!c.allow_explicit);
    p.set_to_end(c.add_to_end);
    p.set_wave_motion(c.wave_motion);
    p.set_cache_mb(c.cover_cache_mb.min(512) as i32);
    p.on_clear_covers(|| {
        crate::IMAGES.with(|images| images.clear());
        settings::clear_covers();
    });
    p.set_saving(c.power_saving);
    p.set_auto_check(c.check_updates);
    p.set_allow_art(c.save_allow_art);
    p.set_allow_preload(c.save_allow_prefetch);
    p.set_allow_motion(c.save_allow_motion);
    apply_saving(ui, &c);
    p.set_crossfade(c.crossfade_secs > 0);
    p.set_eq_on(c.eq_on);
    p.set_eq_preset(c.eq_preset.min(eq::PRESETS.len() - 1) as i32);
    p.set_eq_gains(gains_model(&c.eq_gains));
    let names: Vec<SharedString> = eq::PRESETS.iter().map(|(n, _)| (*n).into()).collect();
    p.set_eq_presets(ModelRc::from(Rc::new(VecModel::from(names))));
    p.set_version(concat!(env!("ANDROID_VERSION_NAME"), " · сборка ", env!("ANDROID_VERSION_CODE")).into());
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
        c.theme = ["system", "light", "dark"][p.get_theme().clamp(0, 2) as usize].into();
        apply_theme(&ui);
        let allow = !p.get_kids();
        if allow != c.allow_explicit {
            api::ALLOW_EXPLICIT.store(allow, Relaxed);
            pl.send(Cmd::AllowExplicit(allow));
        }
        c.allow_explicit = allow;
        c.add_to_end = p.get_to_end();
        c.wave_motion = p.get_wave_motion();
        c.cover_cache_mb = p.get_cache_mb().clamp(0, 512) as u32;
        let saving_changed = c.power_saving != p.get_saving();
        c.power_saving = p.get_saving();
        c.check_updates = p.get_auto_check();
        c.save_allow_art = p.get_allow_art();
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

    p.on_check_update(check_update);
    p.on_download_update(download_update);
    if c.check_updates { check_update(); }
    p.on_pick_update(sys::pick_update);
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

/// Имя, логин, аватар и «Меньше ИИ» вошедшего аккаунта.
pub fn start(ui: &App, api: Arc<Api>) {
    API.with(|a| *a.borrow_mut() = Some(api.clone()));
    let weak = ui.as_weak();
    crate::Session::spawn(move |session| {
        let about = api.about();
        let login = api.account().map(|a| a.login).unwrap_or_default();
        let less_ai = api.account_settings().ok().and_then(|v| v.get("aiContentReductionEnabled").and_then(|b| b.as_bool()));
        session.post(move || {
            let Some(ui) = weak.upgrade() else { return };
            let p = ui.global::<Prof>();
            p.set_login(login.into());
            if let Some(on) = less_ai {
                api::LESS_AI.store(on, Relaxed);
                p.set_less_ai(on);
            }
            match about {
                Ok((name, avatar)) => {
                    p.set_name(name.into());
                    if let Some(url) = avatar {
                        let url = url.replace("islands-retina-50", "islands-200");
                        let weak = ui.as_weak();
                        crate::IMAGES.with(|i| {
                            i.get(&url, 160, move |img| {
                                if let Some(ui) = weak.upgrade() {
                                    ui.global::<Prof>().set_avatar(img.clone());
                                }
                            })
                        });
                    }
                }
                Err(e) => log(format!("профиль: {e}")),
            }
        });
    });
}

/// Забыть аккаунт: профиль пустой до следующего входа.
pub fn clear(ui: &App) {
    API.with(|a| *a.borrow_mut() = None);
    let p = ui.global::<Prof>();
    p.set_screen(0);
    p.set_checking_update(false);
    p.set_less_ai(false);
    api::LESS_AI.store(false, Relaxed);
    p.set_name("".into());
    p.set_login("".into());
    p.set_avatar(Image::default());
}

fn apply_theme(ui: &App) {
    let dark = match ui.global::<Prof>().get_theme() {
        1 => false,
        2 => true,
        _ => sys::night_mode(),
    };
    ui.global::<T>().set_dark(dark);
}

fn gains_model(g: &[f32; 10]) -> ModelRc<f32> {
    ModelRc::from(Rc::new(VecModel::from(g.to_vec())))
}
