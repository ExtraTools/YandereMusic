//! Выбор качества и отображение очереди. Активная задача живёт независимо от окна.

mod storage;
use crate::pages::tracks_word;

#[path = "../../shared/download/catalog.rs"]
mod catalog;
pub use catalog::local_key;
pub(crate) fn device_list() -> DeviceList { catalog::device_list() }
pub(crate) type DeviceList = catalog::DeviceList;
#[path = "../../shared/download/journal.rs"]
mod journal;
#[path = "../../shared/download/queue.rs"]
mod queue;
pub(crate) use journal::Disk;
use crate::settings::post_disk;
pub use queue::{cancel, login, pause, safe_id};
pub(crate) use queue::{Progress, Wait};
use queue::{busy, enqueue, Request};
use crate::{sys, toast, ui_weak, App, Pages, Prof};
use slint::ComponentHandle;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use yamusic_core::api::{Api, Track};
use yamusic_core::data::save::Naming;

thread_local! {
    static DISPLAYED: Cell<u64> = const { Cell::new(0) };
    static PENDING: RefCell<Option<Request>> = const { RefCell::new(None) };
}

/// Сверяем библиотеку только после ответа сервера. Автоскачивание имеет
/// собственную привязку к аккаунту и работает также из уведомления.
pub fn on_like() -> Option<yamusic_core::player::LikeCompleted> {
    let auto = queue::on_like();
    let session = crate::Session::current();
    Some(Box::new(move |track, added, result| {
        if result.is_ok() { session.post(crate::pages::like_confirmed); }
        if let Some(done) = auto { done(track, added, result); }
    }))
}

fn show_progress(ui: &App) {
    let progress = queue::progress();
    let pages = ui.global::<Pages>();
    pages.set_saving_likes(progress.active);
    pages.set_download_paused(progress.paused);
    pages.set_likes_fraction(progress.fraction);
    let prof = ui.global::<Prof>();
    prof.set_queue_status(progress.text.clone().into());
    prof.set_queue_active(progress.active);
    let (pending, failed) = if progress.active { Default::default() } else { queue::saved_batches() };
    prof.set_queue_resume(pending.into());
    prof.set_queue_retry(failed.into());
    let (label, retry) = if progress.active { Default::default() } else { queue::saved_likes() };
    prof.set_queue_likes(label.into());
    prof.set_queue_likes_retry(retry);
    prof.set_queue_paused(progress.paused);
    pages.set_likes_status(progress.text.into());
}

fn update_checks(ui: &App) {
    DISPLAYED.set(catalog::generation());
    let now = ui.global::<crate::Now>();
    now.set_catalog_revision(now.get_catalog_revision().wrapping_add(1));
}

// На коротком переключении окон не обходим Music и MediaStore заново.
// Ручной поиск и окончание загрузки не зависят от интервала.
struct Scan {
    running: bool,
    repeat: bool,
    last: Option<Instant>,
}

static SCAN: Mutex<Scan> = Mutex::new(Scan { running: false, repeat: false, last: None });

pub fn refresh_on_return(ui: &App) {
    // Пока окно скрыто, счётчик рисует только системное уведомление.
    show_progress(ui);
    update_checks(ui);
    scan(false);
}

pub(crate) fn refresh_catalog() {
    scan(true);
}

fn scan(force: bool) {
    {
        let mut state = SCAN.lock().unwrap();
        if state.running {
            state.repeat |= force;
            return;
        }
        if !force && state.last.is_some_and(|time| time.elapsed() < Duration::from_secs(30)) {
            return;
        }
        state.running = true;
    }
    let worker = std::thread::Builder::new().name("music-index".into()).spawn(|| loop {
        let (count, complete) = catalog::refresh();
        let mut state = SCAN.lock().unwrap();
        if std::mem::take(&mut state.repeat) { continue; }
        state.running = false;
        state.last = complete.then(Instant::now);
        drop(state);
        if let Some(weak) = ui_weak() {
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let label = if complete {
                    format!("Файлов на устройстве · {count}")
                } else {
                    "Медиатека временно недоступна. Повтори поиск".to_string()
                };
                ui.global::<Prof>().set_local_status(label.into());
                ui.global::<Pages>().set_device_scanning(false);
                crate::pages::device_changed();
                update_checks(&ui);
            });
        }
        break;
    });
    if worker.is_err() {
        SCAN.lock().unwrap().running = false;
        if let Some(weak) = ui_weak() {
            let _ = weak.upgrade_in_event_loop(|ui| ui.global::<Pages>().set_device_scanning(false));
        }
        toast("Не удалось запустить поиск музыки");
    }
}

