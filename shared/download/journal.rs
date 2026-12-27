//! Журнал в закрытом каталоге приложения. Первая строка — снимок, затем
//! только номер обработанного трека и результат. Полный список не пишем
//! заново после каждого файла. Все операции идут через один поток настроек.

use super::queue::{self, Request, PROFILES};
use super::{sys, toast};
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use yamusic_core::api::Track;
use yamusic_core::data::save::{track_file_stem, Naming};

const LIMIT: u64 = 32 << 20;
const MAX_TRACKS: usize = 32_000;

#[derive(Serialize, Deserialize)]
pub(crate) struct Batch {
    pub folder: PathBuf,
    pub numbered: bool,
    pub likes: bool,
    pub quality: usize,
    pub tracks: Vec<Track>,
    // После разделения одноимённые треки всё равно должны попасть в разные папки.
    separate: HashSet<String>,
}

impl Batch {
    pub fn from_request(req: Request, quality: usize) -> Self {
        Self {
            folder: req.folder, numbered: req.naming == Naming::Numbered, likes: req.likes,
            quality, tracks: req.tracks, separate: HashSet::new(),
        }
    }

    pub fn naming(&self) -> Naming {
        if self.numbered { Naming::Numbered } else { Naming::Plain }
    }

    pub fn relative(&self) -> PathBuf {
        Path::new(super::storage::ROOT).join(&self.folder).join(PROFILES[self.quality])
    }

