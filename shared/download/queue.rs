//! Одна активная партия. Снимки отправляем в поток настроек под замком
//! состояния, чтобы выход из аккаунта всегда следовал за последней записью.
use super::journal::{Batch, Book, Disk, Live};
use std::net::IpAddr;
use super::{progress_changed, storage, sys, toast, tracks_word};
pub(super) use storage::move_to;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use yamusic_core::api::{Api, Track};
use yamusic_core::config::log;
use yamusic_core::diagnostics::{self as diag, event};
use yamusic_core::data::save::{is_saved_in, save_track_at_quality, saved_already, saved_stems, track_file_stem, Naming};
use yamusic_core::player::{LikeCompleted, Player, Status};

pub(super) const PROFILES: [&str; 4] = ["Lossless", "MP3-320", "MP3-192", "Economy"];

#[derive(Clone, Default)]
pub struct Progress {
    pub active: bool,
    pub paused: bool,
    pub waiting: Wait,
    pub done: usize,
    pub total: usize,
    pub errors: usize,
    pub fraction: f32,
    pub text: String,
}

#[derive(Copy, Clone, Default, PartialEq, Eq, Debug)]
pub enum Wait {
    #[default]
    None,
    Network,
    Wifi,
}

#[derive(Copy, Clone, Default, PartialEq, Eq)]
pub enum Network {
    #[default]
    Offline,
    Online,
    #[cfg_attr(not(any(windows, target_os = "android")), allow(dead_code))]
    Wifi(IpAddr),
}

impl Network {
    fn waiting(self, wifi: bool) -> Wait {
        if wifi && !matches!(self, Self::Wifi(_)) { Wait::Wifi }
        else if self == Self::Offline { Wait::Network }
        else { Wait::None }
    }
}

struct Active {
    generation: u64,
    network: Network,
    id: u64,
    interrupt: Arc<AtomicBool>,
    cancelled: bool,
    time_limit: bool,
}

struct State {
    generation: u64,
    account: Option<(Arc<Api>, Player)>,
    auto_generation: u64,
    auto: bool,
    quality: usize,
    wifi_only: bool,
    restoring: bool,
    book: Book,
    active: Option<Active>,
    revision: u64,
    progress: Option<Progress>,
}

static STATE: Mutex<State> = Mutex::new(State {
    generation: 0, account: None, auto_generation: 0, auto: false, quality: 0, wifi_only: false, restoring: false, book: Book::EMPTY, active: None, progress: None, revision: 0,
});

static RESUME: Condvar = Condvar::new();

/// Под одним замком меняются состояние очереди и номер уведомления. JNI и
/// обновление Slint всегда идут после освобождения замка.
fn publish(mut state: std::sync::MutexGuard<'_, State>, job: u64, finished: bool) {
    state.revision = state.revision.wrapping_add(1);
    let revision = state.revision;
    let progress = state.progress.clone().unwrap_or_default();
    drop(state);
    storage::notice(job, revision, &progress, finished);
}

pub struct Request {
    api: Arc<Api>,
    pub(super) folder: PathBuf,
    pub(super) naming: Naming,
    pub tracks: Vec<Track>,
    pub(super) likes: bool,
}

impl Request {
    pub fn new(api: Arc<Api>, folder: PathBuf, naming: Naming, mut tracks: Vec<Track>, likes: bool) -> Self {
        let mut ids = HashSet::new();
        tracks.retain(|t| !t.id.is_empty() && ids.insert(t.id.clone()));
        Self { api, folder, naming, tracks, likes }
    }

    /// Шторка подтверждения и очередь всегда показывают одну и ту же папку.
    pub(super) fn relative(&self, quality: usize) -> PathBuf {
        Path::new(storage::ROOT).join(&self.folder).join(PROFILES[quality])
    }
}

pub fn busy() -> bool {
    let state = STATE.lock().unwrap();
    state.active.is_some() || state.restoring
}

/// Автозагрузка лайка может стартовать одновременно со сменой папки на ПК.
/// Обновляем в памяти путь и индекс до выдачи следующего задания.
#[cfg(not(target_os = "android"))]
pub(super) fn change_root(set: impl FnOnce()) -> bool {
    let state = STATE.lock().unwrap();
    if state.active.is_some() || state.restoring { return false; }
    super::catalog::change_root(set);
    true
}

