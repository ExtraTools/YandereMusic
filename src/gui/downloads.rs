//! Общая с Android очередь. Окно только подаёт команды и показывает снимки.
//! Ни фильтр списка, ни перерисовка строки не обращаются к диску.

#[path = "../../shared/download/catalog.rs"]
mod catalog;
#[path = "../../shared/download/journal.rs"]
mod journal;
#[path = "../../shared/download/queue.rs"]
mod queue;
mod storage;
#[cfg(windows)]
mod network;

use self::storage as sys;
use super::{music_dir, with_ctx, App, Ctx};
use queue::{Request, PROFILES};
use slint::{ComponentHandle, SharedString};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, OnceLock};
use std::time::Duration;
use yamusic_core::api::{Api, Track};
use yamusic_core::audio::cache;
use yamusic_core::config::Config;
use yamusic_core::data::{images, net_store::{Data, ListData}, save::{file_name_max, Naming}};
use yamusic_core::fmt::tracks_word;
use yamusic_core::player::{ListKind, LOCAL_AUDIO};

pub(super) use catalog::local_key;
pub(super) use queue::{busy, cancel, on_like};

static LAST_JOB: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static PENDING: RefCell<Option<Request>> = const { RefCell::new(None) };
    static DISPLAYED_JOB: Cell<u64> = const { Cell::new(0) };
    // У каждой партии собственный поток. Путь заберёт итоговое уведомление
    // этого же потока, иначе оно сразу затрёт ссылку на скачанный файл.
    static SAVED: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

fn toast(message: impl Into<String>) {
    let message = message.into();
    let path = SAVED.with(|p| p.take());
    let job = LAST_JOB.load(Ordering::Acquire);
    let _ = slint::invoke_from_event_loop(move || with_ctx(|c| {
        if let Some(path) = path {
            if LAST_JOB.load(Ordering::Acquire) == job && queue::progress().text == message {
                c.toast_saved(&path);
            }
        } else {
            c.toast(message);
        }
    }));
}

type Task = Box<dyn FnOnce() + Send>;
static JOURNAL: OnceLock<mpsc::Sender<Task>> = OnceLock::new();
static LIBRARY: OnceLock<mpsc::Sender<Task>> = OnceLock::new();

// Медленный обход большой коллекции не задерживает сохранение очереди.
fn post(worker: &'static OnceLock<mpsc::Sender<Task>>, task: impl FnOnce() + Send + 'static) {
    let tx = worker.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Task>();
        std::thread::spawn(move || {
            for task in rx { task(); }
        });
        tx
    });
    if tx.send(Box::new(task)).is_err() { toast("Не удалось записать данные на диск"); }
}

fn post_disk(task: journal::Disk) { post(&JOURNAL, move || task.run()); }

pub(super) fn flush() {
    if JOURNAL.get().is_none() { return; }
    queue::pause(true);
    let (tx, rx) = mpsc::channel();
    post(&JOURNAL, move || { let _ = tx.send(()); });
    let _ = rx.recv_timeout(Duration::from_secs(2));
}

fn refresh() {
    static SCANNING: AtomicBool = AtomicBool::new(false);
    if SCANNING.swap(true, Ordering::AcqRel) { return; }
    post(&LIBRARY, || {
        SCANNING.store(false, Ordering::Release);
        let root = catalog::root_revision();
        let (n, complete) = catalog::refresh();
        let _ = slint::invoke_from_event_loop(move || with_ctx(|c| {
            if catalog::root_revision() != root { return; }
            let ui = c.ui();
            let app = ui.global::<App>();
            let label = if complete { "На диске" } else { "Часть папок недоступна" };
            app.set_local_status(format!("{label} · {}", tracks_word(n as u64)).into());
            app.set_device_scanning(false);
            if c.st.borrow().list.key.as_deref() == Some("device") && app.get_page() == super::Page::List {
                c.request_device_list(true);
            }
            app.set_local_revision(app.get_local_revision().wrapping_add(1));
        }));
    });
}

