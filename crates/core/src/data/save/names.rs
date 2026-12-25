//! Имена файлов и совместимость со старыми путями загрузок.

use crate::api::Track;

/// Имя файла или папки, которое Windows точно примет: без запрещённых и управляющих
/// символов, без точки и пробела в конце, не зарезервированное (CON, NUL, COM1…), не длиннее `max`.
pub fn file_name_max(s: &str, max: usize) -> String {
    let mut out: String = s
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) || (c as u32) < 0x20 { '_' } else { c })
        .collect();
    // Оставляем место для расширения и имени промежуточного файла в пределах NAME_MAX.
    let bytes = out.char_indices().nth(max).map_or(out.len(), |(i, _)| i);
    out.truncate(out.floor_char_boundary(bytes.min(240)));
    let out = out.trim_end_matches(['.', ' ']).trim_start().to_string();
    if out.is_empty() {
        return "_".into();
    }
    let stem = out.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        format!("_{out}")
    } else {
        out
    }
}

/// Как называть файл трека.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Naming {
    /// «Исполнитель - Название».
    Plain,
    /// «01 - Исполнитель - Название» по номеру трека в альбоме.
    Numbered,
}

pub fn track_file_stem(t: &Track, naming: Naming) -> String {
    let name = format!("{} - {}", t.artists, t.title);
    match (naming, t.position) {
        (Naming::Numbered, Some(n)) => file_name_max(&format!("{n:02} - {name}"), 120),
        _ => file_name_max(&name, 120),
    }
}

/// Папка списка внутри папки загрузок: альбом ложится в «Исполнитель/Альбом» с номерами треков.
pub fn list_dir(album_artist: Option<&str>, title: &str) -> (std::path::PathBuf, Naming) {
    match album_artist.filter(|a| !a.is_empty()) {
        Some(a) => (std::path::Path::new(&file_name_max(a, 100)).join(file_name_max(title, 100)), Naming::Numbered),
        None => (file_name_max(title, 100).into(), Naming::Plain),
    }
}

/// Трек уже скачан: готовый файл (не `.part`) с ненулевым размером.
pub fn saved_already(dir: &std::path::Path, t: &Track, naming: Naming) -> bool {
    // Загрузки со старым именем через длинное тире второй раз не качаем.
    let old = file_name_max(&format!("{} — {}", t.artists, t.title), 120);
    [track_file_stem(t, naming), old].iter().any(|stem| {
        ["mp3", "m4a", "aac", "flac"]
            .iter()
            .any(|e| std::fs::metadata(dir.join(format!("{stem}.{e}"))).is_ok_and(|m| m.is_file() && m.len() > 0))
    })
}

/// Имена (без расширения, в нижнем регистре) уже скачанных непустых аудиофайлов в папке.
pub fn saved_stems(dir: &std::path::Path) -> std::collections::HashSet<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Default::default() };
    rd.flatten()
        .filter_map(|e| {
            let p = e.path();
            let ext = p.extension()?.to_str()?.to_ascii_lowercase();
            if !matches!(ext.as_str(), "mp3" | "m4a" | "aac" | "flac") {
                return None;
            }
            if !e.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
                return None;
            }
            Some(p.file_stem()?.to_str()?.to_lowercase())
        })
        .collect()
}

/// Есть ли трек среди заранее прочитанных `saved_stems`.
pub fn is_saved_in(stems: &std::collections::HashSet<String>, t: &Track, naming: Naming) -> bool {
    if stems.is_empty() {
        return false;
    }
    stems.contains(&track_file_stem(t, naming).to_lowercase())
        || stems.contains(&file_name_max(&format!("{} — {}", t.artists, t.title), 120).to_lowercase())
}
