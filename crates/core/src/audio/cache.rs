//! Кэш потокового звука. Отдельная папка в cacheDir, не медиатека и не загрузки.
//! Все операции с диском выполняются в потоках настроек или загрузки аудио.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

const MAX_AGE: Duration = Duration::from_secs(7 * 86400);
const MAX_TRACK: u64 = 128 << 20;
const RESERVE: u64 = 256 << 20;
static STORE: OnceLock<Arc<Store>> = OnceLock::new();
static SERIAL: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Index {
    files: HashMap<String, Item>,
    size: u64,
    limit: u64,
}

struct Item {
    path: PathBuf,
    size: u64,
    used: SystemTime,
}

struct Store {
    dir: PathBuf,
    index: Mutex<Index>,
    generation: AtomicU64,
}

fn expired(used: SystemTime) -> bool {
    used.elapsed().is_ok_and(|age| age > MAX_AGE)
}

#[cfg(target_os = "android")]
fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // Путь живёт до конца вызова, структура заполнена только при коде возврата 0.
    let info = unsafe {
        if libc::statvfs(path.as_ptr(), info.as_mut_ptr()) != 0 {
            return None;
        }
        info.assume_init()
    };
    Some(info.f_bavail.saturating_mul(info.f_frsize as u64))
}

#[cfg(not(target_os = "android"))]
fn free_bytes(_: &Path) -> Option<u64> {
    None
}

impl Index {
    fn remove(&mut self, key: &str) -> bool {
        let Some(item) = self.files.get(key) else {
            return true;
        };
        if let Err(e) = fs::remove_file(&item.path) {
            if e.kind() != io::ErrorKind::NotFound {
                return false;
            }
        }
        self.size = self.size.saturating_sub(item.size);
        self.files.remove(key);
        true
    }

    fn trim(&mut self, target: u64) -> bool {
        if self.size <= target {
            return true;
        }
        let mut order: Vec<_> = self
            .files
            .iter()
            .map(|(key, item)| (item.used, key.clone()))
            .collect();
        order.sort_unstable();
        for (_, key) in order {
            self.remove(&key);
            if self.size <= target {
                return true;
            }
        }
        false
    }

    fn reserve(&mut self, free: Option<u64>, incoming: u64) -> bool {
        let Some(free) = free else { return true };
        let need = (RESERVE + incoming).saturating_sub(free);
        let enough = self.size >= need;
        self.trim(self.size.saturating_sub(need)) && enough
    }
}

impl Store {
    fn open(dir: PathBuf) -> Self {
        let mut index = Index::default();
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                // Файлы .part принадлежат предыдущему процессу. Активные создаются после open.
                if name.starts_with("stream-") && name.ends_with(".part") {
                    let _ = fs::remove_file(&path);
                    continue;
                }
                let Some((key, len)) = name.strip_suffix(".audio").and_then(|s| s.split_once('.'))
                else {
                    continue;
                };
                if key.len() != 43
                    || !key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                {
                    continue;
                }
                let Ok(meta) = path.symlink_metadata() else {
                    continue;
                };
                let used = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                if !meta.is_file()
                    || !(1..=MAX_TRACK).contains(&meta.len())
                    || len.parse::<u64>() != Ok(meta.len())
                    || expired(used)
                {
                    let _ = fs::remove_file(&path);
                    continue;
                }
                let key = key.to_owned();
                if index.files.get(&key).is_some_and(|item| item.used >= used) {
                    let _ = fs::remove_file(&path);
                    continue;
                }
                if index.remove(&key) {
                    index.size += meta.len();
                    index.files.insert(
                        key,
                        Item {
                            path,
                            size: meta.len(),
                            used,
                        },
                    );
                }
            }
        }
        Self {
            dir,
            index: Mutex::new(index),
            generation: AtomicU64::default(),
        }
    }

    fn configure(&self, limit: u64) {
        let mut index = self.index.lock().unwrap();
        index.limit = limit;
        if limit == 0 {
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
        index.trim(limit);
        index.reserve(free_bytes(&self.dir), 0);
    }

    fn clear(&self) -> bool {
        let mut index = self.index.lock().unwrap();
        self.generation.fetch_add(1, Ordering::AcqRel);
        index.trim(0)
    }

    fn entry(self: &Arc<Self>, uid: &str, id: &str, quality: u8, variant: &str) -> Option<Entry> {
        if uid.is_empty() || id.is_empty() || variant.is_empty() {
            return None;
        }
        let index = self.index.lock().unwrap();
        if index.limit == 0 {
            return None;
        }
        let generation = self.generation.load(Ordering::Acquire);
        drop(index);
        let mut digest = Sha256::new();
        for field in [
            uid.as_bytes(),
            id.as_bytes(),
            &[quality],
            variant.as_bytes(),
        ] {
            digest.update((field.len() as u64).to_le_bytes());
            digest.update(field);
        }
        let key = URL_SAFE_NO_PAD.encode(digest.finalize());
        Some(Entry {
            store: self.clone(),
            key,
            generation,
        })
    }
}