/// Короткий снимок без копирования всей партии. Путь сохраняется при паузе
/// и после продолжения из журнала, независимо от открытой страницы.
#[cfg(not(target_os = "android"))]
pub fn current() -> Option<(PathBuf, String)> {
    let state = STATE.lock().unwrap();
    let live = state.book.live.as_ref()?;
    let track = live.batch.tracks.get(live.done)?;
    Some((live.batch.folder.clone(), track.id.clone()))
}

pub fn progress() -> Progress {
    STATE.lock().unwrap().progress.clone().unwrap_or_default()
}

/// Во время ожидания сеть будит рабочий поток через Condvar, без таймера.
fn route_changed(mut state: std::sync::MutexGuard<'_, State>, interrupt: bool) {
    let Some(active) = &state.active else { return };
    if active.cancelled { return; }
    let id = active.id;
    let wait = active.network.waiting(state.wifi_only);
    if interrupt || wait != Wait::None { active.interrupt.store(true, Ordering::Release); }
    RESUME.notify_all();
    let Some(p) = &mut state.progress else { return };
    if p.waiting != wait {
        p.waiting = wait;
        p.text = status(p);
        publish(state, id, false);
    }
}

pub fn network(job: u64, net: Network) {
    let mut state = STATE.lock().unwrap();
    let wifi_only = state.wifi_only;
    let Some(active) = state.active.as_mut() else { return };
    if active.id != job || active.cancelled { return; }
    let previous = std::mem::replace(&mut active.network, net);
    if previous != net {
        event("Сеть загрузок", match net {
            Network::Wifi(_) => "Wi-Fi",
            Network::Online => "Доступно подключение",
            Network::Offline => "Нет подключения",
        });
    }
    route_changed(state, wifi_only && previous != net);
}

pub fn configure(quality: usize, auto: bool, wifi_only: bool) {
    diag::detail("Загрузки", "Настройки", &[
        ("Профиль", quality.min(3) as u64), ("Автозагрузка", auto as u64), ("Только Wi-Fi", wifi_only as u64),
    ]);
    let mut state = STATE.lock().unwrap();
    state.quality = quality.min(3);
    state.auto = auto;
    if !auto {
        state.auto_generation = state.auto_generation.wrapping_add(1);
        if !state.book.backlog.is_empty() {
            state.book.backlog.clear();
            if !state.restoring { state.book.save(); }
        }
    }
    if state.wifi_only != wifi_only {
        state.wifi_only = wifi_only;
        route_changed(state, wifi_only);
    }
}

pub fn login(api: Arc<Api>, player: Player) {
    let owner = api.download_scope();
    let mut state = STATE.lock().unwrap();
    state.account = Some((api, player));
    if state.book.owner != owner {
        state.generation = state.generation.wrapping_add(1);
        state.book = Book { owner: owner.clone(), ..Book::EMPTY };
        state.progress = None;
        state.restoring = owner.is_some();
        if let Some(owner) = owner {
            super::post_disk(Disk::Restore { owner, generation: state.generation });
        }
        if let Some(active) = state.active.as_mut() {
            active.cancelled = true;
            active.interrupt.store(true, Ordering::Release);
            let id = active.id;
            RESUME.notify_all();
            publish(state, id, false);
            return;
        }
    }
    drop(state);
    pump();
}

pub(super) fn restored(generation: u64, book: Option<Book>) {
    let mut state = STATE.lock().unwrap();
    if state.generation != generation || !state.restoring { return; }
    state.restoring = false;
    if let Some(mut book) = book {
        // После гибели процесса начинаем только по нажатию. Неподтверждённых
        // лайков здесь нет, повторного запроса коллекции не делаем.
        if state.auto && !book.backlog.is_empty() {
            let Some((api, _)) = &state.account else { return };
            let tracks = book.backlog.drain(..).map(Arc::unwrap_or_clone).collect();
            let req = Request::new(api.clone(), "Likes".into(), Naming::Plain, tracks, true);
            book.pending.push_back(Arc::new(Batch::from_request(req, state.quality)));
        }
        book.backlog = std::mem::take(&mut state.book.backlog);
        state.book = book;
        state.book.save();
    }
    let saved = !state.book.pending.is_empty();
    drop(state);
    if saved { toast("Очередь сохранена. Продолжи в настройках загрузок"); }
    progress_changed(false);
    pump();
}