fn progress_changed(finished: bool) {
    static POSTED: AtomicBool = AtomicBool::new(false);
    if finished { refresh(); }
    if POSTED.swap(true, Ordering::AcqRel) { return; }
    let _ = slint::invoke_from_event_loop(|| {
        POSTED.store(false, Ordering::Release);
        with_ctx(|c| c.sync_list_download());
    });
}

fn quality(cfg: &Config) -> usize {
    cfg.save_quality.filter(|q| *q < 4).map(usize::from).unwrap_or(usize::from(!cfg.download_flac))
}

fn configure(cfg: &Config) {
    queue::configure(quality(cfg), cfg.auto_save_likes, cfg!(windows) && cfg.downloads_wifi_only);
}

fn limits(cfg: &Config) {
    let music = if cfg.cache_audio { cfg.audio_cache_mb.clamp(128, 2048) } else { 0 };
    let art = cfg.cover_cache_mb.min(512);
    post(&LIBRARY, move || {
        cache::set_limit(music);
        images::set_cache_limit(art);
    });
}

fn cover_volume(bytes: u64) -> String {
    if (1..(1 << 20)).contains(&bytes) { "< 1 МБ".to_owned() } else { format!("{} МБ", bytes >> 20) }
}

fn storage_stats() {
    post(&LIBRARY, || {
        let (bytes, tracks) = cache::usage();
        let covers = images::usage();
        let _ = slint::invoke_from_event_loop(move || with_ctx(|c| {
            let ui = c.ui();
            let app = ui.global::<App>();
            app.set_audio_usage(format!("{} МБ · {}", bytes >> 20, tracks_word(tracks as u64)).into());
            app.set_cover_usage(cover_volume(covers).into());
        }));
    });
}

pub(super) fn init(cfg: &Config) {
    storage::set_root(music_dir(cfg));
    let _ = LOCAL_AUDIO.set(catalog::open);
    let _ = yamusic_core::player::DEVICE_LIBRARY.set(|| catalog::device_list().tracks);
    let _ = yamusic_core::data::images::LOCAL_ART.set(catalog::open_art);
    configure(cfg);
    limits(cfg);
    refresh();
}

fn folder(kind: ListKind, id: &str) -> (PathBuf, Naming) {
    let key = || {
        let key = queue::safe_id(id);
        // Заданный пользователем идентификатор может совпасть с именем
        // устройства Windows. Префикс «~-» не встречается у safe_id и допустим в журнале.
        if cfg!(windows) && key.len() <= 4 && file_name_max(&key, 4) != key {
            format!("~-{key}")
        } else { key }
    };
    match kind {
        ListKind::Likes => ("Likes".into(), Naming::Plain),
        ListKind::Album => (format!("Albums/{}", key()).into(), Naming::Numbered),
        _ => (format!("Playlists/{}", key()).into(), Naming::Plain),
    }
}

impl Ctx {
    pub(super) fn login_downloads(&self, api: Api) {
        configure(&self.st.borrow().cfg);
        queue::login(api.into(), self.player.clone());
    }

    pub(super) fn logout_downloads(&self) {
        PENDING.with(|p| p.take());
        queue::logout();
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_save_dialog(false);
        app.set_save_title(SharedString::new());
        app.set_save_description(SharedString::new());
        app.set_save_paths(Default::default());
        app.set_queue_likes(SharedString::new());
        if !app.get_toast_path().is_empty() {
            app.set_toast_path(SharedString::new());
            app.set_toast(SharedString::new());
        }
        app.set_downloads_open(false);
        app.set_memory_open(false);
        app.set_releases_open(false);
        app.set_auto_save(false);
        self.st.borrow_mut().cfg.auto_save_likes = false;
        self.sync_list_download();
    }