pub fn set_limit(mb: u32) {
    STORE
        .get_or_init(|| Arc::new(Store::open(crate::config::cache_dir().join("audio-v1"))))
        .configure(u64::from(mb.min(2048)) << 20);
}

pub fn clear() -> bool {
    STORE.get().is_none_or(|store| store.clear())
}

pub fn usage() -> (u64, usize) {
    let Some(store) = STORE.get() else {
        return (0, 0);
    };
    let mut index = store.index.lock().unwrap();
    // Android может удалить часть кэша в любой момент. Сверяем размер при входе в настройки.
    let missing: Vec<_> = index
        .files
        .iter()
        .filter(|(_, item)| {
            expired(item.used) || !fs::metadata(&item.path).is_ok_and(|m| m.len() == item.size)
        })
        .map(|(key, _)| key.clone())
        .collect();
    for key in missing {
        index.remove(&key);
    }
    (index.size, index.files.len())
}

/// Снимок до запроса к сервису. После очистки даже запоздавший ответ не вернёт старый трек.
#[derive(Default)]
pub(crate) struct Scope {
    owner: Option<(Arc<Store>, String, u64)>,
}

impl Scope {
    #[cfg(test)]
    pub(crate) fn for_test(path: PathBuf, uid: &str) -> Self {
        let store = Arc::new(Store::open(path));
        store.configure(MAX_TRACK);
        Self {
            owner: Some((store, uid.to_owned(), 0)),
        }
    }

    pub fn new(uid: &str, plus: bool) -> Self {
        let owner = STORE
            .get()
            .filter(|_| plus && !uid.is_empty())
            .map(|store| {
                (
                    store.clone(),
                    uid.to_owned(),
                    store.generation.load(Ordering::Acquire),
                )
            });
        Self { owner }
    }

    pub fn entry(&self, id: &str, quality: u8, variant: &str) -> Option<Entry> {
        let (store, uid, generation) = self.owner.as_ref()?;
        store
            .entry(uid, id, quality, variant)
            .filter(|e| e.generation == *generation)
    }
}

pub(crate) struct Entry {
    store: Arc<Store>,
    key: String,
    generation: u64,
}

impl Entry {
    pub fn read(&self) -> Option<File> {
        let mut index = self.store.index.lock().unwrap();
        if self.generation != self.store.generation.load(Ordering::Acquire) || index.limit == 0 {
            return None;
        }
        let item = index.files.get_mut(&self.key)?;
        let file = File::open(&item.path)
            .ok()
            .filter(|f| f.metadata().is_ok_and(|m| m.len() == item.size));
        if file.is_none() || expired(item.used) {
            index.remove(&self.key);
            return None;
        }
        let file = file?;
        let now = SystemTime::now();
        // В памяти LRU точный. На диске не обновляем время при каждом повторе трека.
        if item
            .used
            .elapsed()
            .is_ok_and(|age| age >= Duration::from_secs(60))
        {
            let _ = file.set_modified(now);
        }
        item.used = now;
        crate::diagnostics::event("Кэш", "Трек прочитан");
        Some(file)
    }

    pub fn discard(&self) {
        let mut index = self.store.index.lock().unwrap();
        if self.store.generation.load(Ordering::Acquire) == self.generation {
            index.remove(&self.key);
        }
    }