/// Действия применяются к одной партии с её собственной папкой и качеством.
pub fn saved_batches() -> (String, String) {
    let state = STATE.lock().unwrap();
    let label = |batch: Option<&Arc<Batch>>| batch.map(|b| {
        let folder = match b.folder.components().next().and_then(|c| c.as_os_str().to_str()) {
            Some("Likes") => "Лайки",
            Some("Albums") => "Альбом",
            Some("Playlists") => "Плейлист",
            _ => "Треки",
        };
        format!("{folder} · {} · {}", tracks_word(b.tracks.len() as u64), PROFILES[b.quality])
    }).unwrap_or_default();
    (label(state.book.pending.front()), label(state.book.failed.front()))
}

pub fn saved_likes() -> (String, bool) {
    let state = STATE.lock().unwrap();
    for (errors, list) in [(false, &state.book.pending), (true, &state.book.failed)] {
        if let Some(batch) = list.iter().find(|b| b.likes) {
            let action = if errors { "Повторить ошибки" } else { "Продолжить" };
            return (format!("{action} · {} · {}", batch.tracks.len(), PROFILES[batch.quality]), errors);
        }
    }
    Default::default()
}

pub fn continue_saved(errors: bool, only_likes: bool) {
    let mut state = STATE.lock().unwrap();
    if state.active.is_some() || state.restoring { return; }
    let Some((api, _)) = state.account.clone() else { return };
    let list = if errors { &mut state.book.failed } else { &mut state.book.pending };
    let Some(index) = list.iter().position(|b| !only_likes || b.likes) else { return };
    let Some(batch) = list.remove(index) else { return };
    launch(state, api, batch);
}

pub fn forget_saved() {
    let mut state = STATE.lock().unwrap();
    if state.active.is_some() || state.restoring { return; }
    state.book.pending.clear();
    state.book.failed.clear();
    state.book.save();
    state.progress = None;
    drop(state);
    progress_changed(false);
}

pub fn logout() {
    let mut state = STATE.lock().unwrap();
    state.generation = state.generation.wrapping_add(1);
    state.account = None;
    state.auto = false;
    state.progress = None;
    state.restoring = false;
    state.book = Book::EMPTY;
    super::post_disk(Disk::Clear);
    if let Some(active) = &mut state.active {
        active.cancelled = true;
        active.interrupt.store(true, Ordering::Release);
        let id = active.id;
        RESUME.notify_all();
        publish(state, id, false);
    }
}

pub fn on_like() -> Option<LikeCompleted> {
    let state = STATE.lock().unwrap();
    if !state.auto { return None; }
    let generation = state.generation;
    let auto_generation = state.auto_generation;
    Some(Box::new(move |t, added, res| {
        if res.is_err() { return; }
        let mut state = STATE.lock().unwrap();
        if generation != state.generation || auto_generation != state.auto_generation || !state.auto { return; }
        state.book.backlog.retain(|prev| prev.id != t.id);
        if added && t.kind != "rs-local" { state.book.backlog.push_back(Arc::new(t.clone())); }
        if !state.restoring && state.active.is_some() { state.book.save(); }
        drop(state);
        pump();
    }))
}

pub fn cancel() { command(None, Command::Cancel); }

pub fn pause(paused: bool) {
    command(None, if paused { Command::Pause } else { Command::Resume });
}

pub enum Command {
    Pause, Resume, Cancel,
    // Сигналы от Android Foreground Service.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    Timeout,
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    Unavailable,
}

