//! Android downloads. Only one queue can own the temporary files.
use crate::{sys, toast, Pages, UI};
use slint::ComponentHandle;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use yamusic_core::api::{Api, Track};
use yamusic_core::config::log;
use yamusic_core::data::save::{save_track_at_quality, saved_already, track_file_stem, Naming};

// Download preferences and the pending manual request live on the Slint thread.
use crate::{App, Prof};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::AtomicU64;
use yamusic_core::player::{LikeCompleted, Player, Status};

const PROFILES: [&str; 4] = ["Lossless", "MP3-320", "MP3-192", "Economy"];
static SESSION: AtomicU64 = AtomicU64::new(0);
static AUTO: AtomicBool = AtomicBool::new(false);
struct Request {
    api: Arc<Api>,
    folder: PathBuf,
    naming: Naming,
    tracks: Vec<Track>,
    likes: bool,
}
thread_local! {
    static PENDING:RefCell<Option<Request>>=const {RefCell::new(None)};
    static ACCOUNT:RefCell<Option<(Arc<Api>,Player)>>=const {RefCell::new(None)};
    static BACKLOG:RefCell<VecDeque<Track>>=const {RefCell::new(VecDeque::new())};
}

fn persist(ui: &App) {
    let p = ui.global::<Prof>();
    let path = sys::config_base().join("download-settings.json");
    let tmp = path.with_extension("tmp");
    let json = serde_json::json!({"quality":p.get_save_quality(),"auto":p.get_auto_save()});
    if std::fs::write(&tmp, json.to_string())
        .and_then(|_| std::fs::rename(tmp, path))
        .is_err()
    {
        toast("Не удалось сохранить настройки загрузок");
    }
}
pub fn bind(ui: &App) {
    let config = std::fs::read(sys::config_base().join("download-settings.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .unwrap_or_default();
    let p = ui.global::<Prof>();
    p.set_save_quality(config["quality"].as_u64().filter(|q| *q < 4).unwrap_or(0) as i32);
    let enabled = config["auto"].as_bool().unwrap_or(false);
    p.set_auto_save(enabled);
    AUTO.store(enabled, Ordering::Release);
    let w = ui.as_weak();
    p.on_set_auto_save(move |on| {
        let Some(ui) = w.upgrade() else { return };
        if on && !sys::storage_permission() {
            toast("Разрешите доступ к музыке и включите ещё раз");
            return;
        }
        ui.global::<Prof>().set_auto_save(on);
        AUTO.store(on, Ordering::Release);
        if !on {
            BACKLOG.with(|q| q.borrow_mut().clear())
        }
        persist(&ui);
    });
    let w = ui.as_weak();
    p.on_choose_save(move |q| {
        let Some(ui) = w.upgrade() else { return };
        let p = ui.global::<Prof>();
        if !(0..4).contains(&q) {
            return;
        }
        let prefs = p.get_save_prefs();
        let pending = PENDING.with(|r| r.take());
        p.set_save_dialog(false);
        if prefs {
            p.set_save_quality(q);
            persist(&ui);
        } else if let Some(req) = pending {
            enqueue(
                req.api,
                &req.folder,
                req.naming,
                req.tracks,
                req.likes,
                q as usize,
            );
        }
    });
    p.on_dismiss_save(|| {
        PENDING.with(|r| r.take());
    });
}
pub fn login(api: Arc<Api>, player: Player) {
    SESSION.fetch_add(1, Ordering::AcqRel);
    ACCOUNT.with(|a| a.replace(Some((api, player))));
}
pub fn logout(ui: &App) {
    SESSION.fetch_add(1, Ordering::AcqRel);
    ACCOUNT.with(|a| a.take());
    PENDING.with(|a| a.take());
    BACKLOG.with(|q| q.borrow_mut().clear());
    STOP.store(true, Ordering::Release);
    let p = ui.global::<Prof>();
    p.set_save_dialog(false);
    p.set_auto_save(false);
    AUTO.store(false, Ordering::Release);
    persist(ui);
}
pub fn on_like() -> Option<LikeCompleted> {
    if !AUTO.load(Ordering::Acquire) {
        return None;
    }
    let generation = SESSION.load(Ordering::Acquire);
    Some(Box::new(move |t, added, res| {
        if res.is_err() {
            return;
        }
        let track = t.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if generation != SESSION.load(Ordering::Acquire) || !AUTO.load(Ordering::Acquire) {
                return;
            }
            BACKLOG.with(|q| {
                let mut queue = q.borrow_mut();
                queue.retain(|prev| prev.id != track.id);
                if added {
                    queue.push_back(track);
                }
            });
            pump();
        });
    }))
}
fn pump() {
    if BUSY.load(Ordering::Acquire) || !AUTO.load(Ordering::Acquire) {
        return;
    }
    let Some((api, player)) = ACCOUNT.with(|a| a.borrow().clone()) else {
        return;
    };
    let Some(ui) = UI.get().and_then(|weak| weak.upgrade()) else {
        return;
    };
    let st = player.state();
    if st.status == Status::Ready && !st.has_plus {
        BACKLOG.with(|q| q.borrow_mut().clear());
        return;
    }
    let tracks: Vec<_> = BACKLOG.with(|q| {
        q.borrow_mut()
            .drain(..)
            .filter(|t| player.is_liked(&t.id))
            .collect()
    });
    if !tracks.is_empty() {
        let q = ui.global::<Prof>().get_save_quality();
        enqueue(
            api,
            Path::new("Likes"),
            Naming::Plain,
            tracks,
            true,
            q as usize,
        );
    }
}
fn ask(api: Arc<Api>, folder: PathBuf, naming: Naming, tracks: Vec<Track>, likes: bool) {
    if tracks.is_empty() {
        toast("Нет доступных треков");
        return;
    }
    if BUSY.load(Ordering::Acquire) {
        toast("Скачивание уже идёт");
        return;
    }
    let Some(ui) = UI.get().and_then(|weak| weak.upgrade()) else {
        return;
    };
    let p = ui.global::<Prof>();
    let count = crate::pages::tracks_word(tracks.len() as u64);
    p.set_save_caption(format!("{count} · выбери качество для этой загрузки").into());
    PENDING.with(|r| {
        r.replace(Some(Request {
            api,
            folder,
            naming,
            tracks,
            likes,
        }))
    });
    p.set_save_prefs(false);
    p.set_save_dialog(true);
}

