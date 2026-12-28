//! Представление опубликованных файлов для вкладки «Мне нравится».
//! Размеры приходят с обходом каталога. Теги и обложки всех файлов при входе не читаем.
use super::{priority, readable, safe_id, snapshot, sys, Catalog, INDEX, PROFILES};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use yamusic_core::api::Track;

#[derive(Clone, Default)]
pub struct DeviceList {
    pub tracks: Arc<Vec<Track>>,
    pub bytes: u64,
    pub copies: usize,
    pub incomplete: bool,
}

impl DeviceList {
    pub fn summary(&self, count: String) -> String {
        let mut text = count;
        if self.bytes > 0 {
            let mb = self.bytes as f64 / (1024. * 1024.);
            text.push_str(&if mb >= 1024. {
                format!(" · {:.1} ГБ", mb / 1024.).replace('.', ",")
            } else if mb < 1. {
                " · <1 МБ".to_owned()
            } else {
                format!(" · {mb:.0} МБ")
            });
        }
        if self.copies > 0 { text.push_str(&format!(" · Копий: {}", self.copies)); }
        text
    }
}

pub(super) struct Files {
    catalog: Weak<Catalog>,
    generation: u64,
    pub(super) paths: HashMap<String, Vec<PathBuf>>,
    list: DeviceList,
}

// В отчёте о загрузке нет токена, URL, истории воспроизведения и данных аккаунта.
#[derive(Serialize, Deserialize)]
struct Info {
    id: String,
    title: String,
    artists: String,
    version: String,
    duration_ms: u64,
    explicit: bool,
}

pub fn record_details(index: &Path, t: &Track) {
    let Some(dir) = index.parent() else { return };
    let info = Info {
        id: t.id.clone(), title: t.title.clone(), artists: t.artists.clone(),
        version: t.version.clone(), duration_ms: t.duration_ms, explicit: t.explicit,
    };
    let Ok(mut entry) = serde_json::to_vec(&info) else { return };
    if entry.len() > 16384 { return; }
    entry.push(b'\n');
    // Потеря дополнительного описания не превращает готовый файл в ошибку загрузки.
    let result = std::fs::create_dir_all(dir)
        .and_then(|_| OpenOptions::new().create(true).append(true).open(dir.join("tracks.jsonl")))
        .and_then(|mut file| file.write_all(&entry));
    if result.is_err() { yamusic_core::config::log("Не удалось сохранить описание загрузки"); }
}

fn details(dir: &Path, entries: &mut HashMap<String, Info>) {
    let path = sys::config_base().join("download-index").join(dir).join("tracks.jsonl");
    let Ok(file) = File::open(path) else { return };
    for line in BufReader::new(file.take(32 << 20)).lines().map_while(Result::ok) {
        if line.len() > 16384 { continue; }
        let Ok(info) = serde_json::from_str::<Info>(&line) else { continue };
        if !info.id.is_empty() && !info.title.is_empty() {
            entries.insert(safe_id(&info.id), info);
        }
    }
}

fn file_id(path: &Path) -> String {
    // Только внутри каталога. Полный путь не попадает в состояние плеера или логи.
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hash);
    format!("rs-file:{:016x}", hash.finish())
}

fn from_name(path: &Path) -> (&str, &str) {
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Без названия");
    let split = |s: &'_ str| s.find(" - ").or_else(|| s.find(" — "));
    let numbered = path.iter().any(|s| s == "Albums");
    let name = if numbered {
        name.split_once(" - ").filter(|(n, rest)| n.parse::<u32>().is_ok() && split(rest).is_some())
            .map_or(name, |(_, rest)| rest)
    } else { name };
    name.split_once(" - ").or_else(|| name.split_once(" — "))
        .filter(|(_, title)| !title.trim().is_empty()).unwrap_or(("На устройстве", name))
}

fn group(
    owner: Option<&str>, mut paths: Vec<PathBuf>, info: &mut HashMap<String, Info>,
    root: u64, files: &mut HashMap<String, Vec<PathBuf>>,
) -> Track {
    paths.sort_unstable_by(|a, b| {
        let rank = |p: &Path| (priority(p), p.extension().is_none_or(|ext| !ext.eq_ignore_ascii_case("flac")));
        rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
    });
    paths.dedup();
    let mut t = Track::default();
    let best = &paths[0];
    if let Some(meta) = owner.and_then(|id| info.remove(id)) {
        t.id = meta.id;
        t.title = meta.title;
        t.artists = meta.artists;
        t.version = meta.version;
        t.duration_ms = meta.duration_ms;
        t.explicit = meta.explicit;
    } else {
        let (artist, title) = from_name(best);
        t.id = owner.filter(|id| id.parse::<u64>().is_ok()).map(str::to_owned).unwrap_or_else(|| file_id(best));
        t.artists = artist.into();
        t.title = title.into();
    }
    t.kind = "rs-local".into();
    t.cover = Some(format!("rs-art:{root}:{}", t.id));
    files.insert(t.id.clone(), paths);
    t
}

