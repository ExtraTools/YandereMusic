//! Офлайн-тесты реальных модулей очереди и имён. Заменены сеть, Android и плеер.
extern crate self as yamusic_core;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "../crates/core/src/data/save/names.rs"]
pub mod names;
#[path = "../shared/download/queue.rs"]
mod queue;
#[path = "../shared/download/journal.rs"]
mod journal;

static OWNER: AtomicUsize = AtomicUsize::new(0);
static NETWORK: Mutex<queue::Network> = Mutex::new(queue::Network::Online);
static BOUND: AtomicUsize = AtomicUsize::new(0);

type Task = Box<dyn FnOnce() + Send>;
fn disk(task: Task) {
    use std::sync::{OnceLock, mpsc};
    static TX: OnceLock<mpsc::Sender<Task>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Task>();
        std::thread::spawn(move || {
            while let Ok(f) = rx.recv() { f(); }
        });
        tx
    }).send(task).unwrap();
}
fn post_disk(task: journal::Disk) { disk(Box::new(move || task.run())); }
fn flush() {
    let (tx, rx) = std::sync::mpsc::channel();
    disk(Box::new(move || tx.send(()).unwrap()));
    rx.recv_timeout(Duration::from_secs(30)).unwrap();
}
#[path = "../shared/download/catalog.rs"]
mod catalog;

use api::{Api, Track};
use names::Naming;

static NOTICES: Mutex<Vec<(u64, u64, queue::Progress)>> = Mutex::new(Vec::new());
static ORDER: AtomicUsize = AtomicUsize::new(0);
static REQUESTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static STORE: AtomicUsize = AtomicUsize::new(0);
static SCAN_PAUSED: AtomicBool = AtomicBool::new(false);
static SCAN_STARTED: AtomicBool = AtomicBool::new(false);
static HOLD: AtomicBool = AtomicBool::new(false);
static RELEASE: AtomicBool = AtomicBool::new(false);

