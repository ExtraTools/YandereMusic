//! Очередь принадлежит процессу. Данные разных входов не смешиваются, у каждой партии свой флаг отмены.
use super::{progress_changed, sys, toast};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use yamusic_core::api::{Api, Track, STOPPED};
use yamusic_core::config::log;
use yamusic_core::diagnostics::event;
use yamusic_core::data::save::{is_saved_in, save_track_at_quality, saved_already, saved_stems, track_file_stem, Naming};
use yamusic_core::player::{LikeCompleted, Player, Status};

pub(super) const PROFILES: [&str; 4] = ["Lossless", "MP3-320", "MP3-192", "Economy"];

#[derive(Clone, Default)]
pub struct Progress {
    pub active: bool,
    pub fraction: f32,
    pub text: String,
}

struct State {
    generation: u64,
    account: Option<(Arc<Api>, Player)>,
    auto_generation: u64,
    auto: bool,
    quality: usize,
    backlog: VecDeque<Track>,
    active: Option<Arc<AtomicBool>>,
    progress: Option<Progress>,
}

static STATE: Mutex<State> = Mutex::new(State {
    generation: 0, account: None, auto_generation: 0, auto: false, quality: 0, backlog: VecDeque::new(), active: None, progress: None,
});

pub struct Request {
    api: Arc<Api>,
    folder: PathBuf,
    naming: Naming,
    pub tracks: Vec<Track>,
    likes: bool,
}

impl Request {
    pub fn new(api: Arc<Api>, folder: PathBuf, naming: Naming, mut tracks: Vec<Track>, likes: bool) -> Self {
        let mut ids = HashSet::new();
        tracks.retain(|t| !t.id.is_empty() && ids.insert(t.id.clone()));
        Self { api, folder, naming, tracks, likes }
    }

    /// Шторка подтверждения и очередь всегда показывают одну и ту же папку.
    pub(super) fn relative(&self, quality: usize) -> PathBuf {
        Path::new("YandexMusic").join(&self.folder).join(PROFILES[quality])
    }
}

pub fn busy() -> bool {
    STATE.lock().unwrap().active.is_some()
}

pub fn progress() -> Progress {
    STATE.lock().unwrap().progress.clone().unwrap_or_default()
}

pub fn configure(quality: usize, auto: bool) {
    let mut state = STATE.lock().unwrap();
    state.quality = quality.min(3);
    state.auto = auto;
    if !auto {
        state.auto_generation = state.auto_generation.wrapping_add(1);
        state.backlog.clear();
    }
}

pub fn login(api: Arc<Api>, player: Player) {
    STATE.lock().unwrap().account = Some((api, player));
    pump();
}

pub fn logout() {
    let mut state = STATE.lock().unwrap();
    state.generation = state.generation.wrapping_add(1);
    state.account = None;
    state.auto = false;
    state.progress = None;
    state.backlog.clear();
    if let Some(stop) = &state.active { stop.store(true, Ordering::Release); }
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
        state.backlog.retain(|prev| prev.id != t.id);
        if added { state.backlog.push_back(t.clone()); }
        drop(state);
        pump();
    }))
}

pub fn cancel() {
    let mut state = STATE.lock().unwrap();
    if state.progress.as_ref().is_some_and(|p| p.active) {
        state.backlog.clear();
        if let Some(stop) = &state.active { stop.store(true, Ordering::Release); }
        drop(state);
        event("Загрузки", "Отмена");
        toast("Останавливаем скачивание…");
    }
}

/// Выделение очереди и извлечение из backlog выполняются в одной критической секции.
fn pump() {
    let mut state = STATE.lock().unwrap();
    if state.active.is_some() || !state.auto || state.backlog.is_empty() { return; }
    let Some((api, player)) = state.account.clone() else { return };
    let st = player.state();
    if st.status == Status::Ready && !st.has_plus {
        state.backlog.clear();
        return;
    }
    let tracks = state.backlog.drain(..).filter(|t| player.is_liked(&t.id)).collect();
    let req = Request::new(api, "Likes".into(), Naming::Plain, tracks, true);
    let quality = state.quality;
    begin(state, req, quality);
}