pub fn safe_id(s: &str) -> String {
    let key: String = s
        .chars()
        .take(80)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if key.is_empty() {
        "Unknown".into()
    } else {
        key
    }
}

static BUSY: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
static LIKES: AtomicBool = AtomicBool::new(false);

fn report(active: bool, done: usize, total: usize, text: String) {
    let Some(weak) = UI.get().cloned() else {
        return;
    };
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = weak.upgrade() {
            let p = ui.global::<Pages>();
            p.set_saving_likes(active);
            p.set_likes_fraction(done as f32 / total.max(1) as f32);
            p.set_likes_status(text.into());
        }
    });
}

pub fn cancel() {
    if LIKES.load(Ordering::Acquire) {
        BACKLOG.with(|q| q.borrow_mut().clear());
        STOP.store(true, Ordering::Release);
        toast("Останавливаем скачивание…");
    }
}

pub fn likes(api: Arc<Api>, mut tracks: Vec<Track>) {
    let mut ids = HashSet::new();
    tracks.retain(|t| !t.id.is_empty() && ids.insert(t.id.clone()));
    ask(api, PathBuf::from("Likes"), Naming::Plain, tracks, true);
}

pub fn start(api: Arc<Api>, folder: &Path, naming: Naming, tracks: Vec<Track>) {
    ask(
        api,
        if folder.as_os_str().is_empty() {
            PathBuf::from("Tracks")
        } else {
            folder.to_owned()
        },
        naming,
        tracks,
        false,
    );
}

