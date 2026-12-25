//! Индекс читаемых загрузок. Идентификатор важнее имени, в том числе в «Моей волне».
use super::{queue::{safe_id, PROFILES}, sys};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use yamusic_core::api::Track;
use yamusic_core::data::save::{file_name_max, track_file_stem, Naming};

const ROOTS: [&str; 2] = ["YandexMusic", "Яндекс Музыка"];
struct Index {
    generation: u64,
    current: Option<Arc<Catalog>>,
    // Галочки новых файлов видны ещё до завершения большой очереди.
    pending: HashSet<String>,
}

static INDEX: std::sync::LazyLock<Mutex<Index>> = std::sync::LazyLock::new(|| {
    Mutex::new(Index { generation: 0, current: None, pending: HashSet::new() })
});

#[derive(Default)]
struct Catalog {
    by_id: HashMap<String, Vec<PathBuf>>,
    legacy: HashMap<String, Vec<PathBuf>>,
    count: usize,
}

fn priority(path: &Path) -> usize {
    PROFILES.iter().position(|q| path.iter().any(|part| part == *q)).unwrap_or(PROFILES.len())
}

fn files(dir: &Path, base: &Path, paths: &mut HashSet<PathBuf>) {
    let Ok(entries) = dir.read_dir() else { return };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let path = entry.path();
        if kind.is_dir() {
            files(&path, base, paths);
        } else if kind.is_file() && entry.metadata().is_ok_and(|m| m.len() > 0) {
            if let Ok(relative) = path.strip_prefix(base) { paths.insert(relative.into()); }
        }
    }
}

fn legacy_stems(t: &Track) -> [String; 3] {
    [track_file_stem(t, Naming::Plain), track_file_stem(t, Naming::Numbered),
     file_name_max(&format!("{} — {}", t.artists, t.title), 120)]
}

// Имена файлов и safe_id исключают табуляцию. Для разных версий нужен точный ID.
pub fn local_key(t: &Track) -> String {
    let mut key = safe_id(&t.id);
    if t.version.is_empty() {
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
    let mut keys = key.split('\t');
    let id = keys.next().unwrap_or_default();
    if index.pending.contains(id) { return true; }
    let Some(catalog) = &index.current else { return false };
    catalog.by_id.contains_key(id)
        || keys.any(|stem| catalog.legacy.contains_key(stem))
}

impl Catalog {
    fn scan(roots: &[&str]) -> Self {
        let mut index = Self::default();
        let mut paths = HashSet::new();
        for &root in roots {
            if let Some(list) = sys::saved_audio(root) {
                for name in list.lines() {
                    if !name.is_empty() && Path::new(name).components().all(|c| matches!(c, std::path::Component::Normal(_))) {
                        paths.insert(Path::new(root).join(name));
                    }
                }
            }
            if let Some(base) = sys::music_dir() {
                files(&base.join(root), &base, &mut paths);
            }
        }
        let mut owners = HashMap::new();
        for path in paths {
            let Some(parent) = path.parent() else { continue };
            let Some(stem) = path.file_stem().and_then(|v| v.to_str()) else { continue };
            let ext = path.extension().unwrap_or_default().to_ascii_lowercase();
            if !matches!(ext.to_str(), Some("mp3" | "m4a" | "flac" | "aac"))
                || stem.starts_with("RS-partial-") || stem.starts_with('.') { continue; }
            let stem = stem.to_lowercase();
            let folder = owners.entry(parent.to_owned()).or_insert_with(|| {
                let file = sys::config_base().join("download-index").join(parent).join("files.tsv");
                std::fs::read_to_string(file).unwrap_or_default().lines()
                    .filter_map(|line| line.split_once('\t'))
                    .map(|(id, name)| (name.to_owned(), id.to_owned())).collect::<HashMap<_, _>>()
            });
            let owner = folder.get(&stem).cloned().or_else(|| {
                let quality = parent.parent()?.file_name()?.to_str()?;
                PROFILES.contains(&quality).then(|| parent.file_name()?.to_str().map(str::to_owned))?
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

    fn candidates(&self, t: &Track) -> Vec<PathBuf> {
        let mut paths = self.by_id.get(&safe_id(&t.id)).cloned().unwrap_or_default();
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
fn snapshot(requested_id: Option<&str>) -> Arc<Catalog> {
    let generation = {
        let mut index = INDEX.lock().unwrap();
        // Во время загрузки коллекции пересканировать диск нужно только для нового файла.
        if requested_id.is_some_and(|id| !index.pending.contains(id)) {
            if let Some(current) = &index.current {
                return Arc::clone(current);
            }
        }
        index.generation = index.generation.wrapping_add(1);
        index.generation
    };
    let catalog = Arc::new(Catalog::scan(&ROOTS));
    let mut index = INDEX.lock().unwrap();
    if index.generation != generation {
        return index.current.clone().unwrap_or(catalog);
    }
    index.pending.clear();
    let previous = index.current.replace(Arc::clone(&catalog));
    drop(index);
    drop(previous);
    catalog
}

pub fn refresh() -> usize {
    snapshot(None).count
}

/// В старых папках профиль иногда отсутствует. Для «Мне нравится» учитываем
/// такие файлы отдельно, сохраняя возможность явно скачать трек в другом качестве.
pub(super) fn old_likes(profile: &str) -> HashSet<String> {
    Catalog::scan(&["Яндекс Музыка"]).legacy.into_iter()
        .filter(|(_, paths)| paths.iter().any(|path| {
            let quality = priority(path);
            quality == PROFILES.len() || PROFILES[quality] == profile
        }))
        .map(|(stem, _)| stem)
        .collect()
}

pub fn saved(t: &Track) {
    let mut index = INDEX.lock().unwrap();
    index.generation = index.generation.wrapping_add(1);
    index.pending.insert(safe_id(&t.id));
}

pub fn open(t: &Track) -> Box<dyn Iterator<Item = (std::fs::File, String)>> {
    let paths = snapshot(Some(&safe_id(&t.id))).candidates(t);
    Box::new(paths.into_iter().filter_map(|path| {
        let file = sys::music_dir().and_then(|base| std::fs::File::open(base.join(&path)).ok())
            .or_else(|| sys::open_audio(&path));
        let file = file.filter(|f| f.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))?;
        let format = path.extension()?.to_str()?.to_uppercase();
        Some((file, format!("Локально · {format}")))
    }))
}