pub fn enqueue(req: Request, quality: usize) {
    let state = STATE.lock().unwrap();
    if state.active.is_some() {
        drop(state);
        toast("Скачивание уже идёт");
        return;
    }
    begin(state, req, quality);
}

fn begin(mut state: std::sync::MutexGuard<'_, State>, req: Request, quality: usize) {
    let total = req.tracks.len();
    if total == 0 || quality >= PROFILES.len() { return; }
    let generation = state.generation;
    let stop = Arc::new(AtomicBool::new(false));
    state.active = Some(stop.clone());

    drop(state);
    event("Загрузки", PROFILES[quality]);
    report(generation, true, 0, total, format!("Проверяем файлы · {total}"));
    toast(format!("Скачиваем {}", crate::pages::tracks_word(total as u64)));
    let worker = std::thread::Builder::new().name("music-download".into()).spawn(move || {
        let result = run(&req, quality, generation, &stop);
        finish(generation, total, result);
    });
    if worker.is_err() {
        finish(generation, total, (0, "Не удалось запустить очередь".into()));
    }
}

fn report(generation: u64, active: bool, done: usize, total: usize, text: String) {
    let mut state = STATE.lock().unwrap();
    if !active { state.active = None; }
    if state.generation != generation { return; }
    if !active { toast(text.clone()); }
    state.progress = Some(Progress { active, fraction: done as f32 / total.max(1) as f32, text });
    drop(state);
    progress_changed(!active);
}

