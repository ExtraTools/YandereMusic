//! Один снимок настроек на процесс. Файлы и Keystore обновляются по порядку вне потока Slint.

use crate::sys;
use slint::ComponentHandle;
use yamusic_core::{audio::cache, data::images};
use jni::objects::JString;
use jni::{jni_sig, jni_str};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::Duration;
use yamusic_core::config::{log, Config, Secrets};

const CLASS: &str = "app.local.yamusicrs.likes.SessionSecrets";
pub const SECRETS: Secrets = Secrets { open, seal, forget };

fn open(value: &str) -> Option<String> {
    sys::with_env(|env, context| {
        let class = sys::app_class(env, context, CLASS)?;
        let value = env.new_string(value)?;
        let result = env.call_static_method(class, jni_str!("open"), jni_sig!("(Ljava/lang/String;)Ljava/lang/String;"), &[(&value).into()])?.l()?;
        let text: String = env.cast_local::<JString>(result)?.try_to_string(env)?;
        Ok(text)
    })
}

fn seal(name: &str, value: &str) -> Option<String> {
    sys::with_env(|env, context| {
        let class = sys::app_class(env, context, CLASS)?;
        let name = env.new_string(name)?;
        let value = env.new_string(value)?;
        let result = env.call_static_method(class, jni_str!("seal"), jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"),
            &[(&name).into(), (&value).into()])?.l()?;
        let text: String = env.cast_local::<JString>(result)?.try_to_string(env)?;
        Ok(text)
    })
}

fn forget(name: &str) {
    // Удаление выполняется строго после уже поставленных в очередь записей со старым ключом.
    let _ = store().tx.send(Write::Forget(name.to_owned()));
}

enum Write {
    Save(Box<Config>, bool),
    Forget(String),
    Downloads(usize, bool, bool),
    Queue(crate::download::Disk),
    CoverLimit(u32),
    AudioLimit(u32),
    ClearCovers,
    ClearAudio(bool),
    InspectCache,
    Flush,
}

struct Store {
    current: Mutex<Config>,
    downloads: Mutex<(usize, bool, bool)>,
    tx: mpsc::Sender<Write>,
}

static STORE: OnceLock<Store> = OnceLock::new();

pub fn flush() {
    if let Some(store) = STORE.get() {
        let _ = store.tx.send(Write::Flush);
    }
}

fn store() -> &'static Store {
    STORE.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut pending = None;
            while let Some(task) = pending.take().or_else(|| rx.recv().ok()) {
                match task {
                    Write::Flush => {}
                    Write::CoverLimit(mb) => images::set_cache_limit(mb),
                    Write::AudioLimit(mb) => cache::set_limit(mb),
                    Write::InspectCache => inspect_cache(),
                    Write::ClearAudio(notify) => {
                        yamusic_core::diagnostics::event("Кэш", "Очистка музыки");
                        let cleared = cache::clear();
                        if notify {
                            crate::toast(if cleared { "Кэш музыки очищен" } else { "Не удалось очистить весь кэш музыки" });
                            inspect_cache();
                        }
                    }
                    Write::ClearCovers => {
                        yamusic_core::diagnostics::event("Кэш", "Очистка обложек");
                        if images::clear_cache() {
                            crate::toast("Кэш обложек очищен");
                        } else {
                            crate::toast("Не удалось полностью очистить кэш обложек");
                        }
                        inspect_cache();
                    }
                    Write::Queue(task) => task.run(),
                    Write::Downloads(quality, auto, wifi) => {
                        let path = sys::config_base().join("download-settings.json");
                        let tmp = path.with_extension("tmp");
                        let json = serde_json::json!({"quality": quality, "auto": auto, "wifi_only": wifi});
                        if std::fs::write(&tmp, json.to_string()).and_then(|_| std::fs::rename(tmp, path)).is_err() {
                            crate::toast("Не удалось сохранить настройки загрузок");
                        }
                    }
                    Write::Forget(name) => {
                        if sys::with_env(|env, context| {
                            let class = sys::app_class(env, context, CLASS)?;
                            let name = env.new_string(name)?;
                            env.call_static_method(class, jni_str!("forget"), jni_sig!("(Ljava/lang/String;)V"), &[(&name).into()])?;
                            Ok(())
                        }).is_none() {
                            log("не удалось удалить ключ входа");
                        }
                    }
                    Write::Save(mut config, delay) => {
                        // При перетаскивании ползунка слышно каждое значение, на диск попадает последнее.
                        if delay {
                            while let Ok(next) = rx.recv_timeout(Duration::from_millis(250)) {
                                match next {
                                    Write::Save(new, true) => config = new,
                                    Write::Flush => break,
                                    other => { pending = Some(other); break; }
                                }
                            }
                            if matches!(pending, Some(Write::Save(..) | Write::Forget(_))) {
                                continue;
                            }
                        }
                        if let Err(e) = config.try_save() {
                            log(format!("сохранение настроек: {e}"));
                            crate::toast("Не удалось сохранить вход или настройки");
                        }
                    }
                }
            }
        });
        let json = std::fs::read(sys::config_base().join("download-settings.json"))
            .ok().and_then(|data| serde_json::from_slice::<serde_json::Value>(&data).ok()).unwrap_or_default();
        let quality = json["quality"].as_u64().filter(|q| *q < 4).unwrap_or_default() as usize;
        let auto = json["auto"].as_bool().unwrap_or_default();
        let wifi = json["wifi_only"].as_bool().unwrap_or_default();
        let config = Config::load();
        let _ = tx.send(Write::AudioLimit(audio_limit(&config)));
        let _ = tx.send(Write::CoverLimit(config.cover_cache_mb));
        Store { current: Mutex::new(config), downloads: Mutex::new((quality, auto, wifi)), tx }
    })
}