    /// Сканер и построение списка делят один рабочий поток. Окно не ждёт
    /// медленный диск и не держит RefCell во время чтения файлов.
    pub(super) fn request_device_list(self: &Rc<Self>, force: bool) {
        let request = {
            let mut st = self.st.borrow_mut();
            if !force && (st.list.device_pending || st.list.shown.is_some()) { return; }
            st.list.device_pending = true;
            st.list.device_request = st.list.device_request.wrapping_add(1);
            st.list.device_request
        };
        let root = catalog::root_revision();
        post(&LIBRARY, move || {
            let files: catalog::DeviceList = catalog::device_list();
            let caption = if files.incomplete {
                "Часть папок недоступна".to_owned()
            } else {
                files.summary(tracks_word(files.tracks.len() as u64))
            };
            let list = ListData {
                kind: ListKind::Tracks, title: "Скачанные".into(),
                covers: files.tracks.iter().take(1).filter_map(|t| t.cover.clone()).collect(),
                tracks: (*files.tracks).clone(), playlist: None, artist: None, album: None,
            };
            let _ = slint::invoke_from_event_loop(move || with_ctx(|c| {
                {
                    let mut st = c.st.borrow_mut();
                    if request != st.list.device_request { return; }
                    st.list.device_pending = false;
                    if st.list.key.as_deref() != Some("device") || catalog::root_revision() != root
                        || c.ui().global::<App>().get_page() != super::Page::List { return; }
                }
                c.show_device_list(list, caption);
            }));
        });
    }

    pub(super) fn change_music_dir(self: &Rc<Self>, dir: &str) -> bool {
        let path = Path::new(dir);
        if !storage::valid_root(path) {
            self.toast("Выбери отдельную папку для музыки");
            return false;
        }
        if !queue::change_root(|| storage::set_root(path.into())) {
            self.toast("Папка занята загрузкой");
            return false;
        }
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_local_status("Проверяем папку…".into());
        app.set_local_revision(app.get_local_revision().wrapping_add(1));
        refresh();
        true
    }

    pub(super) fn set_save_quality(&self, q: usize) {
        if q >= PROFILES.len() { return; }
        let mut st = self.st.borrow_mut();
        st.cfg.save_quality = Some(q as u8);
        st.cfg.download_flac = q == 0;
        configure(&st.cfg);
        st.cfg.save();
        let ui = self.ui();
        ui.global::<App>().set_download_flac(q == 0);
        ui.global::<App>().set_save_quality(q as i32);
    }

    fn destination(&self, list: &ListData) -> (PathBuf, Naming) {
        let id = self.shown_list_id(list);
        if self.st.borrow().list.key.as_deref() == Some("likes") {
            folder(ListKind::Likes, "likes")
        } else {
            folder(list.kind, &id)
        }
    }

    pub(super) fn downloading_this_list(&self) -> bool {
        let Some((path, _)) = queue::current() else { return false };
        self.list().is_some_and(|data| matches!(&*data, Data::List(list) if self.destination(list).0 == path))
    }

    pub(super) fn sync_list_download(&self) {
        let job = LAST_JOB.load(Ordering::Acquire);
        let p = queue::progress();
        DISPLAYED_JOB.set(if p.active { job } else { 0 });
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_list_downloading(p.active && self.downloading_this_list());
        app.set_list_download_pct((100.0 * p.fraction) as i32);
        app.set_queue_active(p.active);
        app.set_queue_paused(p.paused);
        app.set_queue_status(p.text.into());
        app.set_queue_fraction(p.fraction);
        let id = queue::current().map(|(_, id)| id).unwrap_or_default();
        app.set_downloading_id(id.into());
        thread_local! {
            static LAST_CHANGE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        }
        let generation = catalog::generation();
        if LAST_CHANGE.with(|rev| rev.replace(generation)) != generation {
            app.set_local_revision(app.get_local_revision().wrapping_add(1));
        }
        let (pending, failed) = if p.active { Default::default() } else { queue::saved_batches() };
        app.set_queue_resume(pending.into());
        app.set_queue_retry(failed.into());
    }

