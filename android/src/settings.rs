//! Один снимок настроек на процесс. Файлы и Keystore обновляются по порядку вне потока Slint.

use crate::sys;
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
    Downloads(usize, bool),
    CoverLimit(u32),
    ClearCovers,
    Flush,
}

struct Store {
    current: Mutex<Config>,
    downloads: Mutex<(usize, bool)>,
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
                    Write::CoverLimit(mb) => yamusic_core::data::images::set_cache_limit(mb),
                    Write::ClearCovers => {
                        if yamusic_core::data::images::clear_cache() {
                            crate::toast("Кэш обложек очищен");
                        } else {
                            crate::toast("Не удалось полностью очистить кэш обложек");
                        }
                    }
                    Write::Downloads(quality, auto) => {
                        let path = sys::config_base().join("download-settings.json");
                        let tmp = path.with_extension("tmp");
                        let json = serde_json::json!({"quality": quality, "auto": auto});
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
        let config = Config::load();
        let _ = tx.send(Write::CoverLimit(config.cover_cache_mb));
        Store { current: Mutex::new(config), downloads: Mutex::new((quality, auto)), tx }
    })
}

pub fn clear_covers() {
    let _ = store().tx.send(Write::ClearCovers);
}

pub fn downloads() -> (usize, bool) {
    *store().downloads.lock().unwrap()
}

pub fn save_downloads(quality: usize, auto: bool) {
    let store = store();
    *store.downloads.lock().unwrap() = (quality, auto);
    let _ = store.tx.send(Write::Downloads(quality, auto));
}

pub fn load() -> Config {
    store().current.lock().unwrap().clone()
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
    if config.cover_cache_mb != previous.cover_cache_mb {
        let _ = store.tx.send(Write::CoverLimit(config.cover_cache_mb));
    }
    let _ = store.tx.send(Write::Save(Box::new(config), delay));
}