mod diagnostics {
    pub fn event(_: &'static str, _: &'static str) {}
    pub fn detail(_: &'static str, _: &'static str, _: &[(&'static str, u64)]) {}
    pub fn error(_: &'static str, _: &'static str, _: &[(&'static str, u64)]) {}
    pub fn warn(_: &'static str, _: &'static str, _: &[(&'static str, u64)]) {}
    pub fn reason(_: &str) -> &'static str { "Ошибка" }
}
fn toast(_: impl Into<String>) {}
fn progress_changed(_: bool) {}
#[path = "../android/src/download/storage.rs"]
mod storage;
use pages::tracks_word;
mod pages {
    pub fn tracks_word(n: u64) -> String { n.to_string() }
}
pub mod api {
    pub const STOPPED: &str = "Остановлено";
    pub struct Api;
    impl Api {
        pub fn download_scope(&self) -> Option<String> {
            let id = super::OWNER.load(std::sync::atomic::Ordering::Acquire);
            (id != 0).then(|| format!("test-owner-{id}"))
        }
        pub fn on_wifi(&self, _: std::net::IpAddr) -> Result<Self,String> {
            super::BOUND.fetch_add(1, std::sync::atomic::Ordering::Release);
            Ok(Api)
        }
    }
    #[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize)]
    pub struct Track {
        pub kind: String,
        pub duration_ms: u64,
        pub explicit: bool,
        pub cover: Option<String>,
        pub id: String,
        pub artists: String,
        pub title: String,
        pub version: String,
        pub position: Option<usize>,
    }
}
pub mod player {
    use crate::Track;
    pub type LikeCompleted = Box<dyn FnOnce(&Track, bool, &Result<(), String>) + Send>;
    #[derive(PartialEq)]
    pub enum Status { Ready }
    #[derive(Clone)]
    pub struct Player(pub bool);
    pub struct State { pub status: Status, pub has_plus: bool }
    impl Player {
        pub fn state(&self) -> State { State { status: Status::Ready, has_plus: self.0 } }
        pub fn is_liked(&self, id: &str) -> bool { id != "removed" }
    }
}
pub mod config {
    pub fn log(_: impl AsRef<str>) {}
}
mod sys {
    use super::*;
    pub fn download_notice(id: u64, revision: u64, progress: &queue::Progress) {
        NOTICES.lock().unwrap().push((id, revision, progress.clone()));
    }
    pub fn monitor_download(id: u64, enable: bool) -> bool {
        if enable { queue::network(id, *NETWORK.lock().unwrap()); }
        true
    }
    pub fn music_dir() -> Option<PathBuf> { Some("Music".into()) }
    pub fn open_audio(_: &Path) -> Option<std::fs::File> { None }
    pub fn storage_permission() -> bool { true }
    pub fn saved_audio(_: &str) -> Result<String, ()> {
        if SCAN_PAUSED.swap(false, Ordering::AcqRel) {
            SCAN_STARTED.store(true, Ordering::Release);
            wait_for(|| RELEASE.load(Ordering::Acquire));
        }
        if STORE.load(Ordering::Acquire) == 5 { return Err(()); }
        Ok(if STORE.load(Ordering::Acquire) == 4 { "Артист - Только в медиатеке.flac\nz3/Артист - Одно имя.mp3\nАртист — Старый путь.aac\n".into() } else { String::new() })
    }
    pub fn config_base() -> PathBuf { "files".into() }
    pub fn cache_base() -> PathBuf { "cache".into() }
    pub fn scan_file(path: &Path) { assert!(path.exists()); }

    pub fn publish_audio(folder: &str, name: &str, write: impl FnOnce(std::fs::File) -> Result<(), String>) -> Result<bool, String> {
        let mode = STORE.load(Ordering::Acquire);
        if mode == 0 { return Ok(false); }
        let dir = music_dir().unwrap().join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        let pending = dir.join(".pending");
        let out = std::fs::File::create_new(&pending).unwrap();
        if mode == 2 { queue::cancel(); }
        let result = write(out);
        if mode == 3 || result.is_err() {
            std::fs::remove_file(pending).unwrap();
            result?;
            return Err("os error 28".into());
        }
        let target = dir.join(name);
        assert!(!target.exists());
        std::fs::rename(pending, target).unwrap();
        Ok(true)
    }
}
pub mod data {
    pub mod save {
        pub use crate::names::*;
        use crate::*;
        #[allow(clippy::too_many_arguments)]
        pub fn save_track_at_quality(_: &Api, dir: &Path, t: &Track, n: Naming,
            flac: bool, mp3: u8, _: &str, stop: &AtomicBool) -> Result<PathBuf, String> {
            assert_eq!((flac, mp3), [(true,0),(false,0),(false,1),(false,2)][ORDER.load(Ordering::Acquire)]);
            REQUESTS.lock().unwrap().push(t.id.clone());
            if t.id == "cancel" {
                queue::cancel();
                assert!(stop.load(Ordering::Acquire));
                return Err("Остановлено".into());
            }
            if t.id == "hold" {
                HOLD.store(true, Ordering::Release);
                wait_for(|| RELEASE.load(Ordering::Acquire));
            }
            if t.id.starts_with("err") { return Err("сеть".into()); }
            std::fs::create_dir_all(dir).unwrap();
            let p = dir.join(format!("{}.mp3", track_file_stem(t, n)));
            std::fs::write(&p, t.id.as_bytes()).unwrap();
            Ok(p)
        }
    }
}

fn wait_for(f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(Instant::now() < deadline, "истекло время ожидания очереди");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn track(s: &str) -> Track {
    let title = match s.chars().next() {
        Some('z') => "Одно имя",
        Some('x') => "Ещё одно",
        _ => s,
    };
    Track { id: s.into(), artists: "Артист".into(), title: title.into(), version: String::new(), position: None, ..Default::default() }
}

fn enqueue(ids: &[&str]) {
    let req = queue::Request::new(Arc::new(Api), "Likes".into(), Naming::Plain, ids.iter().map(|s| track(s)).collect(), true);
    queue::enqueue(req, ORDER.load(Ordering::Acquire));
}

fn finish() -> Vec<String> {
    wait_for(|| !queue::busy());
    REQUESTS.lock().unwrap().clone()
}

fn run(ids: &[&str]) -> Vec<String> {
    REQUESTS.lock().unwrap().clear();
    enqueue(ids);
    finish()
}

fn reset() {
    wait_for(|| !queue::busy());
    queue::logout();
    flush();
    OWNER.store(0, Ordering::Release);
    BOUND.store(0, Ordering::Release);
    *NETWORK.lock().unwrap() = queue::Network::Online;
    queue::configure(0, false, false);
    NOTICES.lock().unwrap().clear();
    STORE.store(0, Ordering::Release);
    ORDER.store(0, Ordering::Release);
    HOLD.store(false, Ordering::Release);
    RELEASE.store(false, Ordering::Release);
    REQUESTS.lock().unwrap().clear();
}

#[test]
fn playback_uses_id_then_legacy_and_checks_deleted_files() {
    reset();
    assert_eq!(run(&["z41", "z42"]), ["z41", "z42"]);
    let legacy = Path::new("Music/Яндекс Музыка");
    std::fs::create_dir_all(legacy).unwrap();
    let file = legacy.join("Артист — Ночь.mp3");
    std::fs::write(&file, b"song").unwrap();
    std::fs::write(legacy.join("Артист - Пусто.mp3"), []).unwrap();
    assert!(catalog::refresh().0 >= 3);
    assert!(catalog::open(&track("z41")).next().is_some());
    assert!(catalog::open(&track("Ночь")).next().is_some());
    assert!(catalog::open(&track("Пусто")).next().is_none());
    assert!(run(&["Ночь"]).is_empty());
    let live = Track { id: "live42".into(), version: "Live".into(), ..track("Ночь") };
    assert!(catalog::open(&live).next().is_none());
    assert!(catalog::contains(&catalog::local_key(&track("Ночь"))));
    assert!(!catalog::contains(&catalog::local_key(&live)));
    let request = queue::Request::new(Arc::new(Api), "Likes".into(), Naming::Plain, vec![live.clone()], true);
    queue::enqueue(request, 0);
    assert_eq!(finish(), ["live42"]);
    catalog::refresh();
    assert!(catalog::open(&live).next().is_some());
    std::fs::remove_file(file).unwrap();
    assert!(catalog::open(&track("Ночь")).next().is_none());
    catalog::refresh();
    assert!(catalog::contains(&catalog::local_key(&live)));
    assert!(!catalog::contains(&catalog::local_key(&track("Ночь"))));
}

#[test]
fn empty_duplicate_cancel_resume_and_consecutive_errors() {
    reset();
    assert!(run(&[]).is_empty());
    assert_eq!(run(&["1","1","2","3"]),["1","2","3"]);
    assert!(run(&["1","2","3"]).is_empty());
    assert_eq!(run(&["1","cancel","4"]),["cancel"]);
    assert!(queue::progress().text.contains("Остановлено"));
    assert_eq!(run(&["1","4"]),["4"]);
    assert_eq!(run(&["err1","5"]),["err1","5"]);
    assert_eq!(run(&["err1","err2","err3","err4","err5","6"]).len(),5);
    let p = queue::progress();
    assert_eq!((p.done, p.total, p.errors, p.active), (5, 6, 5, false));
    assert_eq!(run(&["err1","err2","err3","err4","1","err5","6"]).len(),6);
    assert_eq!(queue::progress().fraction, 1.0);
    assert!(!queue::progress().active);
}

#[test]
fn collection_501_and_repeat() {
    reset();
    let items = (0..501).map(|i| format!("Дорожка{i}")).collect::<Vec<_>>();
    let refs = items.iter().map(String::as_str).collect::<Vec<_>>();
    assert_eq!(run(&refs).len(),501);
    assert!(run(&refs).is_empty());
    assert_eq!(queue::progress().fraction, 1.0);
}

#[test]
fn collisions_across_sessions_and_missing_file() {
    reset();
    assert_eq!(run(&["z1","z2"]),["z1","z2"]);
    assert!(run(&["z1","z2"]).is_empty());
    assert!(run(&["z2"]).is_empty());
    assert_eq!(run(&["x1"]),["x1"]);
    assert_eq!(run(&["x2"]),["x2"]);
    assert!(run(&["x1","x2"]).is_empty());
    let path = Path::new("Music/YandexMusic/Likes/Lossless/Артист - Ещё одно.mp3");
    assert_eq!(std::fs::read(path).unwrap(), b"x1");
    assert_eq!(std::fs::read(path.parent().unwrap().join("x2/Артист - Ещё одно.mp3")).unwrap(), b"x2");
    std::fs::remove_file(path).unwrap();
    assert_eq!(run(&["x1"]),["x1"]);
    assert!(queue::safe_id("плейлист/../../x").is_ascii());
}

#[test]
fn auto_like_confirmed_repeated_removed_or_stale() {
    reset();
    let t = track("auto");
    assert!(queue::on_like().is_none());
    queue::configure(0, true, false);
    queue::on_like().unwrap()(&t, true, &Err("server".into()));
    queue::on_like().unwrap()(&t, true, &Ok(()));
    queue::on_like().unwrap()(&t, false, &Ok(()));
    queue::login(Arc::new(Api), player::Player(true));
    assert!(finish().is_empty());
    queue::on_like().unwrap()(&track("removed"), true, &Ok(()));
    assert!(finish().is_empty());
    queue::on_like().unwrap()(&t, true, &Ok(()));
    assert_eq!(finish(), ["auto"]);
    queue::on_like().unwrap()(&t, true, &Ok(()));
    assert_eq!(finish(), ["auto"]);
    queue::on_like().unwrap()(&t, false, &Ok(()));
    assert!(Path::new("Music/YandexMusic/Likes/Lossless/Артист - auto.mp3").exists());
    let old = queue::on_like().unwrap();
    queue::logout();
    queue::configure(0, true, false);
    queue::login(Arc::new(Api), player::Player(true));
    old(&track("stale"), true, &Ok(()));
    let disabled = queue::on_like().unwrap();
    let reenabled = queue::on_like().unwrap();
    queue::configure(0, false, false);
    disabled(&track("disabled"), true, &Ok(()));
    assert_eq!(finish(), ["auto"]);
    queue::configure(0, true, false);
    reenabled(&track("old-setting"), true, &Ok(()));
    assert_eq!(finish(), ["auto"]);
    queue::login(Arc::new(Api), player::Player(false));
    queue::on_like().unwrap()(&track("no-plus"), true, &Ok(()));
    assert_eq!(finish(), ["auto"]);
}

#[test]
fn account_switch_while_downloading() {
    reset();
    enqueue(&["hold","after"]);
    wait_for(|| HOLD.load(Ordering::Acquire));
    enqueue(&["parallel"]);
    queue::logout();
    queue::login(Arc::new(Api), player::Player(true));
    RELEASE.store(true, Ordering::Release);
    assert_eq!(finish(), ["hold"]);
    assert!(queue::progress().text.is_empty());
    assert!(!Path::new("Music/YandexMusic/Likes/Lossless/Артист - hold.mp3").exists());
    assert!(!Path::new("cache/downloads/staging/Артист - hold.mp3").exists());
}

#[test]
fn quality_and_english_folders() {
    reset();
    for (i, key) in ["Lossless","MP3-320","MP3-192","Economy"].iter().enumerate() {
        ORDER.store(i,Ordering::Release);
        assert_eq!(run(&["quality"]),["quality"]);
        assert!(run(&["quality"]).is_empty());
        assert!(Path::new("Music/YandexMusic/Likes").join(key).join("Артист - quality.mp3").exists());
    }
}

#[test]
fn scoped_storage_skips_tracks_without_direct_file_access() {
    reset();
    STORE.store(4, Ordering::Release);
    assert!(run(&["Только в медиатеке", "Старый путь", "z3"]).is_empty());
}

#[test]
fn storage_cancel_disk_full_and_no_overwrite() {
    reset();
    let root = sys::music_dir().unwrap();
    let dir = root.join("YandexMusic/Likes/Lossless");
    let file = Path::new("copy.mp3");
    std::fs::write(file,b"file data").unwrap();
    let stop = AtomicBool::new(false);
    queue::move_to(file,&root,&dir,&stop).unwrap();
    std::fs::write(file,b"overwrite?").unwrap();
    assert!(queue::move_to(file,&root,&dir,&stop).is_err());
    assert_eq!(std::fs::read(dir.join(file)).unwrap(), b"file data");
    STORE.store(2, Ordering::Release);
    assert_eq!(run(&["cancel-copy","not-saved"]), ["cancel-copy"]);
    assert!(!dir.join(".pending").exists());
    assert!(!dir.join("Артист - cancel-copy.mp3").exists());
    STORE.store(3, Ordering::Release);
    assert_eq!(run(&["full","not-saved"]), ["full"]);
    assert!(!dir.join(".pending").exists());
    assert!(queue::progress().text.contains("Не хватает места"));
    assert_eq!(queue::progress().errors, 1);
    STORE.store(1, Ordering::Release);
    assert_eq!(run(&["normal"]), ["normal"]);
    assert_eq!(std::fs::read(dir.join("Артист - normal.mp3")).unwrap(), b"normal");
}

#[test]
fn deleted_indexed_file_falls_back_without_rescan() {
    reset();
    assert_eq!(run(&["Заря"]), ["Заря"]);
    let legacy = Path::new("Music/Яндекс Музыка/Lossless");
    std::fs::create_dir_all(legacy).unwrap();
    std::fs::write(legacy.join("Артист — Заря.flac"), b"legacy").unwrap();
    catalog::refresh();
    let formats = || catalog::open(&track("Заря")).map(|(_, f)| f).collect::<Vec<_>>();
    assert_eq!(formats(), ["Локально · MP3", "Локально · FLAC"]);
    std::fs::remove_file("Music/YandexMusic/Likes/Lossless/Артист - Заря.mp3").unwrap();
    assert_eq!(formats(), ["Локально · FLAC"]);
    let remix = Track { version: "Remix".into(), ..track("Заря") };
    assert!(catalog::open(&remix).next().is_none());
}

#[test]
fn playback_uses_snapshot_during_rescan() {
    reset();
    let dir = Path::new("Music/Яндекс Музыка");
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("Артист — Весна.mp3"), b"song").unwrap();
    catalog::refresh();
    SCAN_PAUSED.store(true, Ordering::Release);
    let worker = std::thread::spawn(catalog::refresh);
    wait_for(|| SCAN_STARTED.load(Ordering::Acquire));
    assert!(catalog::open(&track("Весна")).next().is_some());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || { let _ = tx.send(catalog::device_list().tracks.len()); });
    let count = rx.recv_timeout(std::time::Duration::from_secs(2));
    if count.is_err() { RELEASE.store(true, Ordering::Release); }
    assert!(count.unwrap() > 0);
    std::fs::write(dir.join("Артист — Лето.mp3"), b"song").unwrap();
    catalog::saved(&track("Лето"), "Яндекс Музыка/Артист — Лето.mp3".into());
    // Воспроизведение нового трека не ждёт завершения сканирования.
    assert!(catalog::open(&track("Лето")).next().is_some());
    assert!(catalog::contains(&catalog::local_key(&track("Весна"))));
    assert!(catalog::contains(&catalog::local_key(&track("Лето"))));
    RELEASE.store(true, Ordering::Release);
    worker.join().unwrap();
    // Переход к уже известному треку не расходует отложенное обновление другого.
    assert!(catalog::open(&track("Весна")).next().is_some());
    // Отменённый снимок не должен затереть точный путь к новой записи.
    assert!(catalog::open(&track("Лето")).next().is_some());
}

#[test]
fn provider_timeout_keeps_the_last_index_until_success() {
    reset();
    STORE.store(4, Ordering::Release);
    let known = catalog::local_key(&track("Только в медиатеке"));
    let (before, complete) = catalog::refresh();
    assert!(complete && before > 0 && catalog::contains(&known));
    STORE.store(5, Ordering::Release);
    let warm = catalog::device_list();
    assert!(!warm.incomplete);
    assert_eq!(catalog::refresh(), (before, false));
    let offline = catalog::device_list();
    assert!(offline.incomplete);
    assert!(Arc::ptr_eq(&warm.tracks, &offline.tracks));
    assert!(catalog::contains(&known));
    STORE.store(0, Ordering::Release);
    assert!(catalog::refresh().1);
    assert!(!catalog::contains(&known));
    assert!(!catalog::device_list().incomplete);
}


#[test]
fn pause_retries_only_the_incomplete_file_and_rejects_stale_actions() {
    reset();
    enqueue(&["до", "hold", "после"]);
    wait_for(|| HOLD.load(Ordering::Acquire));
    let job = NOTICES.lock().unwrap().last().unwrap().0;
    queue::command(Some(job.wrapping_sub(1)), queue::Command::Cancel);
    queue::command(Some(job), queue::Command::Unavailable);
    queue::pause(true);
    queue::pause(true);
    RELEASE.store(true, Ordering::Release);
    let p = queue::progress();
    assert!(p.active && p.paused);
    assert_eq!((p.done, p.total, p.errors), (1, 3, 0));
    assert_eq!(REQUESTS.lock().unwrap().as_slice(), ["до", "hold"]);
    queue::command(Some(job), queue::Command::Resume);
    assert_eq!(finish(), ["до", "hold", "hold", "после"]);
    let p = queue::progress();
    assert!(!p.active && !p.paused);
    assert_eq!((p.done, p.total, p.errors), (3, 3, 0));
    assert!(run(&["до", "hold", "после"]).is_empty());
    let _ = std::fs::remove_file("Music/YandexMusic/Likes/Lossless/Артист - hold.mp3");
}

#[test]
fn cancel_or_android_timeout_unblocks_paused_worker() {
    for timeout in [false, true] {
        reset();
        enqueue(&["hold", "запрещено"]);
        wait_for(|| HOLD.load(Ordering::Acquire));
        let job = NOTICES.lock().unwrap().last().unwrap().0;
        queue::command(Some(job), queue::Command::Pause);
        RELEASE.store(true, Ordering::Release);
        if timeout {
            queue::command(Some(job), queue::Command::Timeout);
        } else {
            queue::cancel();
        }
        queue::pause(false);
        assert_eq!(finish(), ["hold"]);
        assert!(!queue::progress().active);
        assert_eq!(queue::progress().text.contains("Лимит Android"), timeout);
        assert!(!Path::new("Music/YandexMusic/Likes/Lossless/Артист - hold.mp3").exists());
    }
}

#[test]
fn logout_during_pause_cannot_resume_an_old_account() {
    reset();
    enqueue(&["hold", "чужой"]);
    wait_for(|| HOLD.load(Ordering::Acquire));
    let job = NOTICES.lock().unwrap().last().unwrap().0;
    queue::pause(true);
    queue::logout();
    queue::login(Arc::new(Api), player::Player(true));
    RELEASE.store(true, Ordering::Release);
    queue::command(Some(job), queue::Command::Resume);
    assert_eq!(finish(), ["hold"]);
    assert!(queue::progress().text.is_empty());
    assert_eq!(run(&["новый"]), ["новый"]);
}

#[test]
fn saved_files_count_before_the_first_network_request_finishes() {
    reset();
    let saved = ["пропуск1", "пропуск2", "пропуск3"];
    assert_eq!(run(&saved), saved);
    assert!(!queue::progress().text.contains("ошибок"));
    reset();
    enqueue(&["пропуск1", "пропуск2", "пропуск3", "hold"]);
    wait_for(|| HOLD.load(Ordering::Acquire));
    queue::pause(true);
    let status = queue::progress();
    let notice = NOTICES.lock().unwrap().last().unwrap().2.clone();
    queue::cancel();
    RELEASE.store(true, Ordering::Release);
    assert_eq!(finish(), ["hold"]);
    for p in [status, notice] {
        assert!(p.active && p.paused);
        assert_eq!((p.done, p.total, p.errors), (3, 4, 0));
    }
}

#[test]
fn rapid_resume_keeps_interrupt_until_the_worker_restarts_the_same_track() {
    reset();
    enqueue(&["hold", "rapid-end"]);
    wait_for(|| HOLD.load(Ordering::Acquire));
    let job = NOTICES.lock().unwrap().last().unwrap().0;
    for _ in 0..3 {
        queue::command(Some(job), queue::Command::Pause);
        queue::command(Some(job), queue::Command::Resume);
    }
    RELEASE.store(true, Ordering::Release);
    assert_eq!(finish(), ["hold", "hold", "rapid-end"]);
    let p = queue::progress();
    assert_eq!((p.done, p.total, p.errors, p.active, p.paused), (2, 2, 0, false, false));
    wait_for(|| NOTICES.lock().unwrap().iter().any(|(id, _, p)| *id == job && !p.active));
    let notices = NOTICES.lock().unwrap();
    let mut group: Vec<_> = notices.iter().filter(|(id, _, _)| *id == job).collect();
    group.sort_by_key(|(_, revision, _)| revision);
    assert_eq!(group.iter().filter(|(_, _, p)| p.paused).count(), 3);
    assert!(group.windows(2).all(|pair| pair[0].1 < pair[1].1 && pair[0].2.done <= pair[1].2.done));
    let last = &group.last().unwrap().2;
    assert_eq!((last.done, last.total, last.errors, last.active), (2, 2, 0, false));
    std::fs::remove_file("Music/YandexMusic/Likes/Lossless/Артист - hold.mp3").unwrap();
}

#[test]
fn legacy_non_ascii_id_requires_the_matching_filename() {
    reset();
    let id = "тепло";
    let other = "север";
    assert_ne!(queue::safe_id(id), queue::safe_id(other));
    assert_eq!(queue::previous_id(id), queue::previous_id(other));
    let folder = Path::new("Music/YandexMusic/Likes/Lossless").join(queue::previous_id(id));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("Артист - тепло.mp3"), b"legacy").unwrap();
    catalog::refresh();
    let saved = |t: &Track| {
        let present = catalog::contains(&catalog::local_key(t));
        assert_eq!(catalog::open(t).next().is_some(), present);
        present
    };
    assert!(saved(&track(id)));
    assert!(!saved(&track(other)));
    assert!(!saved(&Track { version: "live".into(), ..track(id) }));
    assert_eq!(run(&[id, other]), [other]);
    assert!(run(&[id, other]).is_empty());
    assert!(saved(&track(other)));
}

fn signed_in(id: usize) {
    OWNER.store(id, Ordering::Release);
    queue::login(Arc::new(Api), player::Player(true));
    wait_for(|| !queue::busy());
    flush();
}

fn manifest() -> PathBuf { sys::config_base().join("download-queue-v1.jsonl") }

fn saved_state() -> Vec<u8> {
    flush();
    std::fs::read(manifest()).unwrap()
}

fn restore(snapshot: &[u8], id: usize) {
    reset();
    std::fs::create_dir_all(sys::config_base()).unwrap();
    std::fs::write(manifest(), snapshot).unwrap();
    signed_in(id);
}

fn job_id() -> u64 { NOTICES.lock().unwrap().last().unwrap().0 }
fn wifi() -> queue::Network { queue::Network::Wifi("192.0.2.1".parse().unwrap()) }

#[test]
fn wifi_policy_gates_and_wakes_without_relying_on_a_timer() {
    reset();
    queue::configure(0, false, true);
    enqueue(&["wifi-first","wifi-second"]);
    wait_for(|| queue::progress().waiting == queue::Wait::Wifi);
    let id = job_id();
    queue::network(id.wrapping_add(1), wifi());
    assert_eq!(queue::progress().waiting,queue::Wait::Wifi);
    assert!(REQUESTS.lock().unwrap().is_empty());
    queue::pause(true);
    queue::network(id, wifi());
    assert!(queue::progress().paused);
    assert!(REQUESTS.lock().unwrap().is_empty());
    queue::pause(false);
    assert_eq!(finish(), ["wifi-first","wifi-second"]);
    assert_eq!(BOUND.load(Ordering::Acquire), 1);
    enqueue(&["wifi-disabled"]);
    wait_for(|| queue::progress().waiting == queue::Wait::Wifi);
    queue::configure(0, false, false);
    assert_eq!(finish().last().unwrap(), "wifi-disabled");
}

#[test]
fn connection_loss_and_fast_return_restart_the_same_track_without_errors() {
    reset();
    enqueue(&["before-outage","hold","after-outage"]);
    wait_for(|| HOLD.load(Ordering::Acquire));
    let job = job_id();
    queue::network(job, queue::Network::Offline);
    assert_eq!(queue::progress().waiting, queue::Wait::Network);
    queue::network(job, queue::Network::Online);
    RELEASE.store(true, Ordering::Release);
    assert_eq!(finish(), ["before-outage","hold","hold","after-outage"]);
    assert_eq!(queue::progress().errors,0);
    std::fs::remove_file("Music/YandexMusic/Likes/Lossless/Артист - hold.mp3").unwrap();
}

#[test]
fn wifi_change_interrupts_mobile_transfer_and_cancel_while_offline_clears_state() {
    reset();
    signed_in(1);
    enqueue(&["hold","wifi-blocked"]);
    wait_for(|| HOLD.load(Ordering::Acquire));
    queue::configure(0, false, true);
    RELEASE.store(true, Ordering::Release);
    wait_for(|| queue::progress().waiting == queue::Wait::Wifi);
    queue::cancel();
    assert_eq!(finish(), ["hold"]);
    flush();
    assert!(!manifest().exists());
    assert!(!Path::new("Music/YandexMusic/Likes/Lossless/Артист - hold.mp3").exists());
    assert_eq!(queue::saved_batches(), Default::default());
}

#[test]
fn journal_restores_incomplete_and_failed_separately_and_preserves_quality() {
    reset();
    signed_in(42);
    ORDER.store(2,Ordering::Release);
    let req = queue::Request::new(Arc::new(Api), "Albums/991".into(), Naming::Numbered,
        ["complete-before","err-failed","hold","not-started"].into_iter().map(track).collect(),false);
    assert_eq!(req.relative(2),Path::new("YandexMusic/Albums/991/MP3-192"));
    queue::enqueue(req,2);
    wait_for(|| HOLD.load(Ordering::Acquire));
    assert_eq!(queue::current(), Some(("Albums/991".into(), "hold".into())));
    let mut snapshot = saved_state();
    let raw = std::str::from_utf8(&snapshot).unwrap();
    assert!(raw.contains("\n+1\n!2\n"));
    assert!(!raw.contains("token") && !raw.contains("http:"));
    queue::cancel();
    RELEASE.store(true, Ordering::Release);
    finish();
    // Последняя запись оборвалась при завершении процесса.
    snapshot.extend_from_slice(b"+3");
    restore(&snapshot,42);
    assert!(REQUESTS.lock().unwrap().is_empty());
    assert_eq!(queue::saved_batches(),("Альбом · 2 · MP3-192".into(),"Альбом · 1 · MP3-192".into()));
    ORDER.store(2,Ordering::Release);
    queue::continue_saved(true, false);
    assert_eq!(finish(), ["err-failed"]);
    RELEASE.store(true,Ordering::Release);
    queue::continue_saved(false, false);
    assert_eq!(finish(), ["err-failed","hold","not-started"]);
    assert!(queue::saved_batches().0.is_empty());
    assert!(!queue::saved_batches().1.is_empty());
    assert!(Path::new("Music/YandexMusic/Albums/991/MP3-192/Артист - hold.mp3").exists());
    queue::forget_saved();
    flush();
    assert!(!manifest().exists());
    assert!(Path::new("Music/YandexMusic/Albums/991/MP3-192/Артист - hold.mp3").exists());
}

#[test]
fn different_login_cannot_restore_an_old_job_or_cancel_by_a_stale_notice() {
    reset();
    signed_in(71);
    *NETWORK.lock().unwrap() = queue::Network::Offline;
    enqueue(&["only-account-71"]);
    wait_for(|| queue::progress().waiting == queue::Wait::Network);
    let snapshot = saved_state();
    let id = job_id();
    queue::logout();
    finish();
    restore(&snapshot,72);
    assert_eq!(queue::saved_batches(), Default::default());
    assert!(!manifest().exists());
    queue::continue_saved(false, false);
    assert!(REQUESTS.lock().unwrap().is_empty());
    *NETWORK.lock().unwrap() = queue::Network::Offline;
    enqueue(&["only-account-72"]);
    wait_for(|| queue::progress().waiting == queue::Wait::Network);
    queue::command(Some(id),queue::Command::Cancel);
    assert!(queue::busy());
    queue::network(job_id(),queue::Network::Online);
    assert_eq!(finish(), ["only-account-72"]);
}

#[test]
fn five_errors_keep_the_unattempted_tail_out_of_retry() {
    reset();
    signed_in(32);
    let failures = ["err-a","err-b","err-c","err-d","err-e"];
    let mut all = failures.to_vec();
    all.push("saved-tail");
    assert_eq!(run(&all),failures);
    let snapshot = saved_state();
    restore(&snapshot,32);
    queue::continue_saved(true, false);
    assert_eq!(finish(),failures);
    assert!(!queue::saved_batches().0.is_empty());
    queue::continue_saved(false, false);
    assert_eq!(finish(),all);
    queue::logout();
    flush();
    assert!(!manifest().exists());
}

#[test]
fn invalid_folder_quality_or_cursor_is_not_executed() {
    reset();
    signed_in(18);
    assert_eq!(run(&["err-path"]),["err-path"]);
    let snapshot=saved_state();
    for (from,to) in [("Likes","../../escape"),("\"quality\":0","\"quality\":99"),("\"failed\":","\"missing\":")] {
        let modified=std::str::from_utf8(&snapshot).unwrap().replace(from,to);
        assert_ne!(modified.as_bytes(),snapshot.as_slice());
        restore(modified.as_bytes(),18);
        assert_eq!(queue::saved_batches(),Default::default());
        assert!(REQUESTS.lock().unwrap().is_empty());
    }
    let mut invalid=snapshot;
    invalid.extend_from_slice(b"+123\n");
    restore(&invalid,18);
    assert_eq!(queue::saved_batches(),Default::default());
}

#[test]
fn persisted_large_collection_resumes_after_partial_progress() {
    reset();
    signed_in(33);
    let mut items:Vec<_>=(0..525).map(|i|format!("smart-{i}")).collect();
    items[503]="hold".into();
    let ids:Vec<_>=items.iter().map(String::as_str).collect();
    enqueue(&ids);
    wait_for(|| HOLD.load(Ordering::Acquire));
    let snapshot=saved_state();
    // Вместо 503 копий коллекции на диске только одна и короткие отметки.
    assert!(snapshot.len() < 150_000);
    assert_eq!(snapshot.iter().filter(|&&b|b==b'\n').count(),504);
    queue::cancel();
    RELEASE.store(true,Ordering::Release);
    finish();
    restore(&snapshot,33);
    RELEASE.store(true,Ordering::Release);
    queue::continue_saved(false, false);
    assert_eq!(finish(),ids[503..]);
    flush();
    assert!(!manifest().exists());
    std::fs::remove_file("Music/YandexMusic/Likes/Lossless/Артист - hold.mp3").unwrap();
}

#[test]
fn replacing_failed_requests_keeps_other_tracks_quality_and_folders() {
    reset();
    signed_in(84);
    assert_eq!(run(&["err-one","err-two"]), ["err-one","err-two"]);
    assert_eq!(run(&["err-one"]), ["err-one"]);
    assert_eq!(run(&["err-one"]), ["err-one"]);
    ORDER.store(1,Ordering::Release);
    assert_eq!(run(&["err-one"]), ["err-one"]);
    let snapshot = saved_state();
    let data: serde_json::Value = serde_json::from_slice(&snapshot).unwrap();
    let batches = data["failed"].as_array().unwrap();
    assert_eq!(batches.len(), 3);
    assert_eq!(batches[0]["tracks"][0]["id"], "err-two");
    assert_eq!(batches[1]["quality"], 0);
    assert_eq!(batches[2]["quality"], 1);
    assert!(queue::saved_likes().1);
    queue::forget_saved();
    assert_eq!(queue::saved_likes(), Default::default());
}

#[test]
fn likes_shortcut_ignores_pending_album_and_old_account() {
    reset();
    signed_in(85);
    *NETWORK.lock().unwrap() = queue::Network::Offline;
    enqueue(&["pending-like"]);
    wait_for(|| queue::progress().waiting == queue::Wait::Network);
    queue::command(Some(job_id()),queue::Command::Timeout);
    finish();
    let req = queue::Request::new(Arc::new(Api), "Albums/991".into(), Naming::Numbered, vec![track("pending-album")],false);
    queue::enqueue(req,0);
    wait_for(|| queue::progress().waiting == queue::Wait::Network);
    queue::command(Some(job_id()),queue::Command::Timeout);
    finish();
    let snapshot = saved_state();
    restore(&snapshot,85);
    assert!(queue::saved_batches().0.starts_with("Альбом"));
    assert_eq!(queue::saved_likes(), ("Продолжить · 1 · Lossless".into(),false));
    queue::continue_saved(false, true);
    assert_eq!(finish(),["pending-like"]);
    assert_eq!(queue::saved_likes(),Default::default());
    assert!(queue::saved_batches().0.starts_with("Альбом"));
    queue::logout();
    enqueue(&["stale"]);
    assert_eq!(finish(),["pending-like"]);
}

#[test]
fn first_request_waits_for_checkpoint_and_does_not_block_control() {
    reset();
    signed_in(86);
    let (release, locked) = std::sync::mpsc::channel();
    disk(Box::new(move || locked.recv_timeout(Duration::from_secs(10)).unwrap()));
    enqueue(&["checkpoint"]);
    queue::pause(true);
    assert!(queue::progress().paused);
    assert!(REQUESTS.lock().unwrap().is_empty());
    assert!(!manifest().exists());
    release.send(()).unwrap();
    assert!(std::str::from_utf8(&saved_state()).unwrap().contains("checkpoint"));
    queue::pause(false);
    assert_eq!(finish(),["checkpoint"]);
    assert!(catalog::generation() > 0);
}

#[test]
fn failed_snapshot_does_not_replace_or_append_to_previous_queue() {
    reset();
    signed_in(87);
    assert_eq!(run(&["err-preserved"]),["err-preserved"]);
    let snapshot = saved_state();
    // Новый временный файл создать нельзя. Проверяем и ошибку записи,
    // и тот факт, что шаги новой партии не попадут в старую.
    let tmp = manifest().with_extension("tmp");
    std::fs::create_dir(&tmp).unwrap();
    assert_eq!(run(&["write-denied","err-write"]),["write-denied","err-write"]);
    assert_eq!(saved_state(),snapshot);
    std::fs::remove_dir(&tmp).unwrap();
    queue::forget_saved();
    flush();
    assert!(!manifest().exists());
}

#[test]
fn wifi_policy_with_all_local_tracks_finishes_without_network() {
    reset();
    signed_in(88);
    let ids = ["offline-saved-a","offline-saved-b"];
    assert_eq!(run(&ids),ids);
    *NETWORK.lock().unwrap() = queue::Network::Offline;
    queue::configure(0,false,true);
    assert!(run(&ids).is_empty());
    assert_eq!(queue::progress().done,2);
    assert_eq!(queue::progress().errors,0);
    assert!(!queue::busy());
}

#[test]
fn switching_music_folder_resets_the_visible_index() {
    reset();
    let dir = Path::new("Music/YandexMusic/Likes/MP3-320");
    std::fs::create_dir_all(dir).unwrap();
    let file = dir.join("Артист - Маяк.mp3");
    std::fs::write(&file, b"song").unwrap();
    let key = catalog::local_key(&track("Маяк"));
    catalog::refresh();
    assert!(catalog::contains(&key));
    let mut previous = catalog::open(&track("Маяк"));
    assert!(queue::change_root(|| {}));
    assert!(previous.next().is_none(), "После смены папки старые пути недействительны");
    assert!(!catalog::contains(&key));
    assert!(file.is_file());
    catalog::refresh();
    assert!(catalog::contains(&key));
}

#[test]
fn newly_saved_track_does_not_wait_for_first_media_scan() {
    reset();
    assert!(queue::change_root(|| {}));
    let path = PathBuf::from("YandexMusic/Likes/Lossless/Артист - Свежая запись.flac");
    let target = Path::new("Music").join(&path);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"song").unwrap();
    let t = track("Свежая запись");
    catalog::saved(&t, path);
    RELEASE.store(true, Ordering::Release);
    SCAN_STARTED.store(false, Ordering::Release);
    SCAN_PAUSED.store(true, Ordering::Release);
    let mut files = catalog::open(&t);
    assert_eq!(files.next().unwrap().1, "Локально · FLAC");
    assert!(!SCAN_STARTED.load(Ordering::Acquire));
    // Вторая копия нужна только при отказе декодера первой.
    let other = target.with_extension("MP3");
    std::fs::write(other, b"other").unwrap();
    assert_eq!(files.next().unwrap().1, "Локально · MP3");
    assert!(SCAN_STARTED.swap(false, Ordering::AcqRel));
    assert!(files.next().is_none());
}

#[test]
fn changing_folder_during_download_is_rejected() {
    reset();
    let item = Track { title: "Смена каталога".into(), ..track("hold") };
    queue::enqueue(queue::Request::new(Arc::new(Api), "Likes".into(), Naming::Plain, vec![item], true), 0);
    wait_for(|| HOLD.load(Ordering::Acquire));
    assert!(!queue::change_root(|| panic!("Во время загрузки папка должна остаться прежней")));
    queue::cancel();
    RELEASE.store(true, Ordering::Release);
    assert_eq!(finish(), ["hold"]);
    assert!(queue::change_root(|| {}));
}

#[test]
fn scan_started_in_previous_folder_cannot_publish_count_or_paths() {
    reset();
    assert!(queue::change_root(|| {}));
    STORE.store(4, Ordering::Release);
    SCAN_STARTED.store(false, Ordering::Release);
    SCAN_PAUSED.store(true, Ordering::Release);
    let scan = std::thread::spawn(catalog::refresh);
    wait_for(|| SCAN_STARTED.load(Ordering::Acquire));
    assert!(queue::change_root(|| {}));
    RELEASE.store(true, Ordering::Release);
    assert_eq!(scan.join().unwrap(), (0, false));
    assert!(!catalog::contains(&catalog::local_key(&track("Только в медиатеке"))));
    SCAN_STARTED.store(false, Ordering::Release);
}

#[test]
fn offline_files_keep_names_and_choose_one_best_copy_without_a_login() {
    reset();
    let mut t = track("731290864");
    t.title = "Огонь / вода".into();
    t.version = "Live".into();
    t.duration_ms = 134_567;
    t.explicit = true;
    let folder = "YandexMusic/Likes";
    let mut paths = Vec::new();
    for (quality, ext) in [("Lossless", "flac"), ("MP3-320", "mp3")] {
        let q = Path::new(folder).join(quality);
        let path = Path::new("Music").join(&q).join(&t.id).join(format!("Артист - Огонь вода.{ext}"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, quality).unwrap();
        catalog::record_details(&sys::config_base().join("download-index").join(q).join("files.tsv"), &t);
        paths.push(path);
    }
    assert!(catalog::refresh().1);
    let list: catalog::DeviceList = catalog::device_list();
    assert!(!list.incomplete && list.copies >= 1 && list.bytes >= 15);
    assert!(list.summary("Треки".into()).contains("Копий"));
    assert!(Arc::ptr_eq(&list.tracks, &catalog::device_list().tracks));
    let matches: Vec<_> = list.tracks.iter().filter(|row| row.id == t.id).collect();
    assert_eq!(matches.len(), 1);
    let row = matches[0];
    assert_eq!((&row.title, &row.version, row.duration_ms, row.explicit), (&t.title, &t.version, t.duration_ms, true));
    assert!(catalog::contains(&catalog::local_key(row)));
    assert!(catalog::open_art(row.cover.as_ref().unwrap()).is_some());
    assert_eq!(catalog::open(row).next().unwrap().1, "Локально · FLAC");
    std::fs::remove_file(&paths[0]).unwrap();
    assert_eq!(catalog::open(row).next().unwrap().1, "Локально · MP3");
    std::fs::remove_file(&paths[1]).unwrap();
    assert!(catalog::open(row).next().is_none());
    catalog::refresh();
    assert!(!catalog::device_list().tracks.iter().any(|a| a.id == t.id));
    assert!(REQUESTS.lock().unwrap().is_empty());
}

#[test]
fn offline_legacy_names_do_not_merge_unrelated_tracks_or_expose_paths() {
    reset();
    let root = Path::new("Music/YandexMusic/Albums/qa23");
    for folder in ["A", "B"] {
        let dir = root.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("05 - Орбита - На Луне.mp3"), folder).unwrap();
        std::fs::write(dir.join("RS-partial-Демо.mp3"), "pending").unwrap();
        std::fs::write(dir.join("Пустышка.flac"), []).unwrap();
    }
    catalog::refresh();
    let list = catalog::device_list();
    let rows: Vec<_> = list.tracks.iter().filter(|t| t.title == "На Луне").collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].artists, "Орбита");
    assert_ne!(rows[0].id, rows[1].id);
    assert!(!list.tracks.iter().any(|t| t.title.contains("Пустышка") || t.title.contains("partial-Демо")));
    assert!(rows.iter().all(|t| t.id.starts_with("rs-file:") && !t.id.contains("Луне") && catalog::open(t).next().is_some()));
    assert!(catalog::open_art("../../private").is_none());
    assert!(queue::change_root(|| {}));
    assert!(catalog::open(rows[0]).next().is_none());
}

#[test]
fn offline_after_500_saves_does_not_repeat_downloads_or_disk_queries() {
    reset();
    let ids: Vec<_> = (0..523).map(|i| format!("device-qa23-{i:03}")).collect();
    let refs: Vec<_> = ids.iter().map(String::as_str).collect();
    assert_eq!(run(&refs).len(), 523);
    queue::logout();
    catalog::refresh();
    let first = catalog::device_list();
    let found = |list: &catalog::DeviceList| list.tracks.iter().filter(|t| t.id.starts_with("device-qa23-")).count();
    assert_eq!(found(&first), 523);
    let again = catalog::device_list();
    assert!(Arc::ptr_eq(&again.tracks, &first.tracks));
    assert!(run(&refs).is_empty());
    assert_eq!(found(&catalog::device_list()), 523);
    assert_eq!(catalog::published_entry("4730\tAlbums/01.mp3"), (4730, "Albums/01.mp3"));
    assert_eq!(catalog::published_entry("01.mp3"), (0, "01.mp3"));
}