fn enqueue(
    api: Arc<Api>,
    folder: &Path,
    naming: Naming,
    tracks: Vec<Track>,
    likes: bool,
    quality: usize,
) {
    if tracks.is_empty() {
        toast("Нет доступных треков");
        return;
    }
    if !sys::storage_permission() {
        toast("Разрешите доступ к файлам и нажмите ещё раз");
        return;
    }
    let Some(music) = sys::music_dir() else {
        toast("Не нашлась папка «Музыка»");
        return;
    };
    if BUSY.swap(true, Ordering::AcqRel) {
        toast("Скачивание уже идёт");
        return;
    }
    STOP.store(false, Ordering::Release);
    LIKES.store(likes, Ordering::Release);
    let dir = music
        .join("YandexMusic")
        .join(folder)
        .join(PROFILES[quality]);
    let flac = quality == 0;
    let mp3 = [0u8, 0, 1, 2][quality];
    let total = tracks.len();
    if likes {
        report(true, 0, total, format!("Проверяем файлы · {total}"));
    }
    toast(format!(
        "Скачиваем {}",
        crate::pages::tracks_word(total as u64)
    ));
    let worker = std::thread::Builder::new()
        .name("music-download".into())
        .spawn(move || {
            let tmp = sys::cache_base().join("downloads");
            let (mut saved, mut skipped, mut failed) = (0, 0, 0);
            let mut reason = "Готово";
            let mut failed_in_row = 0;
            let mut names = HashMap::new();
            if likes {
                for t in &tracks {
                    *names
                        .entry(track_file_stem(t, naming).to_lowercase())
                        .or_insert(0usize) += 1;
                }
            }
            for (index, t) in tracks.iter().enumerate() {
                if STOP.load(Ordering::Acquire) {
                    reason = "Остановлено";
                    break;
                }
                // Two releases of the same song can share artist and title.
                let sub = if likes
                    && names
                        .get(&track_file_stem(t, naming).to_lowercase())
                        .copied()
                        .unwrap_or(0)
                        > 1
                {
                    dir.join(safe_id(&t.id))
                } else {
                    dir.clone()
                };
                let existing = saved_already(&sub, t, naming);
                if existing {
                    skipped += 1;
                } else {
                    match save_track_at_quality(
                        &api,
                        &tmp,
                        t,
                        naming,
                        flac,
                        mp3,
                        concat!("yamusic-rs ", env!("CARGO_PKG_VERSION")),
                        &STOP,
                    )
                    .and_then(|file| move_to(&file, &sub))
                    {
                        Ok(path) => {
                            sys::scan_file(&path);
                            saved += 1;
                            failed_in_row = 0;
                        }
                        Err(_) if STOP.load(Ordering::Acquire) => {
                            reason = "Остановлено";
                            break;
                        }
                        Err(e) => {
                            failed += 1;
                            failed_in_row += 1;
                            log(format!("скачивание {}: {e}", t.id));
                            if e.contains("os error 28") {
                                reason = "Не хватает места";
                                break;
                            }
                            if failed_in_row >= 5 {
                                reason = "Проверь сеть и память";
                                break;
                            }
                        }
                    }
                }
                if likes && (!existing || index % 25 == 0 || index + 1 == total) {
                    report(
                        true,
                        index + 1,
                        total,
                        format!("{} из {}  ·  ошибок {}", index + 1, total, failed),
                    );
                }
            }
            let text = if likes {
                format!("{reason} · новых {saved} · было {skipped} · ошибок {failed}")
            } else if total == 1 && failed == 0 {
                "Трек сохранён в «Музыку»".into()
            } else if total == 1 {
                "Не удалось скачать трек".into()
            } else {
                format!("Сохранено {} из {total}, ошибок {failed}", saved + skipped)
            };
            if likes {
                report(false, saved + skipped + failed, total, text.clone());
            }
            LIKES.store(false, Ordering::Release);
            BUSY.store(false, Ordering::Release);
            toast(text);
            let _ = slint::invoke_from_event_loop(pump);
        });
    if worker.is_err() {
        LIKES.store(false, Ordering::Release);
        BUSY.store(false, Ordering::Release);
        if likes {
            report(false, 0, total, "Не удалось запустить очередь".into());
        }
        toast("Не удалось запустить скачивание");
    }
}

// Android 11+ requires a media extension even for a temporary file in Music.
// Keep partial copies separate so an interruption never looks like a finished song.
fn move_to(file: &Path, dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let dst = dir.join(file.file_name().ok_or("пустое имя файла")?);
    if dst.exists() && dst.metadata().is_ok_and(|m| m.len() > 0) {
        return Err("Файл с таким именем уже есть".into());
    }
    if std::fs::rename(file, &dst).is_err() {
        let ext = file.extension().and_then(|x| x.to_str()).unwrap_or("mp3");
        let partial = dir.join(format!(
            "RS-partial-{}-{}.{ext}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let mut src = std::fs::File::open(file).map_err(|e| e.to_string())?;
        let mut out = std::fs::File::create_new(&partial).map_err(|e| e.to_string())?;
        let copy = std::io::copy(&mut src, &mut out).and_then(|_| out.sync_all());
        drop(out);
        if let Err(e) = copy.and_then(|_| std::fs::rename(&partial, &dst)) {
            let _ = std::fs::remove_file(&partial);
            return Err(e.to_string());
        }
        let _ = std::fs::remove_file(file);
    }
    Ok(dst)
}
