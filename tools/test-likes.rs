//! Офлайн-тесты реальных модулей очереди и имён. Заменены сеть, Android и плеер.
extern crate self as yamusic_core;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "../crates/core/src/data/save/names.rs"]
pub mod names;
#[path = "../android/src/download/queue.rs"]
mod queue;
#[path = "../android/src/download/catalog.rs"]
mod catalog;

use api::{Api, Track};
use names::Naming;

static ORDER: AtomicUsize = AtomicUsize::new(0);
static REQUESTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static STORE: AtomicUsize = AtomicUsize::new(0);
static SCAN_PAUSED: AtomicBool = AtomicBool::new(false);
static SCAN_STARTED: AtomicBool = AtomicBool::new(false);
static HOLD: AtomicBool = AtomicBool::new(false);
static RELEASE: AtomicBool = AtomicBool::new(false);

mod diagnostics {
    pub fn event(_: &'static str, _: &'static str) {}
}
fn toast(_: impl Into<String>) {}
fn progress_changed(_: bool) {}
mod pages {
    pub fn tracks_word(n: u64) -> String { n.to_string() }
}
pub mod api {
    pub const STOPPED: &str = "Остановлено";
    pub struct Api;
    #[derive(Clone)]
    pub struct Track {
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
    Track { id: s.into(), artists: "Артист".into(), title: title.into(), version: String::new(), position: None }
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
    queue::configure(0, true);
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
    queue::configure(0, true);
    queue::login(Arc::new(Api), player::Player(true));
    old(&track("stale"), true, &Ok(()));
    let disabled = queue::on_like().unwrap();
    let reenabled = queue::on_like().unwrap();
    queue::configure(0, false);
    disabled(&track("disabled"), true, &Ok(()));
    assert_eq!(finish(), ["auto"]);
    queue::configure(0, true);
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
    assert_eq!(catalog::refresh(), (before, false));
    assert!(catalog::contains(&known));
    STORE.store(0, Ordering::Release);
    assert!(catalog::refresh().1);
    assert!(!catalog::contains(&known));
}