    fn ask(self: &Rc<Self>, title: String, path: PathBuf, naming: Naming, tracks: Vec<Track>) {
        let Some(net) = self.st.borrow().net.clone() else { return };
        let ui = self.ui();
        let app = ui.global::<App>();
        if busy() { app.set_downloads_open(true); return; }
        if !app.get_plus() { self.warn_no_plus(); return; }
        let likes = path == Path::new("Likes");
        let req = Request::new(net.api.clone().into(), path, naming, tracks, likes);
        if req.tracks.is_empty() { self.toast("В списке нет треков для скачивания"); return; }
        app.set_save_title(title.into());
        app.set_save_description(tracks_word(req.tracks.len() as u64).into());
        app.set_save_prefs(false);
        app.set_queue_likes(if likes { queue::saved_likes().0.into() } else { SharedString::new() });
        let paths: Vec<SharedString> = (0..PROFILES.len())
            .map(|q| req.relative(q).to_string_lossy().as_ref().into())
            .collect();
        app.set_save_paths(slint::ModelRc::from(Rc::new(slint::VecModel::from(paths))));
        PENDING.with(|p| p.replace(Some(req)));
        app.set_save_dialog(true);
    }

    pub(super) fn download_track(self: &Rc<Self>, track: Track) {
        self.ask(track.title.clone(), "Tracks".into(), Naming::Plain, vec![track]);
    }

    pub(super) fn download_list(self: &Rc<Self>, title: String, tracks: Vec<Track>) {
        let (path, naming) = folder(ListKind::Playlist, &title);
        self.ask(title, path, naming, tracks);
    }

    fn storage_action(self: &Rc<Self>, key: &str) {
        let ui = self.ui();
        let app = ui.global::<App>();
        match key {
            "pause" | "cancel" => {
                // Пока окно обновляется, уже может начаться автозагрузка лайков.
                // Команда со старой кнопки относится только к видимой партии.
                let command = match key {
                    "cancel" => queue::Command::Cancel,
                    _ if app.get_queue_paused() => queue::Command::Resume,
                    _ => queue::Command::Pause,
                };
                queue::command(Some(DISPLAYED_JOB.get()), command);
            }
            "resume" | "retry" => queue::continue_saved(key == "retry", false),
            "forget" => queue::forget_saved(),
            "folder" => post(&LIBRARY, || {
                if let Some(dir) = storage::music_dir().filter(|p| p.is_absolute() && p.is_dir()) {
                    crate::platform::sys::open_url(&dir.to_string_lossy());
                } else {
                    toast("Папка появится после первой загрузки");
                }
            }),
            "likes" => {
                let pending = PENDING.with(|p| p.take());
                if !pending.is_some_and(|p| p.likes) { return; }
                app.set_save_dialog(false);
                let (_, errors) = queue::saved_likes();
                queue::continue_saved(errors, true);
            }
            "rescan" => {
                app.set_local_status("Ищем файлы…".into());
                app.set_device_scanning(true);
                refresh();
            }
            "memory" => { app.set_memory_open(true); storage_stats(); }
            "cover-usage" => post(&LIBRARY, || {
                let bytes = images::usage();
                let _ = slint::invoke_from_event_loop(move || with_ctx(|c| {
                    c.ui().global::<App>().set_cover_usage(cover_volume(bytes).into());
                }));
            }),
            "quality" => {
                PENDING.with(|p| p.take());
                app.set_save_title("Качество загрузок".into());
                app.set_save_description("Для новых лайков и ручного выбора".into());
                app.set_save_prefs(true);
                app.set_save_dialog(true);
            }
            "auto" | "wifi" | "cache" => {
                let mut st = self.st.borrow_mut();
                let cfg = &mut st.cfg;
                match key {
                    "auto" => cfg.auto_save_likes = !cfg.auto_save_likes,
                    "wifi" if cfg!(windows) => cfg.downloads_wifi_only = !cfg.downloads_wifi_only,
                    "cache" => cfg.cache_audio = !cfg.cache_audio,
                    _ => return,
                }
                configure(cfg);
                app.set_auto_save(cfg.auto_save_likes);
                app.set_wifi_only(cfg.downloads_wifi_only);
                app.set_cache_audio(cfg.cache_audio);
                cfg.save();
                if key == "cache" { limits(cfg); storage_stats(); }
            }
            "clear-music" | "clear-covers" => {
                let music = key == "clear-music";
                post(&LIBRARY, move || {
                    let ok = if music { cache::clear() } else { images::clear_cache() };
                    toast(if ok { "Кэш очищен" } else { "Некоторые файлы заняты. Повтори позже" });
                    storage_stats();
                });
            }
            _ => {}
        }
    }
}

