//! Индекс читаемых загрузок. Идентификатор важнее имени, в том числе в «Моей волне».
use super::{queue::{previous_id, safe_id, PROFILES}, storage, sys};
#[path = "device.rs"]
mod device;
pub(super) use device::{device_list, open_art, record_details, DeviceList};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use yamusic_core::api::Track;
use yamusic_core::data::save::{file_name_max, track_file_stem, Naming};

struct Index {
    generation: u64,
    // Сохранение соседнего трека не отменяет чтение. Смена папки отменяет.
    root_revision: u64,
    current: Option<Arc<Catalog>>,
    partial: bool,
    device: Option<Arc<device::Files>>,
    // Галочки новых файлов видны ещё до завершения большой очереди.
    pending: HashMap<String, Vec<PathBuf>>,
}

static INDEX: std::sync::LazyLock<Mutex<Index>> = std::sync::LazyLock::new(|| {
    Mutex::new(Index { generation: 0, root_revision: 0, current: None, partial: false, device: None, pending: HashMap::new() })
});

#[derive(Default)]
struct Catalog {
    by_id: HashMap<String, Vec<PathBuf>>,
    legacy: HashMap<String, Vec<PathBuf>>,
    count: usize,
    bytes: u64,
    incomplete: bool,
}

fn priority(path: &Path) -> usize {
    PROFILES.iter().position(|q| path.iter().any(|part| part == *q)).unwrap_or(PROFILES.len())
}

fn audio_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|v| v.to_str()) else { return false };
    ["mp3", "m4a", "flac", "aac"].iter().any(|e| ext.eq_ignore_ascii_case(e))
        && path.file_stem().and_then(|v| v.to_str())
            .is_some_and(|s| !s.starts_with('.') && !s.starts_with("RS-partial-"))
}

/// Старый адаптер возвращал только путь. Новый добавляет размер из MediaStore.
pub(super) fn published_entry(line: &str) -> (u64, &str) {
    line.split_once('\t').and_then(|(size, path)| Some((size.parse().ok()?, path))).unwrap_or((0, line))
}

fn files(dir: PathBuf, base: &Path, paths: &mut HashSet<PathBuf>, bytes: &mut u64) -> bool {
    // Папка на ПК может содержать целую медиатеку. Не накапливаем в памяти
    // имена посторонних файлов и не держим открытыми все родительские каталоги.
    let mut pending = vec![dir];
    let mut complete = true;
    while let Some(dir) = pending.pop() {
        let entries = match dir.read_dir() {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => { complete = false; continue; }
        };
        for entry in entries {
            let Ok(entry) = entry else { complete = false; continue };
            let Ok(kind) = entry.file_type() else { complete = false; continue };
            if kind.is_dir() {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                    let Ok(info) = entry.metadata() else { complete = false; continue };
                    if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 { continue; }
                }
                pending.push(entry.path());
            } else if kind.is_file() && audio_file(Path::new(&entry.file_name())) {
                let path = entry.path();
                let Ok(relative) = path.strip_prefix(base) else { continue };
                // MediaStore уже проверил размер. Не делаем второй stat через FUSE.
                if paths.contains(relative) { continue; }
                match entry.metadata() {
                    Ok(m) if m.len() > 0 => {
                        paths.insert(relative.into());
                        *bytes = bytes.saturating_add(m.len());
                    }
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => complete = false,
                    _ => {}
                }
            }
        }
    }
    complete
}

fn legacy_stems(t: &Track) -> impl Iterator<Item = String> {
    [Some(track_file_stem(t, Naming::Plain)),
     t.position.map(|_| track_file_stem(t, Naming::Numbered)),
     Some(file_name_max(&format!("{} — {}", t.artists, t.title), 120))].into_iter().flatten()
}

// Имена файлов и safe_id исключают табуляцию. Для разных версий нужен точный ID.
pub fn local_key(t: &Track) -> String {
    if t.kind == "rs-local" { return format!("\tdevice\t{}", t.id); }
    let mut key = safe_id(&t.id);
    if t.version.is_empty() {
        if key.starts_with('~') {
            key.push('\t');
            key.push_str(&previous_id(&t.id));
        }
        for stem in legacy_stems(t) {
            key.push('\t');
            key.push_str(&stem.to_lowercase());
        }
    }
    key
}

// Проверка видимых строк читает только готовый снимок без обращений к MediaStore.
pub fn contains(key: &str) -> bool {
    let index = INDEX.lock().unwrap();
    if let Some(id) = key.strip_prefix("\tdevice\t") {
        return index.device.as_ref().is_some_and(|files| files.paths.contains_key(id));
    }
    let mut keys = key.split('\t');
    let id = keys.next().unwrap_or_default();
    if index.pending.contains_key(id) { return true; }
    let Some(catalog) = &index.current else { return false };
    if catalog.by_id.contains_key(id) { return true; }
    if id.starts_with('~') {
        let Some(old) = keys.next() else { return false };
        if let Some(paths) = catalog.by_id.get(old) {
            if paths.iter().filter_map(|path| path.file_stem()?.to_str())
                .any(|stem| keys.clone().any(|key| key == stem.to_lowercase())) {
                return true;
            }
        }
    }
    keys.any(|stem| catalog.legacy.contains_key(stem))
}

