//! Индекс читаемых загрузок. Идентификатор важнее имени, в том числе в «Моей волне».
use super::{queue::{safe_id, PROFILES}, sys};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use yamusic_core::api::Track;
use yamusic_core::data::save::{file_name_max, track_file_stem, Naming};

const ROOTS: [&str; 2] = ["YandexMusic", "Яндекс Музыка"];
static INDEX: Mutex<Option<Catalog>> = Mutex::new(None);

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
        if paths.is_empty() && t.version.is_empty() {
            for stem in [track_file_stem(t, Naming::Plain), track_file_stem(t, Naming::Numbered),
                         file_name_max(&format!("{} — {}", t.artists, t.title), 120)] {
                if let Some(matches) = self.legacy.get(&stem.to_lowercase()) {
                    paths.extend_from_slice(matches);
                }
            }
        }
        paths.sort_by_key(|path| (priority(path), path.extension().is_none_or(|ext| ext != "flac")));
        paths.dedup();
        paths
    }
}

pub fn refresh() -> usize {
    let mut slot = INDEX.lock().unwrap();
    let catalog = Catalog::scan(&ROOTS);
    let count = catalog.count;
    *slot = Some(catalog);
    count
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

pub fn invalidate() {
    *INDEX.lock().unwrap() = None;
}

pub fn open(t: &Track) -> Box<dyn Iterator<Item = (std::fs::File, String)>> {
    let paths = INDEX.lock().unwrap().get_or_insert_with(|| Catalog::scan(&ROOTS)).candidates(t);
    Box::new(paths.into_iter().filter_map(|path| {
        let file = sys::music_dir().and_then(|base| std::fs::File::open(base.join(&path)).ok())
            .or_else(|| sys::open_audio(&path));
        let file = file.filter(|f| f.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))?;
        let format = path.extension()?.to_str()?.to_uppercase();
        Some((file, format!("Локально · {format}")))
    }))
}