pub(super) fn bind(app: &App) {
    with_ctx(|c| {
        let st = c.st.borrow();
        app.set_save_quality(quality(&st.cfg) as i32);
        app.set_auto_save(st.cfg.auto_save_likes);
        app.set_wifi_only(cfg!(windows) && st.cfg.downloads_wifi_only);
        app.set_cache_audio(st.cfg.cache_audio);
        app.set_music_limit(st.cfg.audio_cache_mb as i32);
        app.set_art_limit(st.cfg.cover_cache_mb.min(512) as i32);
        #[cfg(windows)]
        app.set_portable(crate::platform::portable_dir().is_some());
    });
    app.on_saved(|key, _| catalog::contains(key.as_str()));
    app.on_storage_action(|key| with_ctx(|c| c.storage_action(&key)));
    app.on_choose_save(|q| with_ctx(|c| {
        let ui = c.ui();
        let app = ui.global::<App>();
        let pending = PENDING.with(|p| p.take());
        app.set_save_dialog(false);
        if !(0..4).contains(&q) { return; }
        if app.get_save_prefs() { c.set_save_quality(q as usize); }
        else if let Some(req) = pending { queue::enqueue(req, q as usize); }
    }));
    app.on_cache_limit(|music, mb| with_ctx(|c| {
        let ui = c.ui();
        let app = ui.global::<App>();
        let mut st = c.st.borrow_mut();
        if music && [128, 256, 512, 1024, 2048].contains(&mb) {
            st.cfg.audio_cache_mb = mb as u32;
            st.cfg.cache_audio = true;
            app.set_cache_audio(true);
            app.set_music_limit(mb);
        } else if !music && [0, 64, 128, 256, 512].contains(&mb) {
            st.cfg.cover_cache_mb = mb as u32;
            app.set_art_limit(mb);
        } else { return; }
        st.cfg.save();
        limits(&st.cfg);
        storage_stats();
    }));
    app.on_select_device(|local| with_ctx(|c| {
        let key = if local { "device" } else { "likes" };
        if c.st.borrow().list.key.as_deref() != Some(key) || c.ui().global::<App>().get_page() != super::Page::List {
            c.navigate(super::Page::List, Some(key.into()), true);
        }
    }));
    app.on_list_download(|| with_ctx(|c| {
        if c.st.borrow().list.key.as_deref() == Some("device") { return; }
        let Some(data) = c.list() else { return };
        let Data::List(list) = &*data else { return };
        let (path, naming) = c.destination(list);
        if c.downloading_this_list() {
            c.ui().global::<App>().set_downloads_open(true);
            return;
        }
        c.ask(list.title.clone(), path, naming, list.tracks.clone());
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn download_cancellation_belongs_to_the_selected_list() {
        let a = folder(ListKind::Playlist, "1:3");
        assert_ne!(a, folder(ListKind::Playlist, "2:3"));
        assert_ne!(a, folder(ListKind::Album, "1:3"));
        assert_eq!(folder(ListKind::Likes, "likes").0, Path::new("Likes"));
    }
    #[cfg(windows)]
    #[test]
    fn reserved_windows_folders_are_distinct_and_can_be_journaled() {
        for id in ["CON", "nul", "PrN", "AUX", "com1", "LPT9"] {
            let path = folder(ListKind::Playlist, id).0;
            assert_eq!(path, PathBuf::from(format!("Playlists/~-{id}")));
            assert_ne!(path, folder(ListKind::Playlist, &format!("~-{id}")).0);
        }
        assert_eq!(folder(ListKind::Album, "2024").0, Path::new("Albums/2024"));
    }
    #[test]
    fn downloads_preserve_legacy_quality_independently_of_playback() {
        let mut cfg = Config::default();
        assert_eq!(quality(&cfg), 1);
        cfg.download_flac = true;
        assert_eq!(quality(&cfg), 0);
        cfg.save_quality = Some(3);
        assert_eq!(quality(&cfg), 3);
        assert_eq!(cfg.quality, 0);
    }
}
