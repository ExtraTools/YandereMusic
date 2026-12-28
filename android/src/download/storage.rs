//! Адаптер общей очереди к MediaStore и уведомлениям Android.
use super::{queue::Progress, sys};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use yamusic_core::api::STOPPED;

pub const ROOT: &str = "YandexMusic";
pub const ROOTS: &[&str] = &[ROOT, "Яндекс Музыка"];
pub const VENDOR: &str = concat!("YandexMusicRS ", env!("ANDROID_VERSION_NAME"));

pub fn notice(job: u64, revision: u64, progress: &Progress, finished: bool) {
    sys::download_notice(job, revision, progress);
    super::progress_changed(finished);
}
pub fn published(folder: &str) -> Option<Result<String, ()>> { Some(sys::saved_audio(folder)) }
pub fn open(path: &Path) -> Option<std::fs::File> {
    sys::music_dir().and_then(|base| std::fs::File::open(base.join(path)).ok())
        .or_else(|| sys::open_audio(path))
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