fn audio_limit(config: &Config) -> u32 {
    if config.cache_audio { config.audio_cache_mb.clamp(128, 2048) } else { 0 }
}

pub fn cache_usage() {
    let _ = store().tx.send(Write::InspectCache);
}

pub fn clear_audio(notify: bool) {
    let _ = store().tx.send(Write::ClearAudio(notify));
}

fn inspect_cache() {
    let Some(weak) = crate::ui_weak() else { return };
    let (music, tracks) = cache::usage();
    let covers = images::usage();
    let amount = |bytes: u64| match bytes {
        0 => "0 МБ".to_owned(),
        1..=1048575 => format!("{} КБ", bytes.div_ceil(1024)),
        _ => format!("{:.1} МБ", bytes as f64 / 1048576.0).replace('.', ","),
    };
    let _ = weak.upgrade_in_event_loop(move |ui| {
        let p = ui.global::<crate::Prof>();
        p.set_music_usage(format!("{} · {}", amount(music), crate::pages::tracks_word(tracks as u64)).into());
        p.set_covers_usage(amount(covers).into());
        p.set_music_used(music as f32 / 1048576.0);
        p.set_covers_used(covers as f32 / 1048576.0);
    });
}

pub fn clear_covers() {
    let _ = store().tx.send(Write::ClearCovers);
}

pub fn post_disk(task: crate::download::Disk) {
    let _ = store().tx.send(Write::Queue(task));
}

pub fn downloads() -> (usize, bool, bool) {
    *store().downloads.lock().unwrap()
}

pub fn save_downloads(quality: usize, auto: bool, wifi: bool) {
    let store = store();
    *store.downloads.lock().unwrap() = (quality, auto, wifi);
    let _ = store.tx.send(Write::Downloads(quality, auto, wifi));
}

pub fn load() -> Config {
    store().current.lock().unwrap().clone()
}

/// При возврате в приложение для проверки разрешения не требуется копировать весь Config.
pub fn release_alerts() -> bool {
    store().current.lock().unwrap().release_alerts
}

pub fn save(config: Config) {
    write(config, false)
}

pub fn save_band(config: Config) {
    write(config, true)
}

fn write(config: Config, delay: bool) {
    let store = store();
    let previous = std::mem::replace(&mut *store.current.lock().unwrap(), config.clone());
    if !delay && config.diagnostics && config.diagnostics == previous.diagnostics {
        let changes = [
            (config.theme != previous.theme, "Тема"),
            (config.quality != previous.quality, "Качество воспроизведения"),
            (config.cache_audio != previous.cache_audio || audio_limit(&config) != audio_limit(&previous), "Аудиокэш"),
            (config.cover_cache_mb != previous.cover_cache_mb, "Кэш обложек"),
            (config.check_updates != previous.check_updates || config.update_on_wifi != previous.update_on_wifi, "Обновления"),
            (config.wave_motion != previous.wave_motion, "Анимация волны"),
            (config.limit_fps != previous.limit_fps || config.target_fps != previous.target_fps, "Частота кадров"),
            (config.power_saving != previous.power_saving, "Энергосбережение"),
            (config.save_allow_prefetch != previous.save_allow_prefetch, "Предзагрузка"),
            (config.eq_on != previous.eq_on, "Эквалайзер"),
        ];
        for (changed, name) in changes {
            if changed { yamusic_core::diagnostics::event("Настройки", name); }
        }
    }
    if audio_limit(&config) != audio_limit(&previous) {
        let _ = store.tx.send(Write::AudioLimit(audio_limit(&config)));
    }
    if config.cover_cache_mb != previous.cover_cache_mb {
        let _ = store.tx.send(Write::CoverLimit(config.cover_cache_mb));
    }
    let _ = store.tx.send(Write::Save(Box::new(config), delay));
}