/// Команды из шторки привязаны к конкретной партии. Повтор старого нажатия
/// после смены аккаунта или после старта другой очереди не должен её затронуть.
pub fn command(job: Option<u64>, command: Command) {
    let mut state = STATE.lock().unwrap();
    let Some(active) = &mut state.active else { return };
    let id = active.id;
    if active.cancelled || job.is_some_and(|job| job != id) { return; }
    match command {
        Command::Pause | Command::Resume => {
            let pause = matches!(command, Command::Pause);
            let interrupt = active.interrupt.clone();
            let Some(progress) = &mut state.progress else { return };
            if progress.paused == pause || !progress.active { return; }
            progress.paused = pause;
            if pause {
                // Сбрасывать флаг может только рабочий поток перед новой попыткой.
                // Иначе быстрое «Продолжить» скроет отмену незавершённого файла.
                interrupt.store(true, Ordering::Release);
            } else {
                RESUME.notify_all();
            }
            progress.text = status(progress);
            publish(state, id, false);
            event("Загрузки", if pause { "Пауза" } else { "Продолжение" });
        }
        Command::Cancel | Command::Timeout => {
            active.cancelled = true;
            active.time_limit = matches!(command, Command::Timeout);
            active.interrupt.store(true, Ordering::Release);
            if matches!(command, Command::Cancel) {
                state.book.live = None;
                state.book.backlog.clear();
                state.book.save();
            }
            RESUME.notify_all();
            if let Some(progress) = &mut state.progress {
                progress.paused = false;
                progress.active = false;
                progress.text = "Останавливаем скачивание…".into();
            }
            publish(state, id, false);
            event("Загрузки", "Отмена");
        }
        Command::Unavailable => {
            drop(state);
            diag::error("Загрузки", "Фоновый запуск недоступен", &[]);
            toast("Android ограничил фоновую загрузку. Оставь приложение открытым");
        }
    }
}

fn status(p: &Progress) -> String {
    let prefix = if p.paused { "Пауза · " } else {
        match p.waiting {
            Wait::None => "",
            Wait::Wifi => "Ждём Wi-Fi · ",
            Wait::Network => "Ждём сеть · ",
        }
    };
    let errors = if p.errors == 0 { String::new() } else { format!(" · ошибок {}", p.errors) };
    format!("{prefix}{} из {}{errors}", p.done, p.total)
}

// Локальные файлы проверяем и без интернета. Перед каждым сетевым
// запросом снова сверяем ограничение и текущий адрес Wi-Fi.
fn ready(job: u64, transfer: bool) -> Option<Network> {
    let mut state = STATE.lock().unwrap();
    loop {
        let active = state.active.as_ref()?;
        if active.id != job || active.cancelled { return None; }
        let net = active.network;
        let allowed = !transfer || net.waiting(state.wifi_only) == Wait::None;
        if allowed && !state.progress.as_ref().is_some_and(|p| p.paused) {
            active.interrupt.store(false, Ordering::Release);
            return Some(if state.wifi_only { net } else { Network::Online });
        }
        state = RESUME.wait(state).unwrap();
    }
}

/// Выделение очереди и извлечение из backlog выполняются в одной критической секции.
fn pump() {
    let mut state = STATE.lock().unwrap();
    if state.restoring || state.active.is_some() || !state.auto || state.book.backlog.is_empty() { return; }
    let Some((api, player)) = state.account.clone() else { return };
    let st = player.state();
    if st.status == Status::Ready && !st.has_plus {
        state.book.backlog.clear();
        state.book.save();
        return;
    }
    let tracks = state.book.backlog.drain(..).filter(|t| player.is_liked(&t.id)).map(Arc::unwrap_or_clone).collect();
    let req = Request::new(api, "Likes".into(), Naming::Plain, tracks, true);
    let quality = state.quality;
    begin(state, req, quality);
}

pub fn enqueue(req: Request, quality: usize) {
    let state = STATE.lock().unwrap();
    if state.active.is_some() || state.restoring {
        let message = if state.restoring { "Восстанавливаем очередь. Повтори через несколько секунд" } else { "Скачивание уже идёт" };
        drop(state);
        toast(message);
        return;
    }
    begin(state, req, quality);
}

fn begin(mut state: std::sync::MutexGuard<'_, State>, req: Request, quality: usize) {
    if req.tracks.is_empty() || quality >= PROFILES.len() {
        state.book.save();
        return;
    }
    if state.book.owner != req.api.download_scope() { return; }
    let api = req.api.clone();
    let mut batch = Batch::from_request(req, quality);
    state.book.replace_overlaps(&mut batch);
    launch(state, api, Arc::new(batch));
}