    fn valid(&self) -> bool {
        let Some(folder) = self.folder.to_str() else { return false };
        let path_ok = matches!(folder, "Likes" | "Tracks") || folder.split_once('/').is_some_and(|(category, id)| {
            matches!(category, "Albums" | "Playlists") && !id.is_empty() && id.len() <= 180
                && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'~' | b'-'))
        });
        path_ok && self.likes == (folder == "Likes") && self.quality < PROFILES.len()
            && !self.tracks.is_empty() && self.tracks.iter().all(|t| !t.id.is_empty())
    }

    pub fn collisions(&self) -> HashSet<String> {
        let mut names = HashSet::new();
        let mut collisions = self.separate.clone();
        for t in &self.tracks {
            let stem = track_file_stem(t, self.naming()).to_lowercase();
            if !names.insert(stem.clone()) { collisions.insert(stem); }
        }
        collisions
    }

    fn subset(&self, tracks: Vec<Track>, collisions: &HashSet<String>) -> Arc<Self> {
        let separate = tracks.iter().filter_map(|t| {
            let stem = track_file_stem(t, self.naming()).to_lowercase();
            collisions.contains(&stem).then_some(stem)
        }).collect();
        Arc::new(Self {
            folder: self.folder.clone(), numbered: self.numbered, likes: self.likes,
            quality: self.quality, tracks, separate,
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Live {
    pub batch: Arc<Batch>,
    pub done: usize,
    pub errors: Vec<usize>,
}

impl Live {
    fn valid(&self) -> bool {
        self.done <= self.batch.tracks.len()
            && self.errors.iter().all(|&i| i < self.done)
            && self.errors.windows(2).all(|p| p[0] < p[1])
    }

    fn advance(&mut self, done: usize, failed: bool) -> bool {
        if done <= self.done || done > self.batch.tracks.len() { return false; }
        if failed { self.errors.push(done - 1); }
        self.done = done;
        true
    }

    /// Разбор больших списков только на рабочем потоке, без блокировки интерфейса.
    pub fn split(&self) -> Remaining {
        let mut rest = Remaining::default();
        if self.done == 0 {
            rest.pending = Some(self.batch.clone());
        } else if self.done < self.batch.tracks.len() || !self.errors.is_empty() {
            let collisions = self.batch.collisions();
            if self.done < self.batch.tracks.len() {
                rest.pending = Some(self.batch.subset(self.batch.tracks[self.done..].to_vec(), &collisions));
            }
            if !self.errors.is_empty() {
                let failed = self.errors.iter().map(|&i| self.batch.tracks[i].clone()).collect();
                rest.failed = Some(self.batch.subset(failed, &collisions));
            }
        }
        rest
    }
}

#[derive(Default)]
pub(crate) struct Remaining {
    pub pending: Option<Arc<Batch>>,
    pub failed: Option<Arc<Batch>>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Book {
    pub owner: Option<String>,
    pub live: Option<Live>,
    pub pending: VecDeque<Arc<Batch>>,
    pub failed: VecDeque<Arc<Batch>>,
    pub backlog: VecDeque<Arc<Track>>,
}

impl Book {
    pub const EMPTY: Self = Self {
        owner: None, live: None, pending: VecDeque::new(), failed: VecDeque::new(), backlog: VecDeque::new(),
    };

    pub fn empty(&self) -> bool {
        self.live.is_none() && self.backlog.is_empty() && self.pending.is_empty() && self.failed.is_empty()
    }

    /// Новый ручной запрос заменяет только те же треки в той же папке
    /// и качестве. Другие загрузки, включая одноимённые, сохраняются.
    pub fn replace_overlaps(&mut self, batch: &mut Batch) {
        let same = |b: &Batch| b.folder == batch.folder && b.quality == batch.quality && b.numbered == batch.numbered;
        if !self.pending.iter().chain(&self.failed).any(|b| same(b)) { return; }
        let ids: HashSet<_> = batch.tracks.iter().map(|t| t.id.as_str()).collect();
        for groups in [&mut self.pending, &mut self.failed] {
            groups.retain_mut(|other| {
                if !same(other) || !other.tracks.iter().any(|t| ids.contains(t.id.as_str())) { return true; }
                let collisions = other.collisions();
                batch.separate.extend(collisions.iter().cloned());
                let left: Vec<_> = other.tracks.iter().filter(|t| !ids.contains(t.id.as_str())).cloned().collect();
                if left.is_empty() { return false; }
                *other = other.subset(left, &collisions);
                true
            });
        }
    }

    pub fn keep(&mut self, rest: Remaining) {
        self.live = None;
        if let Some(batch) = rest.pending { self.pending.push_front(batch); }
        if let Some(batch) = rest.failed { self.failed.push_back(batch); }
    }

    fn valid(&self) -> bool {
        let batches = self.pending.iter().chain(&self.failed).chain(self.live.iter().map(|s| &s.batch));
        let mut count = self.backlog.len();
        for batch in batches {
            count += batch.tracks.len();
            if !batch.valid() { return false; }
        }
        count <= MAX_TRACKS && self.live.as_ref().is_none_or(Live::valid)
            && self.backlog.iter().all(|t| !t.id.is_empty())
    }

    pub fn step(&mut self, done: usize, errors: usize) {
        let Some(live) = &mut self.live else { return };
        let failed = errors > live.errors.len();
        if live.advance(done, failed) && self.owner.is_some() {
            super::post_disk(Disk::Step { done, failed });
        }
    }

    pub fn save(&self) {
        if self.owner.is_some() {
            super::post_disk(if self.empty() { Disk::Clear } else { Disk::Save(Box::new(self.clone()), None) });
        }
    }

    /// Только рабочий поток ждёт первой записи перед сетевым запросом.
    /// На втором и последующих треках прогресс пишется асинхронно.
    pub fn checkpoint(&self) -> Option<mpsc::Receiver<()>> {
        self.owner.as_ref()?;
        let (tx, rx) = mpsc::channel();
        super::post_disk(Disk::Save(Box::new(self.clone()), Some(tx)));
        Some(rx)
    }
}

fn file() -> PathBuf {
    sys::config_base().join("download-queue-v1.jsonl")
}

fn load(path: &Path, owner: &str) -> io::Result<Option<Book>> {
    let source = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    BufReader::new(source).take(LIMIT + 1).read_to_end(&mut bytes)?;
    let bad = || io::Error::from(io::ErrorKind::InvalidData);
    if bytes.len() as u64 > LIMIT { return Err(bad()); }
    // Последняя незавершённая строка после гибели процесса безопасно отбрасывается.
    // При повторной проверке MediaStore уже готовый файл будет пропущен.
    let end = bytes.iter().rposition(|&b| b == b'\n').ok_or_else(bad)?;
    let mut lines = bytes[..end].split(|&b| b == b'\n');
    let mut book: Book = serde_json::from_slice(lines.next().ok_or_else(bad)?).map_err(|_| bad())?;
    if book.owner.as_deref() != Some(owner) { return Ok(None); }
    if !book.valid() { return Err(bad()); }
    for line in lines {
        let (mark, number) = line.split_first().ok_or_else(bad)?;
        let done = std::str::from_utf8(number).ok().and_then(|n| n.parse().ok()).ok_or_else(bad)?;
        if !matches!(mark, b'+' | b'!') || !book.live.as_mut().is_some_and(|s| s.advance(done, *mark == b'!')) {
            return Err(bad());
        }
    }
    if let Some(live) = book.live.take() { book.keep(live.split()); }
    Ok(Some(book))
}

fn save(path: &Path, book: &Book) -> io::Result<()> {
    if !book.valid() { return Err(io::ErrorKind::InvalidData.into()); }
    if let Some(dir) = path.parent() { fs::create_dir_all(dir)?; }
    let tmp = path.with_extension("tmp");
    let mut out = BufWriter::with_capacity(64 * 1024, File::create(&tmp)?);
    serde_json::to_writer(&mut out, book)?;
    out.write_all(b"\n")?;
    out.flush()?;
    // Резерв под короткие строки прогресса.
    if out.get_ref().metadata()?.len() > LIMIT - (MAX_TRACKS * 8) as u64 {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    out.get_ref().sync_all()?;
    fs::rename(tmp, path)
}

pub(crate) enum Disk {
    Restore { owner: String, generation: u64 },
    Save(Box<Book>, Option<mpsc::Sender<()>>),
    Step { done: usize, failed: bool },
    Clear,
}

impl Disk {
    pub(crate) fn run(self) {
        // Все задачи выполняет один поток. При неполной записи не дописываем
        // строки к повреждённому хвосту либо снимку предыдущей очереди.
        thread_local! { static APPEND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        let path = file();
        let clear = || {
            let _ = fs::remove_file(path.with_extension("tmp"));
            match fs::remove_file(&path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                other => other,
            }
        };
        let result = match self {
            Self::Restore { owner, generation } => {
                APPEND.set(false);
                let _ = fs::remove_file(path.with_extension("tmp"));
                let book = match load(&path, &owner) {
                    Ok(Some(book)) => Some(book),
                    Ok(None) => { let _ = clear(); None }
                    Err(_) => {
                        toast("Не удалось прочитать очередь. Готовая музыка сохранена");
                        None
                    }
                };
                queue::restored(generation, book);
                return;
            }
            Self::Save(book, started) => {
                let result = save(&path, &book);
                APPEND.set(result.is_ok() && book.live.is_some());
                // Не стираем последний целый снимок при нехватке места.
                if result.is_err() { let _ = fs::remove_file(path.with_extension("tmp")); }
                if let Some(tx) = started { let _ = tx.send(()); }
                result
            }
            Self::Step { done, failed } => {
                if !APPEND.get() { return; }
                let mark = if failed { "!" } else { "+" };
                let bytes = format!("{mark}{done}\n");
                OpenOptions::new().append(true).open(&path).and_then(|mut f| f.write_all(bytes.as_bytes()))
            }
            Self::Clear => {
                APPEND.set(false);
                clear()
            }
        };
        if result.is_err() {
            APPEND.set(false);
            toast("Не удалось записать очередь. Проверь свободное место");
        }
    }
}