#[no_mangle]
pub extern "system" fn Java_app_local_yamusicrs_likes_MusicActivity_rescan(
    _: jni::EnvUnowned, _: jni::objects::JClass,
) {
    refresh_catalog();
}

fn progress_changed(finished: bool) {
    // Ожидание сети, пауза и повторный проход по уже сохранённым файлам
    // не меняют медиатеку. Не запускаем обход MediaStore на каждый такой проход.
    if finished {
        static SCANNED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let generation = catalog::generation();
        if SCANNED.swap(generation, Ordering::Relaxed) != generation { refresh_catalog(); }
    }
    if !crate::VISIBLE.load(Ordering::Acquire) { return; }
    let (weak, pending) = {
        let window = crate::UI.lock().unwrap();
        let Some(window) = window.as_ref() else { return };
        let flag = &window.progress_pending;
        if flag.swap(true, Ordering::AcqRel) { return; }
        (window.weak.clone(), flag.clone())
    };
    // В большой коллекции несколько десятков пропусков могут прийти за один кадр.
    let queued = pending.clone();
    if weak.upgrade_in_event_loop(move |ui| {
        queued.store(false, Ordering::Release);
        show_progress(&ui);
        if DISPLAYED.get() != catalog::generation() { update_checks(&ui); }
    }).is_err() {
        pending.store(false, Ordering::Release);
    }
}

fn persist(ui: &App) {
    let p = ui.global::<Prof>();
    let quality = p.get_save_quality() as usize;
    let auto = p.get_auto_save();
    let wifi = p.get_download_wifi();
    queue::configure(quality, auto, wifi);
    crate::settings::save_downloads(quality, auto, wifi);
}

pub fn bind(ui: &App) {
    let _ = yamusic_core::player::LOCAL_AUDIO.set(catalog::open);
    let _ = yamusic_core::player::DEVICE_LIBRARY.set(|| catalog::device_list().tracks);
    let _ = yamusic_core::data::images::LOCAL_ART.set(catalog::open_art);
    ui.global::<crate::Now>().on_saved(|key, _| catalog::contains(key.as_str()));
    refresh_catalog();
    let (quality, auto, wifi) = crate::settings::downloads();
    let p = ui.global::<Prof>();
    p.on_find_music(sys::find_music);
    p.on_cancel_download(cancel);
    p.on_pause_download(pause);
    p.set_save_quality(quality as i32);
    p.set_auto_save(auto);
    p.set_download_wifi(wifi);
    queue::configure(quality, auto, wifi);
    let w = ui.as_weak();
    p.on_set_download_wifi(move |enabled| {
        let Some(ui) = w.upgrade() else { return };
        ui.global::<Prof>().set_download_wifi(enabled);
        persist(&ui);
    });
    p.on_continue_saved(|errors, only_likes| {
        if !sys::storage_permission() {
            toast("Разреши доступ к музыке и повтори");
            return;
        }
        sys::request_download_notifications();
        queue::continue_saved(errors, only_likes);
    });
    p.on_forget_saved(queue::forget_saved);
    show_progress(ui);
    let w = ui.as_weak();
    p.on_set_auto_save(move |on| {
        let Some(ui) = w.upgrade() else { return };
        if on && !sys::storage_permission() {
            toast("Разрешите доступ к музыке и включите ещё раз");
            return;
        }
        if on { sys::request_download_notifications(); }
        ui.global::<Prof>().set_auto_save(on);
        persist(&ui);
    });
    let w = ui.as_weak();
    p.on_choose_save(move |q| {
        let Some(ui) = w.upgrade() else { return };
        let p = ui.global::<Prof>();
        if !(0..4).contains(&q) { return; }
        let pending = PENDING.with(|r| r.take());
        p.set_save_dialog(false);
        if p.get_save_prefs() {
            p.set_save_quality(q);
            persist(&ui);
        } else if let Some(req) = pending {
            if sys::storage_permission() {
                sys::request_download_notifications();
                enqueue(req, q as usize);
            } else {
                toast("Разрешите доступ к файлам и нажмите ещё раз");
            }
        }
    });
    p.on_dismiss_save(|| { PENDING.with(|r| r.take()); });
}