fn launch(mut state: std::sync::MutexGuard<'_, State>, api: Arc<Api>, batch: Arc<Batch>) {
    let quality = batch.quality;
    let total = batch.tracks.len();
    state.book.live = Some(Live { batch: batch.clone(), done: 0, errors: vec![] });
    let checkpoint = state.book.checkpoint();
    let job = state.revision.wrapping_add(1);
    let interrupt = Arc::new(AtomicBool::new(false));
    state.active = Some(Active { generation: state.generation, network: Network::Offline, id: job, interrupt: interrupt.clone(), cancelled: false, time_limit: false });
    state.progress = Some(Progress {
        active: true,
        total,
        text: format!("Проверяем файлы · {total}"),
        ..Progress::default()
    });
    publish(state, job, false);
    diag::detail("Загрузки", PROFILES[quality], &[
        ("Всего", total as u64), ("Из лайков", batch.likes as u64),
    ]);
    toast(format!("Скачиваем {}", tracks_word(total as u64)));
    let worker = std::thread::Builder::new().name("music-download".into()).spawn(move || {
        if let Some(saved) = checkpoint { let _ = saved.recv(); }
        let started = std::time::Instant::now();
        let result = if ready(job, false).is_none() {
            (0, 0, "Остановлено".into())
        } else if sys::monitor_download(job, true) {
            let result = run(&api, &batch, job, &interrupt);
            sys::monitor_download(job, false);
            result
        } else {
            (0, 0, "Не удалось проверить сеть".into())
        };
        diag::detail("Загрузки", "Обработка завершена", &[
            ("Обработано", result.0 as u64), ("Ошибок", result.1 as u64),
            ("Всего", total as u64), ("Время мс", started.elapsed().as_millis() as u64),
        ]);
        finish(job, result);
    });
    if worker.is_err() { finish(job, (0, 0, "Не удалось запустить очередь".into())); }
}

fn report(job: u64, done: usize, errors: usize) {
    let mut state = STATE.lock().unwrap();
    if state.active.as_ref().is_none_or(|a| a.id != job || a.cancelled) { return; }
    state.book.step(done, errors);
    let Some(p) = &mut state.progress else { return };
    p.done = done;
    p.errors = errors;
    p.fraction = done as f32 / p.total.max(1) as f32;
    p.text = status(p);
    publish(state, job, false);
}

fn finish(job: u64, (done, errors, text): (usize, usize, String)) {
    let mut state = STATE.lock().unwrap();
    if state.active.as_ref().is_none_or(|a| a.id != job) { return; }
    let live = state.book.live.clone();
    drop(state);
    let rest = live.map(|v| v.split());
    state = STATE.lock().unwrap();
    let active = state.active.take().unwrap();
    if active.generation != state.generation {
        drop(state);
        progress_changed(false);
        pump();
        return;
    }
    if let Some(rest) = rest.filter(|_| !active.cancelled || active.time_limit) {
        state.book.keep(rest);
        state.book.save();
    }
    if let Some(p) = &mut state.progress {
        p.active = false;
        p.paused = false;
        p.done = done;
        p.errors = errors;
        p.fraction = done as f32 / p.total.max(1) as f32;
        p.text = if active.time_limit { format!("Лимит Android · обработано {done} из {}", p.total) } else { text };
        let message = p.text.clone();
        publish(state, job, true);
        toast(message);
        event("Загрузки", "Очередь завершена");
    } else {
        drop(state);
    }
    pump();
}

pub fn safe_id(s: &str) -> String {
    if s.is_empty() { return "Unknown".into(); }
    if s.len() <= 80 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
        return s.into();
    }
    // Не сводим разные идентификаторы одинаковой длины к набору подчёркиваний.
    // Длинным значениям оставляем компактный суффикс, чтобы уложиться в NAME_MAX.
    use std::fmt::Write;
    let mut key = String::from("~");
    for byte in s.bytes().take(80) { let _ = write!(key, "{byte:02x}"); }
    if s.len() > 80 {
        let hash = s.bytes().fold(0xcbf29ce484222325u64, |h, c| (h ^ u64::from(c)).wrapping_mul(0x100000001b3));
        let _ = write!(key, "-{hash:016x}");
    }
    key
}

/// До 1.9 нестандартные ID теряли часть символов. Старый ключ допустим
/// только в сочетании с именем файла.
pub(super) fn previous_id(s: &str) -> String {
    s.chars().take(80).map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect()
}

/// В индексе только соответствие уже опубликованного имени и id внутри одной папки.
/// Оно нужно для одноимённых треков из разных партий. Удалённый файл никогда не пропускаем по индексу.
struct Library {
    root: PathBuf,
    index: PathBuf,
    owners: HashMap<String, String>,
    existing: HashSet<String>,
    collisions: HashSet<String>,
    subfolders: HashMap<String, HashSet<String>>,
}

