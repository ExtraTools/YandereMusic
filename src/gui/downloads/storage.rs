//! Файловая система ПК. Публикация через временный файл на том же томе,
//! чтобы плеер никогда не открывал недокачанный трек даже при обрыве питания.
use super::{progress_changed, queue, LAST_JOB, SAVED};
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;
use yamusic_core::api::STOPPED;
use yamusic_core::config;

pub const ROOT: &str = "";
pub const ROOTS: &[&str] = &[ROOT];
pub const VENDOR: &str = concat!("YandexMusicRS ", env!("CARGO_PKG_VERSION"));
static DIR: RwLock<Option<PathBuf>> = RwLock::new(None);

// Перед каждой партией очередь удаляет staging целиком. Внутри него нельзя
// хранить готовые файлы, даже если путь пришёл из старых настроек.
fn staging() -> PathBuf { cache_base().join("downloads/staging") }

pub(super) fn valid_root(dir: &Path) -> bool {
    dir.is_absolute() && dir.parent().is_some()
        && !dir.components().any(|c| c == Component::ParentDir)
        && !dir.starts_with(staging())
}

pub fn set_root(dir: PathBuf) { *DIR.write().unwrap() = valid_root(&dir).then_some(dir); }
pub fn music_dir() -> Option<PathBuf> { DIR.read().unwrap().clone() }
pub fn config_base() -> PathBuf { config::dir() }
pub fn cache_base() -> PathBuf { config::cache_dir() }
pub fn storage_permission() -> bool {
    music_dir().is_some_and(|p| prepare_directory(&p, &staging()).is_ok())
}

#[cfg(not(windows))]
use std::fs::canonicalize as resolved_directory;

#[cfg(windows)]
fn resolved_directory(dir: &Path) -> io::Result<PathBuf> {
    use windows_sys::Win32::Foundation::ERROR_MORE_DATA;
    // В Wine запрос полного имени очень длинного каталога через дескриптор
    // возвращает ERROR_MORE_DATA. Для обычных подпапок достаточно разрешить
    // родителя и добавить проверенную часть пути. Через ссылки так не идём.
    let mut current = dir;
    loop {
        match fs::canonicalize(current) {
            Ok(base) if current == dir => return Ok(base),
            Ok(base) => {
                let rest = dir.strip_prefix(current).map_err(|_| io::ErrorKind::InvalidInput)?;
                return Ok(base.join(rest));
            }
            Err(error) if error.raw_os_error() == Some(ERROR_MORE_DATA as i32) => {
                if current.file_name().is_none() || !plain_directory(&current.symlink_metadata()?) {
                    return Err(error);
                }
                current = current.parent().ok_or(error)?;
            }
            Err(error) => return Err(error),
        }
    }
}

