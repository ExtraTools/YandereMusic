//! Сжатые оригиналы обложек. Вызывается только из рабочих потоков.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

const FRESH: Duration = Duration::from_secs(30 * 86400);
static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

// Один запрос на исходное изображение для списка, плеера и MediaSession.
type Request = Arc<OnceLock<Option<Vec<u8>>>>;

#[derive(Default)]
struct Cache {
    dir: PathBuf,
    limit: u64,
    size: u64,
    generation: u64,
    active: HashMap<PathBuf, Request>,
}

pub fn set_cache_limit(mb: u32) {
    let cache = CACHE.get_or_init(|| Mutex::new(Cache {
        dir: crate::config::cache_dir().join("covers"),
        ..Default::default()
    }));
    let mut cache = cache.lock().unwrap();
    let limit = u64::from(mb.min(512)) << 20;
    cache.limit = limit;
    cache.trim(limit);
}

pub fn usage() -> u64 {
    let Some(cache) = CACHE.get() else { return 0 };
    let mut cache = cache.lock().unwrap();
    // Система могла освободить часть кэша. При открытии настроек уточняем объём.
    let limit = cache.limit;
    cache.trim(limit);
    cache.size
}

pub fn clear_cache() -> bool {
    let Some(cache) = CACHE.get() else { return true };
    cache.lock().unwrap().trim(0)
}

pub(super) fn fetch(url: &str, download: impl FnOnce() -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let Some(cache) = CACHE.get() else { return download() };
    cached_fetch(cache, url, download)
}

fn cached_fetch(cache: &Mutex<Cache>, url: &str, download: impl FnOnce() -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let (path, generation, request) = {
        let mut c = cache.lock().unwrap();
        if c.limit == 0 {
            drop(c);
            return download();
        }
        let path = c.dir.join(URL_SAFE_NO_PAD.encode(Sha256::digest(url)));
        let request = c.active.entry(path.clone()).or_default().clone();
        (path, c.generation, request)
    };
    // Сетевой запрос не держит общую блокировку. Параллельные размеры ждут только свой URL.
    request.get_or_init(|| {
        let cached = read(&path);
        if let Some((bytes, true)) = cached {
            return Some(bytes);
        }
        // Вне сети используем и устаревшую обложку.
        let Some(bytes) = download() else {
            return cached.map(|(bytes, _)| bytes);
        };
        cache.lock().unwrap().store(&path, generation, &bytes);
        Some(bytes)
    });
    let mut c = cache.lock().unwrap();
    if c.active.get(&path).is_some_and(|other| Arc::ptr_eq(&request, other)) {
        c.active.remove(&path);
    }
    drop(c);
    // В обычном случае владелец один, сжатые данные возвращаются без копирования.
    match Arc::try_unwrap(request) {
        Ok(value) => value.into_inner().flatten(),
        Err(shared) => shared.get().cloned().flatten(),
    }
}

fn read(path: &Path) -> Option<(Vec<u8>, bool)> {
    let mut file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    let mut checksum = [0; 32];
    let len = meta.len().checked_sub(checksum.len() as u64)?;
    if !(1..=super::MAX_BYTES as u64).contains(&len) { return None; }
    let age = meta.modified().ok()?.elapsed().unwrap_or(FRESH);
    file.read_exact(&mut checksum).ok()?;
    // Размер уже известен. Одна аллокация вместо роста буфера при каждом чтении.
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(len).read_to_end(&mut bytes).ok()?;
    if bytes.len() != len as usize || Sha256::digest(&bytes)[..] != checksum {
        return None;
    }
    Some((bytes, age < FRESH))
}

impl Cache {
    fn store(&mut self, path: &Path, generation: u64, bytes: &[u8]) {
        let size = bytes.len() as u64 + 32;
        if generation != self.generation || size > self.limit { return; }
        let tmp = self.dir.join("cover.part");
        let previous = fs::metadata(path).map_or(0, |m| m.len());
        let write = || -> io::Result<()> {
            fs::create_dir_all(&self.dir)?;
            let mut file = File::create(&tmp)?;
            file.write_all(&Sha256::digest(bytes))?;
            file.write_all(bytes)?;
            drop(file);
            fs::rename(&tmp, path)
        };
        if write().is_err() {
            let _ = fs::remove_file(tmp);
            return;
        }
        self.size = self.size.saturating_sub(previous) + size;
        // Освобождаем запас за один проход, чтобы не обходить каталог на каждом промахе.
        if self.size > self.limit {
            self.trim(self.limit * 9 / 10);
        }
    }