impl Library {
    fn open(music: &Path, relative: &Path, req: &Batch) -> Self {
        let root = music.join(relative);
        let index = sys::config_base().join("download-index").join(relative).join("files.tsv");
        let mut owners = HashMap::new();
        if let Ok(data) = std::fs::read_to_string(&index) {
            for line in data.lines() {
                if let Some((id, stem)) = line.split_once('\t') {
                    owners.insert(stem.to_owned(), id.to_owned());
                }
            }
        }
        let collisions = req.collisions();
        let mut existing = HashSet::new();
        let mut subfolders: HashMap<String, HashSet<String>> = HashMap::new();
        if let Some(paths) = relative.to_str().and_then(|path| storage::published(path)?.ok()) {
            for line in paths.lines() {
                let (_, path) = super::catalog::published_entry(line);
                let Some((stem, ext)) = path.rsplit_once('.') else { continue };
                if !matches!(ext.to_ascii_lowercase().as_str(), "mp3" | "flac" | "m4a" | "aac") { continue; }
                if let Some((id, file)) = stem.split_once('/') {
                    subfolders.entry(id.into()).or_default().insert(file.to_lowercase());
                } else {
                    existing.insert(stem.to_lowercase());
                }
            }
        }
        existing.extend(saved_stems(&root));

        Self { root, index, owners, existing, collisions, subfolders }
    }

    fn destination(&self, t: &Track, naming: Naming) -> Option<PathBuf> {
        let stem = track_file_stem(t, naming).to_lowercase();
        let id = safe_id(&t.id);
        let sub = self.root.join(&id);
        let old = (id.starts_with('~') && t.version.is_empty()).then(|| previous_id(&t.id));
        let exists = |key: &str| {
            let dir = self.root.join(key);
            self.subfolders.get(key).is_some_and(|files| is_saved_in(files, t, naming))
                || (dir.is_dir() && saved_already(&dir, t, naming))
        };
        if exists(&id) || old.as_deref().is_some_and(exists) { return None; }
        let needs_id = !t.version.is_empty() || self.collisions.contains(&stem);
        if is_saved_in(&self.existing, t, naming) {
            return match self.owners.get(&stem) {
                Some(owner) if *owner == id || old.as_ref() == Some(owner) => None,
                Some(_) => Some(sub),
                None if needs_id => Some(sub),
                None => None, // Непустой файл прежней версии без индекса.
            };
        }
        Some(if needs_id { sub } else { self.root.clone() })
    }

    fn record(&mut self, dir: &Path, t: &Track, naming: Naming) {
        use std::io::Write;
        super::catalog::record_details(&self.index, t);
        if dir != self.root { return; }
        let stem = track_file_stem(t, naming).to_lowercase();
        let id = safe_id(&t.id);
        self.existing.insert(stem.clone());
        self.owners.insert(stem.clone(), id.clone());
        let Some(parent) = self.index.parent() else { return };
        let res = std::fs::create_dir_all(parent)
            .and_then(|_| std::fs::OpenOptions::new().create(true).append(true).open(&self.index))
            .and_then(|mut file| writeln!(file, "{id}\t{stem}"));
        if res.is_err() { log("Не удалось обновить индекс сохранённых треков"); }
    }
}

fn full_disk(error: &str) -> bool {
    error.contains("os error 28") || (cfg!(windows) &&
        (error.contains("os error 112)") || error.contains("os error 39)")))
}