fn finish(generation: u64, total: usize, (done, text): (usize, String)) {
    event("Загрузки", "Очередь завершена");
    report(generation, false, done, total, text);
    pump();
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
    fn open(music: &Path, relative: &Path, req: &Request) -> Self {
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
        let mut names = HashSet::new();
        let mut collisions = HashSet::new();
        for t in &req.tracks {
            let stem = track_file_stem(t, req.naming).to_lowercase();
            if !names.insert(stem.clone()) { collisions.insert(stem); }
        }
        let mut existing = HashSet::new();
        let mut subfolders: HashMap<String, HashSet<String>> = HashMap::new();
        if let Some(paths) = relative.to_str().and_then(|path| sys::saved_audio(path).ok()) {
            for path in paths.lines() {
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
        if self.subfolders.get(&id).is_some_and(|files| is_saved_in(files, t, naming))
            || (sub.is_dir() && saved_already(&sub, t, naming)) { return None; }
        let needs_id = !t.version.is_empty() || self.collisions.contains(&stem);
        if is_saved_in(&self.existing, t, naming) {
            return match self.owners.get(&stem) {
                Some(id) if *id == safe_id(&t.id) => None,
                Some(_) => Some(sub),
                None if needs_id => Some(sub),
                None => None, // Непустой файл прежней версии без индекса.
            };
        }
        Some(if needs_id { sub } else { self.root.clone() })
    }

    fn record(&mut self, dir: &Path, t: &Track, naming: Naming) {
        use std::io::Write;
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

fn run(req: &Request, quality: usize, generation: u64, stop: &AtomicBool) -> (usize, String) {
    if !sys::storage_permission() { return (0, "Нет доступа к папке «Музыка»".into()); }
    let Some(music) = sys::music_dir() else { return (0, "Не нашлась папка «Музыка»".into()) };
    let relative = req.relative(quality);
    let mut library = Library::open(&music, &relative, req);
    if req.likes {
        library.existing.extend(super::catalog::old_likes(PROFILES[quality]));
    }
    // В этой папке только промежуточный файл текущей партии. Удаляем остатки после гибели процесса.
    let tmp = sys::cache_base().join("downloads").join("staging");
    if tmp.exists() && std::fs::remove_dir_all(&tmp).is_err() {
        return (0, "Не удалось очистить временные файлы загрузки".into());
    }
    let total = req.tracks.len();
    let (mut saved, mut skipped, mut failed) = (0, 0, 0);
    let mut reason = "Готово";
    let mut failed_in_row = 0;
    for (index, t) in req.tracks.iter().enumerate() {
        if stop.load(Ordering::Acquire) {
            reason = "Остановлено";
            break;
        }
        let destination = library.destination(t, req.naming);
        if let Some(dir) = &destination {
            let result = save_track_at_quality(
                &req.api, &tmp, t, req.naming, quality == 0, [0, 0, 1, 2][quality],
                concat!("YandereMusic ", env!("ANDROID_VERSION_NAME")), stop,
            ).and_then(|file| {
                let result = move_to(&file, &music, dir, stop);
                let _ = std::fs::remove_file(file);
                result
            });
            match result {
                Ok(path) => {
                    library.record(dir, t, req.naming);
                    super::catalog::saved(t, path);
                    event("Загрузки", "Трек сохранён");
                    saved += 1;
                    failed_in_row = 0;
                }
                Err(_) if stop.load(Ordering::Acquire) => {
                    reason = "Остановлено";
                    break;
                }
                Err(e) => {
                    failed += 1;
                    failed_in_row += 1;
                    event("Загрузки", "Не удалось сохранить трек");
                    if e.contains("os error 28") {
                        event("Загрузки", "Недостаточно места");
                        reason = "Не хватает места";
                        break;
                    }
                    if failed_in_row >= 5 {
                        event("Загрузки", "Пять ошибок подряд");
                        reason = "Проверь сеть и память";
                        break;
                    }
                }
            }
        } else {
            skipped += 1;
            failed_in_row = 0;
        }
        if destination.is_some() || index % 25 == 0 || index + 1 == total {
            report(generation, true, index + 1, total, format!("{} из {}  ·  ошибок {failed}", index + 1, total));
        }
    }
    let text = if req.likes {
        format!("{reason} · новых {saved} · было {skipped} · ошибок {failed}")
    } else if reason != "Готово" {
        format!("{reason} · сохранено {} из {total}", saved + skipped)
    } else if total == 1 {
        if failed > 0 { "Не удалось скачать трек".into() }
        else if skipped > 0 { "Трек уже сохранён".into() }
        else { "Трек сохранён в «Музыку»".into() }
    } else {
        format!("Сохранено {} из {total}, ошибок {failed}", saved + skipped)
    };
    (saved + skipped + failed, text)
}

fn check_stop(stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::Acquire) { Err(STOPPED.into()) } else { Ok(()) }
}

fn copy_checked(src: &Path, mut out: std::fs::File, stop: &AtomicBool) -> Result<(), String> {
    use std::io::{Read, Write};
    let mut input = std::fs::File::open(src).map_err(|e| e.to_string())?;
    let size = input.metadata().map_err(|e| e.to_string())?.len();
    let mut buf = vec![0; 64 * 1024];
    let mut count = 0;
    loop {
        check_stop(stop)?;
        let n = input.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 { break; }
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        count += n as u64;
    }
    if count == 0 || count != size { return Err("Неполная копия файла".into()); }
    out.sync_all().map_err(|e| e.to_string())?;
    drop(out);
    check_stop(stop)
}

/// Основной путь — незавершённая запись MediaStore. На API 26–28 создаём файл
/// исключительно через create_new, чтобы не заменить чужой файл между проверкой и записью.
pub(super) fn move_to(file: &Path, music: &Path, dir: &Path, stop: &AtomicBool) -> Result<PathBuf, String> {
    check_stop(stop)?;
    let relative = dir.strip_prefix(music).map_err(|_| "Папка находится вне Music")?;
    let name = file.file_name().and_then(|s| s.to_str()).ok_or("Пустое имя файла")?;
    if sys::publish_audio(relative.to_str().ok_or("Недопустимый путь")?, name, |out| copy_checked(file, out, stop))? {
        return Ok(relative.join(name));
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let dst = dir.join(name);
    let out = std::fs::File::create_new(&dst).map_err(|e| e.to_string())?;
    if let Err(e) = copy_checked(file, out, stop) {
        let _ = std::fs::remove_file(dst);
        return Err(e);
    }
    sys::scan_file(&dst);
    Ok(relative.join(name))
}