impl Catalog {
    fn scan(roots: &[&str]) -> Self {
        let mut index = Self::default();
        let mut paths = HashSet::new();
        let music = sys::music_dir();
        for &root in roots {
            let mut from_provider = false;
            if !index.incomplete {
                match storage::published(root) {
                    None => {}
                    Some(Ok(list)) => {
                        from_provider = true;
                        for line in list.lines() {
                            let (size, name) = published_entry(line);
                            if audio_file(Path::new(name))
                                && Path::new(name).components().all(|c| matches!(c, std::path::Component::Normal(_)))
                                && paths.insert(Path::new(root).join(name))
                            {
                                index.bytes = index.bytes.saturating_add(size);
                            }
                        }
                    }
                    // Не делаем второй запрос к недоступной службе в том же проходе.
                    Some(Err(())) => index.incomplete = true,
                }
            }
            if let Some(base) = &music {
                // При Scoped Storage прямое чтение может быть закрыто при исправном MediaStore.
                if !files(base.join(root), base, &mut paths, &mut index.bytes) && !from_provider {
                    index.incomplete = true;
                }
            }
        }
        let mut owners = HashMap::new();
        for path in paths {
            let Some(parent) = path.parent() else { continue };
            let Some(stem) = path.file_stem().and_then(|v| v.to_str()) else { continue };
            let stem = stem.to_lowercase();
            let folder = owners.entry(parent.to_owned()).or_insert_with(|| {
                let file = sys::config_base().join("download-index").join(parent).join("files.tsv");
                std::fs::read_to_string(file).unwrap_or_default().lines()
                    .filter_map(|line| line.split_once('\t'))
                    .map(|(id, name)| (name.to_owned(), id.to_owned())).collect::<HashMap<_, _>>()
            });
            let owner = folder.get(&stem).cloned().or_else(|| {
                let quality = parent.parent()?.file_name()?.to_str()?;
                if !PROFILES.contains(&quality) { return None; }
                let id = parent.file_name()?.to_str()?;
                // Подпапки с произвольным именем сами по себе не доказывают
                // совпадение ID. Принимаем только формат каталога коллизий RS.
                let internal = id.len() <= 80 && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                    || id.starts_with('~') && (3..=178).contains(&id.len())
                    && id[1..].bytes().all(|c| c.is_ascii_hexdigit() || c == b'-');
                internal.then(|| id.to_owned())
            });
            index.count += 1;
            if let Some(id) = owner {
                index.by_id.entry(id).or_default().push(path);
            } else {
                index.legacy.entry(stem).or_default().push(path);
            }
        }
        index
    }

    fn candidates(&self, t: &Track, id: &str, mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
        if let Some(known) = self.by_id.get(id) {
            paths.extend_from_slice(known);
        }
        if id.starts_with('~') && t.version.is_empty() && paths.is_empty() {
            if let Some(known) = self.by_id.get(&previous_id(&t.id)) {
                paths.extend(known.iter().filter(|path| {
                    let Some(stem) = path.file_stem().and_then(|v| v.to_str()) else { return false };
                    legacy_stems(t).any(|s| s.to_lowercase() == stem.to_lowercase())
                }).cloned());
            }
        }
        // В старых именах отсутствует версия. Для ремиксов и live нужен точный ID.
        let rank = |path: &PathBuf| (priority(path), path.extension().is_none_or(|ext| ext != "flac"), path.clone());
        paths.sort_by_cached_key(rank);
        // Старые копии проверяем после всех точных, даже если индекс устарел.
        if t.version.is_empty() {
            let exact = paths.len();
            for stem in legacy_stems(t) {
                if let Some(matches) = self.legacy.get(&stem.to_lowercase()) {
                    paths.extend_from_slice(matches);
                }
            }
            paths[exact..].sort_by_cached_key(rank);
        }
        paths.dedup();
        paths
    }
}