fn run(api: &Api, req: &Batch, job: u64, stop: &AtomicBool) -> (usize, usize, String) {
    let quality = req.quality;
    let mut bound: Option<(IpAddr, Api)> = None;
    if !sys::storage_permission() { return (0, 0, "Нет доступа к папке «Музыка»".into()); }
    let Some(music) = sys::music_dir() else { return (0, 0, "Не нашлась папка «Музыка»".into()) };
    let relative = req.relative();
    let mut library = Library::open(&music, &relative, req);
    if req.likes {
        library.existing.extend(super::catalog::old_likes(PROFILES[quality]));
    }
    // В этой папке только промежуточный файл текущей партии. Удаляем остатки после гибели процесса.
    let tmp = sys::cache_base().join("downloads").join("staging");
    if tmp.exists() && std::fs::remove_dir_all(&tmp).is_err() {
        return (0, 0, "Не удалось очистить временные файлы загрузки".into());
    }
    let total = req.tracks.len();
    let (mut saved, mut skipped, mut failed) = (0, 0, 0);
    let mut reason = "Готово";
    let mut failed_in_row = 0;
    let mut reported = 0;
    'tracks: for (index, t) in req.tracks.iter().enumerate() {
        if ready(job, false).is_none() {
            reason = "Остановлено";
            break;
        }
        let destination = library.destination(t, req.naming());
        if let Some(dir) = &destination {
            // Пропуски публикуем пачками, но перед долгим сетевым запросом
            // счётчик уже должен учитывать все найденные файлы.
            if index != reported {
                report(job, index, failed);
            }
            let started = std::time::Instant::now();
            let result = loop {
                let Some(route) = ready(job, true) else {
                    reason = "Остановлено";
                    break 'tracks;
                };
                let client = if let Network::Wifi(ip) = route {
                    if bound.as_ref().is_none_or(|(addr, _)| *addr != ip) {
                        let Ok(client) = api.on_wifi(ip) else {
                            reason = "Не удалось подключиться по Wi-Fi";
                            break 'tracks;
                        };
                        bound = Some((ip, client));
                    }
                    &bound.as_ref().unwrap().1
                } else {
                    bound = None;
                    api
                };
                let result = save_track_at_quality(
                    client, &tmp, t, req.naming(), quality == 0, [0, 0, 1, 2][quality],
                    storage::VENDOR, stop,
                ).and_then(|file| {
                    let result = move_to(&file, &music, dir, stop);
                    let _ = std::fs::remove_file(file);
                    result
                });
                // Уже опубликованный файл учитываем ровно один раз. Временная
                // копия при прерывании удалена, после паузы повторяем этот трек.
                if result.is_ok() || !stop.load(Ordering::Acquire) { break result; }
            };
            match result {
                Ok(path) => {
                    library.record(dir, t, req.naming());
                    super::catalog::saved(t, path);
                    diag::detail("Загрузки", "Трек сохранён", &[
                        ("Номер", (index + 1) as u64), ("Всего", total as u64),
                        ("Время мс", started.elapsed().as_millis() as u64),
                    ]);
                    saved += 1;
                    failed_in_row = 0;
                }
                Err(e) => {
                    failed += 1;
                    failed_in_row += 1;
                    diag::error("Сохранение трека", diag::reason(&e), &[
                        ("Номер", (index + 1) as u64), ("Всего", total as u64),
                        ("Ошибок подряд", failed_in_row as u64),
                    ]);
                    if full_disk(&e) || failed_in_row >= 5 {
                        report(job, index + 1, failed);
                    }
                    if full_disk(&e) {
                        diag::error("Загрузки", "Недостаточно места", &[]);
                        reason = "Не хватает места";
                        break;
                    }
                    if failed_in_row >= 5 {
                        diag::error("Загрузки", "Пять ошибок подряд", &[]);
                        reason = "Проверь сеть и память";
                        break;
                    }
                }
            }
        } else {
            skipped += 1;
            failed_in_row = 0;
        }
        if destination.is_some() || index + 1 - reported >= 25 || index + 1 == total {
            reported = index + 1;
            report(job, reported, failed);
        }
    }
    diag::detail("Загрузки", "Итоги", &[
        ("Скачано", saved as u64), ("Уже на диске", skipped as u64), ("Ошибок", failed as u64),
    ]);
    let text = if req.likes {
        // Не отрываем число от подписи при переносе на узких экранах.
        let mut summary = format!("{reason} · новых {saved}");
        if skipped > 0 { summary.push_str(&format!(" · было {skipped}")); }
        if failed > 0 { summary.push_str(&format!(" · ошибок {failed}")); }
        summary
    } else if reason != "Готово" {
        format!("{reason} · сохранено {} из {total}", saved + skipped)
    } else if total == 1 {
        if failed > 0 { "Не удалось скачать трек".into() }
        else if skipped > 0 { "Трек уже сохранён".into() }
        else { "Трек сохранён в «Музыку»".into() }
    } else {
        let text = format!("Сохранено {} из {total}", saved + skipped);
        if failed > 0 { format!("{text} · ошибок {failed}") } else { text }
    };
    (saved + skipped + failed, failed, text)
}