    fn trim(&mut self, target: u64) -> bool {
        if target == 0 {
            // Запросы, начатые до очистки, не должны заполнить кэш снова.
            self.generation += 1;
            self.active.clear();
        }
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.size = 0;
                return true;
            }
            Err(_) => return false,
        };
        let mut files = Vec::new();
        let mut cleared = true;
        self.size = 0;
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() { continue; }
            let name = entry.file_name();
            if name == "cover.part" {
                let _ = fs::remove_file(entry.path());
                continue;
            }
            // Не удаляем посторонние файлы даже внутри служебного каталога.
            if !name.to_str().is_some_and(|s| s.len() == 43 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))) {
                continue;
            }
            // При полной очистке не собираем и не сортируем весь каталог.
            if target == 0 {
                if fs::remove_file(entry.path()).is_err() {
                    self.size += meta.len();
                    cleared = false;
                }
                continue;
            }
            self.size += meta.len();
            let used = meta.accessed().or_else(|_| meta.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
            files.push((used, meta.len(), name));
        }
        if self.size <= target { return cleared; }
        files.sort_unstable_by_key(|f| f.0);
        for (_, len, name) in files {
            if fs::remove_file(self.dir.join(name)).is_ok() { self.size -= len; }
            if self.size <= target { return true; }
        }
        false
    }
}

#[test]
fn persists_repairs_and_bounds_artwork() {
    let dir = std::env::temp_dir().join(format!("covers-test-{}", std::process::id()));
    let open = || Mutex::new(Cache { dir: dir.clone(), limit: 256, ..Default::default() });
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(2, 2).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let bytes = png.into_inner();
    cached_fetch(&open(), "a", || Some(bytes.clone())).unwrap();
    let cache = open();
    cache.lock().unwrap().trim(256);
    assert_eq!(cached_fetch(&cache, "a", || panic!("network hit")).unwrap(), bytes);
    let path = dir.join(URL_SAFE_NO_PAD.encode(Sha256::digest("a")));
    File::open(&path).unwrap().set_modified(SystemTime::UNIX_EPOCH).unwrap();
    assert_eq!(cached_fetch(&cache, "a", || None).unwrap(), bytes);
    fs::write(&path, b"broken").unwrap();
    assert_eq!(cached_fetch(&cache, "a", || Some(bytes.clone())).unwrap(), bytes);
    for key in ["b", "c", "d"] {
        cached_fetch(&cache, key, || Some(bytes.clone())).unwrap();
    }
    assert!(cache.lock().unwrap().size <= 256);
    cached_fetch(&cache, "pending", || {
        assert!(cache.lock().unwrap().trim(0));
        Some(bytes.clone())
    });
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    let unrelated = dir.join("notes.txt");
    fs::write(&unrelated, b"keep").unwrap();
    fs::write(&path, []).unwrap();
    assert!(read(&path).is_none());
    assert!(cache.lock().unwrap().trim(0));
    assert!(!path.exists());
    assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
    fs::remove_file(unrelated).unwrap();
    fs::remove_dir(dir).unwrap();
}


#[test]
fn single_download_per_url_even_with_different_consumers() {
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    let dir = std::env::temp_dir().join(format!("music-coalesce-{}", std::process::id()));
    let cache = Mutex::new(Cache { dir: dir.clone(), limit: 1024, ..Default::default() });
    let (entered, started) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    thread::scope(|scope| {
        let shared = &cache;
        let worker = scope.spawn(move || cached_fetch(shared, "a", || {
            entered.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
            Some(vec![1, 2, 3])
        }));
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        let other = scope.spawn(|| cached_fetch(&cache, "a", || panic!("повторный запрос")));
        assert_eq!(cached_fetch(&cache, "b", || Some(vec![4])), Some(vec![4]));
        let start = Instant::now();
        while !cache.lock().unwrap().active.values().any(|r| Arc::strong_count(r) >= 3) {
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(1));
        }
        release.send(()).unwrap();
        assert_eq!(worker.join().unwrap(), Some(vec![1, 2, 3]));
        assert_eq!(other.join().unwrap(), Some(vec![1, 2, 3]));
    });
    assert!(cache.lock().unwrap().active.is_empty());
    assert!(cache.lock().unwrap().trim(0));
    fs::remove_dir(dir).unwrap();
}