// Пока MediaStore и файловая система заняты, плеер читает предыдущий снимок.
// Новая загрузка или более свежий запрос отменяют публикацию старого снимка.
fn snapshot(force: bool) -> (Arc<Catalog>, bool) {
    // Только первый запуск может потребовать ожидания общего индекса. Повторный
    // сканер не начинает ещё один обход, пока первый читает MediaStore.
    static SCANNER: Mutex<()> = Mutex::new(());
    // Чтение фильтра не должно ждать медленный повторный обход MediaStore.
    let cached = || {
        let index = INDEX.lock().unwrap();
        index.current.as_ref().map(|c| (c.clone(), !index.partial))
    };
    if !force {
        if let Some(list) = cached() { return list; }
    }
    let _scan = SCANNER.lock().unwrap();
    let (generation, root) = {
        let index = INDEX.lock().unwrap();
        if !force {
            if let Some(current) = &index.current {
                return (Arc::clone(current), !index.partial);
            }
        }
        (index.generation, index.root_revision)
    };
    let started = std::time::Instant::now();
    let catalog = Arc::new(Catalog::scan(storage::ROOTS));
    let metrics = [
        ("Файлов", catalog.count as u64), ("Байт", catalog.bytes),
        ("Время мс", started.elapsed().as_millis() as u64), ("По запросу", force as u64),
    ];
    if catalog.incomplete {
        yamusic_core::diagnostics::warn("Индекс", "Часть папок недоступна", &metrics);
    } else {
        yamusic_core::diagnostics::detail("Индекс", "Сканирование завершено", &metrics);
    }
    let mut index = INDEX.lock().unwrap();
    if index.root_revision != root {
        return (index.current.clone().unwrap_or_default(), false);
    }
    let saved_during_scan = index.generation != generation;
    // Первый снимок можно показать вместе с pending даже при работающей очереди.
    // При сбое MediaStore сохраняем прежние пути и помечаем список как неполный.
    if catalog.incomplete || saved_during_scan {
        index.partial |= catalog.incomplete;
        if let Some(current) = &index.current {
            return (Arc::clone(current), !index.partial);
        }
    } else {
        index.pending.clear();
    }
    index.partial = catalog.incomplete;
    let previous = index.current.replace(Arc::clone(&catalog));
    drop(index);
    drop(previous);
    let complete = !catalog.incomplete;
    (catalog, complete)
}

pub fn refresh() -> (usize, bool) {
    let (catalog, complete) = snapshot(true);
    (catalog.count, complete)
}

/// В старых папках профиль иногда отсутствует. Для «Мне нравится» учитываем
/// такие файлы отдельно, сохраняя возможность явно скачать трек в другом качестве.
pub(super) fn old_likes(profile: &str) -> HashSet<String> {
    Catalog::scan(&storage::ROOTS[1..]).legacy.into_iter()
        .filter(|(_, paths)| paths.iter().any(|path| {
            let quality = priority(path);
            quality == PROFILES.len() || PROFILES[quality] == profile
        }))
        .map(|(stem, _)| stem)
        .collect()
}

/// Сброс после выбора другого корня. Старый скан не опубликует свой результат.
#[cfg(not(target_os = "android"))]
pub(super) fn change_root(set: impl FnOnce()) {
    let mut index = INDEX.lock().unwrap();
    set();
    index.root_revision = index.root_revision.wrapping_add(1);
    index.generation = index.generation.wrapping_add(1);
    index.partial = false;
    let previous = (index.current.take(), index.device.take(), std::mem::take(&mut index.pending));
    drop(index);
    drop(previous);
}

pub(super) fn root_revision() -> u64 {
    if cfg!(target_os = "android") { return 0; }
    INDEX.lock().unwrap().root_revision
}

pub fn generation() -> u64 {
    INDEX.lock().unwrap().generation
}

pub fn saved(t: &Track, path: PathBuf) {
    let mut index = INDEX.lock().unwrap();
    index.generation = index.generation.wrapping_add(1);
    index.pending.entry(safe_id(&t.id)).or_default().push(path);
}

fn readable(paths: impl IntoIterator<Item = PathBuf>, root: u64) -> impl Iterator<Item = (std::fs::File, String)> {
    paths.into_iter().filter_map(move |path| {
        // Путь относительный. Нельзя применить старый индекс к одноимённому файлу
        // в новой папке. Во время открытия файла не держим блокировку индекса.
        if root_revision() != root { return None; }
        let file = storage::open(&path).filter(|f| f.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))?;
        if root_revision() != root { return None; }
        let format = path.extension()?.to_str()?.to_uppercase();
        Some((file, format!("Локально · {format}")))
    })
}

pub fn open(t: &Track) -> Box<dyn Iterator<Item = (std::fs::File, String)>> {
    if t.kind == "rs-local" {
        return device::open_track(t);
    }
    let id = safe_id(&t.id);
    // Опубликованный путь известен очереди. Для нового трека не сканируем всю медиатеку.
    let (current, pending, root) = {
        let index = INDEX.lock().unwrap();
        (index.current.clone(), index.pending.get(&id).cloned().unwrap_or_default(), index.root_revision)
    };
    if current.is_none() && !pending.is_empty() {
        // Первый обход ещё не завершён, но только что записанный трек уже доступен.
        // Если его успели удалить или декодер его отклонил, проверим другие копии.
        let direct = Catalog::default().candidates(t, &id, pending);
        let first = readable(direct.clone(), root);
        let track = t.clone();
        let rest = std::iter::once_with(move || {
            if root_revision() != root { return Vec::new(); }
            let mut paths = snapshot(false).0.candidates(&track, &id, Vec::new());
            paths.retain(|p| !direct.contains(p));
            paths
        });
        return Box::new(first.chain(readable(rest.flatten(), root)));
    }
    let current = current.unwrap_or_else(|| snapshot(false).0);
    Box::new(readable(current.candidates(t, &id, pending), root))
}