fn prepare_directory(dir: &Path, temporary: &Path) -> io::Result<()> {
    // Удаление staging через перенаправленный downloads затронуло бы чужие файлы.
    for path in temporary.ancestors().take(2) {
        match path.symlink_metadata() {
            Ok(info) if !plain_directory(&info) => return Err(io::ErrorKind::InvalidInput.into()),
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    fs::create_dir_all(dir)?;
    // Учитываем ссылки на временную папку и разный регистр путей в Windows.
    let tmp = match resolved_directory(temporary) {
        Ok(tmp) => tmp,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if resolved_directory(dir)?.starts_with(&tmp) { return Err(io::ErrorKind::InvalidInput.into()); }
    // Загрузчик кладёт сюда только файлы. Подпапки могут быть музыкой,
    // которую раньше сохранили здесь до смены корня медиатеки.
    for entry in fs::read_dir(tmp)? {
        if !entry?.file_type()?.is_file() { return Err(io::ErrorKind::InvalidData.into()); }
    }
    Ok(())
}

fn plain_directory(info: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 { return false; }
    }
    info.is_dir() && !info.is_symlink()
}

// На ПК каталог читается напрямую, дополнительного провайдера MediaStore нет.
pub fn published(_: &str) -> Option<Result<String, ()>> { None }

pub fn open(path: &Path) -> Option<File> { open_relative(music_dir()?, path) }

fn open_relative(mut base: PathBuf, path: &Path) -> Option<File> {
    // Между сканированием и открытием файл или папку могли заменить ссылкой.
    for part in path.parent()?.components() {
        let Component::Normal(name) = part else { return None };
        base.push(name);
        if !plain_directory(&base.symlink_metadata().ok()?) { return None; }
    }
    base.push(path.file_name()?);
    if !base.symlink_metadata().ok()?.is_file() { return None; }
    File::open(base).ok()
}

pub fn notice(job: u64, _: u64, _: &queue::Progress, finished: bool) {
    // Здесь не передаём устаревающий снимок в UI. Данные читаются в момент отрисовки.
    LAST_JOB.fetch_max(job, Ordering::Release);
    progress_changed(finished);
}

#[cfg(windows)]
pub use super::network::monitor_download;

#[cfg(not(windows))]
pub fn monitor_download(id: u64, start: bool) -> bool {
    if start { queue::network(id, queue::Network::Online); }
    true
}

fn publish(tmp: &Path, dst: &Path) -> io::Result<()> {
    // В Windows MoveFileW, в отличие от std::fs::rename, откажется заменить чужой файл.
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::MoveFileW;
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        // Канонизируем существующую папку. Так оба пути получат префикс
        // для длинных имён, а сам файл назначения может ещё не существовать.
        let parent = resolved_directory(tmp.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        let src = wide(&parent.join(tmp.file_name().ok_or(io::ErrorKind::InvalidInput)?));
        let dst = wide(&parent.join(dst.file_name().ok_or(io::ErrorKind::InvalidInput)?));
        if unsafe { MoveFileW(src.as_ptr(), dst.as_ptr()) } == 0 { return Err(io::Error::last_os_error()); }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        use std::ffi::{c_char, c_int, c_uint, CString};
        use std::os::unix::ffi::OsStrExt;
        unsafe extern "C" {
            fn renameat2(from: c_int, old: *const c_char, to: c_int, new: *const c_char, flags: c_uint) -> c_int;
        }
        const AT_FDCWD: c_int = -100;
        const RENAME_NOREPLACE: c_uint = 1;
        // У FAT и exFAT нет жёстких ссылок. Проверка существования и обычный
        // rename по отдельности могли бы затереть файл, созданный между ними.
        let from = CString::new(tmp.as_os_str().as_bytes())?;
        let to = CString::new(dst.as_os_str().as_bytes())?;
        // Оба пути живут до возврата системного вызова и завершаются нулём.
        if unsafe { renameat2(AT_FDCWD, from.as_ptr(), AT_FDCWD, to.as_ptr(), RENAME_NOREPLACE) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if !matches!(error.kind(), io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput) {
            return Err(error);
        }
    }
    #[cfg(not(windows))]
    {
        fs::hard_link(tmp, dst)?;
        let _ = fs::remove_file(tmp);
        Ok(())
    }
}

pub fn move_to(file: &Path, music: &Path, dir: &Path, stop: &AtomicBool) -> Result<PathBuf, String> {
    use std::io::{Read, Write};
    if stop.load(Ordering::Acquire) { return Err(STOPPED.into()); }
    let relative = dir.strip_prefix(music).map_err(|_| "Папка находится вне Music")?;
    let name = file.file_name().ok_or("Пустое имя файла")?;
    if !relative.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err("Недопустимый путь".into());
    }
    let mut parent = music.to_owned();
    for part in relative {
        parent.push(part);
        match fs::create_dir(&parent) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.to_string()),
            _ => {}
        }
        let info = parent.symlink_metadata().map_err(|e| e.to_string())?;
        if !plain_directory(&info) { return Err("Недопустимая папка".into()); }
    }
    let dst = parent.join(name);
    let tmp = parent.join(format!(".RS-partial-{}-{}", std::process::id(), config::now_secs()));
    let mut out = File::create_new(&tmp).map_err(|e| e.to_string())?;
    let result = (move |dst: &Path, tmp: &Path| -> io::Result<()> {
        let mut input = File::open(file)?;
        let size = input.metadata()?.len();
        let mut buf = vec![0; 65536];
        let mut count = 0;
        loop {
            if stop.load(Ordering::Acquire) { return Err(io::Error::other(STOPPED)); }
            let n = input.read(&mut buf)?;
            if n == 0 { break; }
            out.write_all(&buf[..n])?;
            count += n as u64;
        }
        if count == 0 || count != size { return Err(io::Error::other("Неполная копия файла")); }
        out.sync_all()?;
        drop(out);
        if stop.load(Ordering::Acquire) { return Err(io::Error::other(STOPPED)); }
        publish(tmp, dst)
    })(&dst, &tmp);
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    // После переименования синхронизируем и новую запись каталога, где это поддерживается.
    #[cfg(unix)]
    let _ = File::open(&parent).and_then(|dir| dir.sync_all());
    if queue::progress().total == 1 {
        SAVED.with(|p| p.replace(Some(dst)));
    }
    Ok(relative.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancelled_or_conflicting_download_does_not_replace_a_file() {
        let music = std::env::temp_dir().join(format!("rs-test-copy-{}", std::process::id()));
        fs::create_dir(&music).unwrap();
        let src = music.join("Музыка.mp3");
        let folder = music.join("Likes/MP3-320");
        let dest = folder.join("Музыка.mp3");
        fs::write(&src, b"track").unwrap();
        let stop = AtomicBool::new(true);
        assert_eq!(move_to(&src, &music, &folder, &stop).unwrap_err(), STOPPED);
        assert!(!folder.exists());
        stop.store(false, Ordering::Release);
        assert!(move_to(&src, &music, &music.join("invalid/../outside"), &stop).is_err());
        assert!(!music.join("invalid").exists());
        fs::write(&src, b"").unwrap();
        assert!(move_to(&src, &music, &folder, &stop).is_err());
        assert_eq!(folder.read_dir().unwrap().count(), 0);
        fs::write(&src, b"track").unwrap();
        move_to(&src, &music, &folder, &stop).unwrap();
        fs::write(&src, b"different").unwrap();
        assert!(move_to(&src, &music, &folder, &stop).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"track");
        assert_eq!(folder.read_dir().unwrap().count(), 1);
        fs::remove_dir_all(music).unwrap();
    }

    #[test]
    fn music_folder_cannot_be_inside_staging() {
        assert!(!valid_root(Path::new("relative")));
        assert!(!valid_root(&staging().join("Likes")));
        let base = std::env::temp_dir().join(format!("rs-test-stage-{}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let temp = base.join("staging");
        let music = temp.join("Музыка");
        fs::create_dir_all(&music).unwrap();
        fs::write(music.join("track.mp3"), b"track").unwrap();
        assert!(prepare_directory(&music, &temp).is_err());
        let other = base.join("staging-old");
        assert!(prepare_directory(&other, &temp).is_err());
        fs::rename(&music, base.join("saved")).unwrap();
        fs::write(temp.join("track.part"), b"unfinished").unwrap();
        assert!(prepare_directory(&other, &temp).is_ok());
        #[cfg(unix)]
        {
            let link = base.join("link");
            std::os::unix::fs::symlink(&temp, &link).unwrap();
            assert!(prepare_directory(&link, &temp).is_err());
            assert!(prepare_directory(&base.join("Songs"), &link.join("staging")).is_err());
        }
        assert_eq!(fs::read(base.join("saved/track.mp3")).unwrap(), b"track");
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn redirected_subfolders_and_stale_file_links_are_not_used() {
        use std::os::unix::fs::symlink;
        let music = std::env::temp_dir().join(format!("rs-test-links-{}", std::process::id()));
        fs::create_dir(&music).unwrap();
        let src = music.join("трек.mp3");
        fs::write(&src, b"track").unwrap();
        let other = music.join("other");
        fs::create_dir(&other).unwrap();
        symlink(&other, music.join("Likes")).unwrap();
        let stop = AtomicBool::new(false);
        assert!(move_to(&src, &music, &music.join("Likes/MP3-320"), &stop).is_err());
        assert_eq!(other.read_dir().unwrap().count(), 0);
        fs::write(other.join("sample.mp3"), b"song").unwrap();
        assert!(open_relative(music.clone(), Path::new("other/sample.mp3")).is_some());
        assert!(open_relative(music.clone(), Path::new("Likes/sample.mp3")).is_none());
        symlink(&src, music.join("linked.mp3")).unwrap();
        assert!(open_relative(music.clone(), Path::new("linked.mp3")).is_none());
        fs::remove_dir_all(music).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn publishes_long_windows_paths_without_replacing_existing_files() {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let music = std::env::temp_dir().join(format!("rs-test-long-{}-{stamp}", std::process::id()));
        // Проверяем общий предел MAX_PATH. Длины отдельных компонентов укладываются
        // и в NTFS, и в 255 байт на диске тестового окружения Wine.
        let folder = music.join("папка ".repeat(16) + "1")
            .join("альбом".repeat(16)).join("музыка".repeat(16));
        assert!(folder.to_string_lossy().encode_utf16().count() > 260);
        fs::create_dir(&music).unwrap();
        let src = music.join("трек.mp3");
        fs::write(&src, b"track").unwrap();
        let stop = AtomicBool::new(false);
        let relative = move_to(&src, &music, &folder, &stop).unwrap();
        assert_eq!(fs::read(music.join(&relative)).unwrap(), b"track");
        let temp = music.join("staging");
        fs::create_dir(&temp).unwrap();
        prepare_directory(&folder, &temp).unwrap();
        assert!(prepare_directory(&folder, &folder).is_err());
        fs::write(&src, b"other").unwrap();
        assert!(move_to(&src, &music, &folder, &stop).is_err());
        assert_eq!(fs::read(music.join(&relative)).unwrap(), b"track");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        assert!(open_relative(music.clone(), &relative).is_some());
        fs::remove_dir_all(music).unwrap();
    }
}