pub fn logout(ui: &App) {
    queue::logout();
    PENDING.with(|r| r.take());
    let p = ui.global::<Prof>();
    p.set_save_dialog(false);
    p.set_auto_save(false);
    persist(ui);
    show_progress(ui);
}

fn estimate(seconds: f64, kbps: f64) -> slint::SharedString {
    let mb = seconds * kbps / 8000.0;
    if mb >= 1000.0 {
        format!("≈ {:.1} ГБ", mb / 1000.0).replace('.', ",").into()
    } else {
        format!("≈ {:.0} МБ", mb.max(1.0)).into()
    }
}

fn ask(api: Arc<Api>, folder: PathBuf, naming: Naming, tracks: Vec<Track>, likes: bool) {
    let request = Request::new(api, folder, naming, tracks, likes);
    if request.tracks.is_empty() {
        toast("Нет доступных треков");
        return;
    }
    if busy() {
        toast("Скачивание уже идёт");
        return;
    }
    let Some(ui) = ui_weak().and_then(|weak| weak.upgrade()) else { return };
    let p = ui.global::<Prof>();
    let count = crate::pages::tracks_word(request.tracks.len() as u64);
    let seconds: f64 = request.tracks.iter().map(|t| {
        if t.duration_ms == 0 { 210.0 } else { t.duration_ms as f64 / 1000.0 }
    }).sum();
    p.set_save_caption(format!("{count} · примерный размер").into());
    let folders: Vec<slint::SharedString> = (0..queue::PROFILES.len())
        .map(|q| format!("Music/{}/", request.relative(q).display()).into())
        .collect();
    p.set_save_folders(slint::ModelRc::new(slint::VecModel::from(folders)));
    p.set_size_flac(estimate(seconds, 1000.0));
    p.set_size_high(estimate(seconds, 320.0));
    p.set_size_normal(estimate(seconds, 192.0));
    p.set_size_low(estimate(seconds, 96.0));
    PENDING.with(|r| r.replace(Some(request)));
    p.set_save_prefs(false);
    p.set_save_dialog(true);
}

pub fn likes(api: Arc<Api>, tracks: Vec<Track>) {
    ask(api, PathBuf::from("Likes"), Naming::Plain, tracks, true);
}

pub fn start(api: Arc<Api>, folder: &Path, naming: Naming, tracks: Vec<Track>) {
    let dir = if folder.as_os_str().is_empty() { PathBuf::from("Tracks") } else { folder.to_owned() };
    ask(api, dir, naming, tracks, false);
}

/// Явные действия вместо переключателя, чтобы повторное нажатие в старой
/// шторке не сняло паузу с другой очереди.
#[no_mangle]
pub extern "system" fn Java_app_local_yamusicrs_likes_DownloadService_command(
    _: jni::EnvUnowned, _: jni::objects::JClass, job: i64, action: i32,
) {
    use queue::Command;
    let cmd = match action {
        1 => Command::Pause,
        2 => Command::Resume,
        3 => Command::Cancel,
        4 => Command::Timeout,
        5 => Command::Unavailable,
        _ => return,
    };
    queue::command(Some(job as u64), cmd);
}

#[no_mangle]
pub extern "system" fn Java_app_local_yamusicrs_likes_DownloadNetwork_changed(
    mut env: jni::EnvUnowned, _: jni::objects::JClass, job: i64,
    online: jni::sys::jboolean, address: jni::objects::JString,
) {
    use queue::Network;
    let network = if !online {
        Network::Offline
    } else if let jni::Outcome::Ok(value) = env.with_env(|env| address.try_to_string(env)).into_outcome() {
        value.parse().map(Network::Wifi).unwrap_or(Network::Online)
    } else {
        Network::Online
    };
    queue::network(job as u64, network);
}
