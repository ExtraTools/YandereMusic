//! Сжатые оригиналы обложек. Вызывается только из рабочих потоков.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

const FRESH: Duration = Duration::from_secs(30 * 86400);
static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

#[derive(Default)]
struct Cache {
    dir: PathBuf,
    limit: u64,
    size: u64,
    generation: u64,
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

pub fn clear_cache() -> bool {
    let Some(cache) = CACHE.get() else { return true };
    cache.lock().unwrap().trim(0)
}

pub(super) fn fetch(url: &str, download: impl FnOnce() -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let Some(cache) = CACHE.get() else { return download() };
    cached_fetch(cache, url, download)
}

fn cached_fetch(cache: &Mutex<Cache>, url: &str, download: impl FnOnce() -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let (path, generation) = {
        let c = cache.lock().unwrap();
        if c.limit == 0 {
            drop(c);
            return download();
        }
        (c.dir.join(URL_SAFE_NO_PAD.encode(Sha256::digest(url))), c.generation)
    };
    let cached = read(&path);
    if let Some((bytes, true)) = cached {
        return Some(bytes);
    }
    // Не держим блокировку на время запроса. Офлайн используем и старую обложку.
    let Some(bytes) = download() else {
        return cached.map(|(bytes, _)| bytes);
    };
    cache.lock().unwrap().store(&path, generation, &bytes);
    Some(bytes)
}

fn read(path: &Path) -> Option<(Vec<u8>, bool)> {
    let mut file = File::open(path).ok()?;
    let age = file.metadata().ok()?.modified().ok()?.elapsed().unwrap_or(FRESH);
    let mut checksum = [0; 32];
    file.read_exact(&mut checksum).ok()?;
    let mut bytes = Vec::new();
    file.take(super::MAX_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() || bytes.len() > super::MAX_BYTES || Sha256::digest(&bytes)[..] != checksum {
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
        }
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) => return e.kind() == io::ErrorKind::NotFound,
        };
        let mut files = Vec::new();
        self.size = 0;
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() { continue; }
            if entry.file_name() == "cover.part" {
                let _ = fs::remove_file(entry.path());
                continue;
            }
            self.size += meta.len();
            let used = meta.accessed().or_else(|_| meta.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
            files.push((used, meta.len(), entry.path()));
        }
        if self.size <= target { return true; }
        files.sort_unstable_by_key(|f| f.0);
        for (_, len, path) in files {
            if fs::remove_file(path).is_ok() { self.size -= len; }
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
    fs::remove_dir(dir).unwrap();
}