    pub fn begin(self, len: u64) -> Option<(File, Pending)> {
        if !(1..=MAX_TRACK).contains(&len) {
            return None;
        }
        fs::create_dir_all(&self.store.dir).ok()?;
        let mut index = self.store.index.lock().unwrap();
        if self.generation != self.store.generation.load(Ordering::Acquire)
            || len > index.limit
            || !index.reserve(free_bytes(&self.store.dir), len)
        {
            return None;
        }
        drop(index);
        let path = self.store.dir.join(format!(
            "stream-{}.part",
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .ok()?;
        Some((
            file,
            Pending {
                entry: self,
                path,
                len,
            },
        ))
    }
}

/// Один и тот же файл сначала служит буфером плеера, потом атомарно становится кэшем.
pub(crate) struct Pending {
    entry: Entry,
    path: PathBuf,
    len: u64,
}

impl Pending {
    pub fn commit(self) {
        let entry = &self.entry;
        let mut index = entry.store.index.lock().unwrap();
        if entry.generation != entry.store.generation.load(Ordering::Acquire)
            || self.len > index.limit
            || !self.path.metadata().is_ok_and(|m| m.len() == self.len)
            || !index.reserve(free_bytes(&entry.store.dir), 0)
        {
            return;
        }
        let path = entry
            .store
            .dir
            .join(format!("{}.{}.audio", entry.key, self.len));
        let target = index.limit - self.len;
        if !index.remove(&entry.key)
            || !index.trim(target)
            || fs::rename(&self.path, &path).is_err()
        {
            return;
        }
        crate::diagnostics::event("Кэш", "Трек записан");
        index.size += self.len;
        index.files.insert(
            entry.key.clone(),
            Item {
                path,
                size: self.len,
                used: SystemTime::now(),
            },
        );
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    struct Sandbox(PathBuf);
    impl Sandbox {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "music-cache-{}-{}",
                std::process::id(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn open(&self, bytes: u64) -> Arc<Store> {
            let store = Arc::new(Store::open(self.0.clone()));
            store.configure(bytes);
            store
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn key(store: &Arc<Store>, track: &str) -> Entry {
        store.entry("account", track, 0, "flac").unwrap()
    }

    fn write(store: &Arc<Store>, track: &str, data: &[u8]) -> Pending {
        let (mut file, pending) = key(store, track).begin(data.len() as u64).unwrap();
        file.write_all(data).unwrap();
        pending
    }

    #[test]
    fn survives_restart_without_crossing_accounts_or_quality() {
        let dir = Sandbox::new();
        let store = dir.open(100);
        write(&store, "1", b"song").commit();
        let store = dir.open(100);
        let mut bytes = Vec::new();
        key(&store, "1")
            .read()
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(bytes, b"song");
        for (uid, id, quality, variant) in [
            ("other", "1", 0, "flac"),
            ("account", "1", 1, "flac"),
            ("account", "1", 0, "mp3"),
            ("account", "2", 0, "flac"),
        ] {
            assert!(store
                .entry(uid, id, quality, variant)
                .unwrap()
                .read()
                .is_none());
        }
        assert!(store.entry("", "1", 0, "flac").is_none());
    }

    #[test]
    fn rejects_incomplete_and_abandoned_files_and_preserves_playing_fd() {
        let dir = Sandbox::new();
        let store = dir.open(100);
        let (writer, short) = key(&store, "short").begin(4).unwrap();
        short.commit();
        assert!(key(&store, "short").read().is_none());
        // Windows может оставить имя удалённого .part до закрытия последнего дескриптора.
        drop(writer);
        drop(write(&store, "aborted", b"song"));
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
        write(&store, "a", b"song").commit();
        let mut playing = key(&store, "a").read().unwrap();
        let late = write(&store, "b", b"song");
        let external = dir.0.join("keep.mp3");
        fs::write(&external, b"user").unwrap();
        assert!(store.clear());
        late.commit();
        assert!(key(&store, "b").read().is_none());
        let mut data = Vec::new();
        playing.read_to_end(&mut data).unwrap();
        assert_eq!(data, b"song");
        assert_eq!(fs::read(external).unwrap(), b"user");
        assert_eq!(store.index.lock().unwrap().size, 0);
    }

    #[test]
    fn lru_respects_limits_and_reserve() {
        let dir = Sandbox::new();
        let store = dir.open(8);
        for id in ["a", "b"] {
            write(&store, id, b"song").commit();
        }
        let name = key(&store, "b").key;
        store
            .index
            .lock()
            .unwrap()
            .files
            .get_mut(&name)
            .unwrap()
            .used = SystemTime::now() - Duration::from_secs(30);
        assert!(key(&store, "a").read().is_some());
        write(&store, "c", b"song").commit();
        assert!(key(&store, "b").read().is_none());
        assert!(key(&store, "a").read().is_some());
        assert!(key(&store, "c").begin(9).is_none());
        assert!(key(&store, "c").begin(MAX_TRACK + 1).is_none());
        assert_eq!(store.index.lock().unwrap().size, 8);
        store.configure(4);
        assert!(store.index.lock().unwrap().size <= 4);
        assert!(!store.index.lock().unwrap().reserve(Some(1), 0));
        assert_eq!(store.index.lock().unwrap().size, 0);
        let pending = write(&store, "d", b"song");
        store.configure(0);
        pending.commit();
        assert!(store.entry("account", "d", 0, "flac").is_none());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
    }

    #[test]
    fn logout_invalidates_an_inflight_access_check() {
        let dir = Sandbox::new();
        let store = dir.open(100);
        let scope = Scope {
            owner: Some((store.clone(), "account".to_owned(), 0)),
        };
        let request = scope.entry("1", 0, "flac").unwrap();
        let written = write(&store, "1", b"song");
        assert!(store.clear());
        store.configure(100);
        written.commit();
        assert!(scope.entry("1", 0, "flac").is_none());
        assert!(request.begin(4).is_none());
        assert!(key(&store, "1").read().is_none());
        assert!(Scope::new("account", false).entry("1", 0, "flac").is_none());
    }

    #[test]
    fn handles_eviction_truncation_and_stale_parts() {
        let dir = Sandbox::new();
        let store = dir.open(100);
        for id in ["a", "b", "c"] {
            write(&store, id, b"song").commit();
        }
        let path = |id| {
            let name = key(&store, id).key;
            store.index.lock().unwrap().files[&name].path.clone()
        };
        fs::remove_file(path("a")).unwrap();
        assert!(key(&store, "a").read().is_none());
        fs::write(path("b"), b"x").unwrap();
        File::open(path("c"))
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        fs::write(dir.0.join("stream-09.part"), b"cut").unwrap();
        assert_eq!(dir.open(100).index.lock().unwrap().size, 0);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
    }
}