fn build(catalog: &Catalog, mut known: HashMap<String, Vec<PathBuf>>, root: u64) -> (DeviceList, HashMap<String, Vec<PathBuf>>) {
    // Во время сохранения файл уже мог попасть в обход, но его запись
    // в files.tsv ещё не была видна. Точный путь важнее запасного имени.
    let just_saved: HashSet<_> = known.values().flatten().cloned().collect();
    let mut dirs = HashSet::new();
    for (id, paths) in &catalog.by_id { known.entry(id.clone()).or_default().extend(paths.iter().cloned()); }
    let mut meta = HashMap::new();
    for path in known.values().flatten() {
        let Some(mut dir) = path.parent() else { continue };
        if let Some(parent) = dir.parent().filter(|p| p.file_name().is_some_and(|s| PROFILES.iter().any(|q| s == *q))) {
            dir = parent;
        }
        if dirs.insert(dir) { details(dir, &mut meta); }
    }
    let mut paths = HashMap::new();
    let mut rows = Vec::with_capacity(known.len() + catalog.legacy.len());
    for (id, copies) in known {
        rows.push(group(Some(&id), copies, &mut meta, root, &mut paths));
    }
    // Для старых файлов совпадение названий не доказывает, что это один трек.
    for path in catalog.legacy.values().flatten() {
        if just_saved.contains(path) { continue; }
        rows.push(group(None, vec![path.clone()], &mut meta, root, &mut paths));
    }
    rows.sort_by_cached_key(|t| (t.artists.to_lowercase(), t.title.to_lowercase(), t.version.to_lowercase(), t.id.clone()));
    let copies = paths.values().map(|p| p.len().saturating_sub(1)).sum();
    (DeviceList { tracks: Arc::new(rows), copies, bytes: catalog.bytes, incomplete: catalog.incomplete }, paths)
}

/// Только из фонового потока. Публикуем готовый список одним действием.
pub fn device_list() -> DeviceList {
    static READER: Mutex<()> = Mutex::new(());
    let _reader = READER.lock().unwrap();
    let (catalog, complete) = snapshot(false);
    let (generation, root, pending) = {
        let index = INDEX.lock().unwrap();
        if let Some(data) = &index.device {
            if index.generation == data.generation && data.catalog.ptr_eq(&Arc::downgrade(&catalog)) {
                let mut list = data.list.clone();
                list.incomplete = index.partial;
                return list;
            }
        }
        (index.generation, index.root_revision, index.pending.clone())
    };
    let started = std::time::Instant::now();
    let (mut list, paths) = build(&catalog, pending, root);
    yamusic_core::diagnostics::detail("Скачанные", "Список готов", &[
        ("Треков", list.tracks.len() as u64), ("Копий", list.copies as u64),
        ("Время мс", started.elapsed().as_millis() as u64),
    ]);
    list.incomplete |= !complete;
    let mut index = INDEX.lock().unwrap();
    if root != index.root_revision || index.current.as_ref().is_none_or(|c| !Arc::ptr_eq(&catalog, c)) {
        return index.device.as_ref().map(|d| d.list.clone()).unwrap_or_default();
    }
    let old = index.device.replace(Arc::new(Files {
        catalog: Arc::downgrade(&catalog), generation, paths, list: list.clone(),
    }));
    drop(index);
    drop(old);
    list
}

fn files(key: &str) -> Box<dyn Iterator<Item = (File, String)>> {
    let Some((root, id)) = key.strip_prefix("rs-art:").and_then(|s| s.split_once(':')) else {
        return Box::new(std::iter::empty());
    };
    let index = INDEX.lock().unwrap();
    if root.parse::<u64>().ok() != Some(index.root_revision) { return Box::new(std::iter::empty()); }
    let paths = index.device.as_ref().and_then(|f| f.paths.get(id)).cloned().unwrap_or_default();
    Box::new(readable(paths, index.root_revision))
}

pub fn open_art(key: &str) -> Option<File> { files(key).next().map(|(f, _)| f) }

pub(super) fn open_track(t: &Track) -> Box<dyn Iterator<Item = (File, String)>> {
    files(t.cover.as_deref().unwrap_or_default())
}
