//! Самообновление exe на Windows поверх `yamusic_core::update`.

use yamusic_core::update::{http_client, AppInfo, Release};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::Duration;

/// Аргумент, с которым обновлённый exe ждёт, пока закроется старый.
pub const AFTER_UPDATE: &str = "--after-update";

/// Сведения о десктопном пакете для проверки релизов и загрузки обновлений.
pub const APP: AppInfo<'static> = AppInfo {
    name: env!("CARGO_PKG_NAME"),
    version: env!("CARGO_PKG_VERSION"),
    repository: env!("CARGO_PKG_REPOSITORY"),
};

// Файл нового выпуска загружается рядом с приложением на том же диске.
// Буфер не растёт вместе с дистрибутивом. В журнал не попадают URL редиректов.
fn receive(mut src: impl Read, path: &Path, size: u64, sha: &str) -> Result<(), String> {
    let mut dst = File::create_new(path).map_err(|e| format!("нет доступа к папке приложения: {e}"))?;
    let mut hash = Sha256::new();
    let mut total = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = src.read(&mut buf).map_err(|_| "соединение прервано")?;
        if n == 0 { break; }
        total += n as u64;
        if total > size { return Err("выпуск больше заявленного размера".into()); }
        hash.update(&buf[..n]);
        dst.write_all(&buf[..n]).map_err(|e| format!("не удалось записать выпуск: {e}"))?;
    }
    if total != size { return Err("файл скачался не целиком".into()); }
    let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != sha { return Err("контрольная сумма не совпала".into()); }
    dst.sync_all().map_err(|e| e.to_string())?;
    drop(dst);
    if !valid_exe(path).unwrap_or_default() { return Err("нужен исполняемый файл Windows x64".into()); }
    Ok(())
}

fn valid_exe(path: &Path) -> io::Result<bool> {
    let mut file = File::open(path)?;
    let mut header = [0; 96];
    file.read_exact(&mut header[..64])?;
    if &header[..2] != b"MZ" { return Ok(false); }
    let offset = u32::from_le_bytes(header[60..64].try_into().unwrap());
    if offset < 64 { return Ok(false); }
    file.seek(SeekFrom::Start(offset.into()))?;
    file.read_exact(&mut header)?;
    // IMAGE_FILE_EXECUTABLE_IMAGE без IMAGE_FILE_DLL, PE32+ и оконная подсистема.
    Ok(&header[..6] == b"PE\0\0\x64\x86" &&
        u16::from_le_bytes([header[22], header[23]]) & 0x2002 == 2 &&
        &header[24..26] == b"\x0b\x02" && &header[92..94] == b"\x02\x00")
}

/// Установщик тоже оконный PE x64. Сверяем поля VERSIONINFO из build.rs,
/// чтобы заметить перепутанные файлы или версию при публикации.
#[cfg(any(windows, test))]
fn matches_version_info<'a>(version: &str, field: impl Fn(&str) -> Option<&'a [u8]>) -> bool {
    let matches = |key, expected: &str| field(key).is_some_and(|bytes| {
        bytes.iter().copied().eq(expected.encode_utf16().chain([0]).flat_map(u16::to_le_bytes))
    });
    // Метка общего выпуска 2.0 соответствует полю FileVersion 2.0.0.
    let normalized;
    let expected = if version.matches('.').count() == 1 {
        normalized = format!("{version}.0");
        normalized.as_str()
    } else { version };
    matches("OriginalFilename", concat!(env!("CARGO_PKG_NAME"), ".exe")) && matches("FileVersion", expected)
}

#[cfg(windows)]
fn matches_release(path: &Path, version: &str) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let size = unsafe { GetFileVersionInfoSizeW(name.as_ptr(), std::ptr::null_mut()) };
    if !(1..=1024 * 1024).contains(&size) { return false; }
    let mut data = vec![0u8; size as usize];
    if unsafe { GetFileVersionInfoW(name.as_ptr(), 0, size, data.as_mut_ptr().cast()) } == 0 {
        return false;
    }
    matches_version_info(version, |key| {
        let query = super::sys::wide(&format!(r"\StringFileInfo\041904B0\{key}"));
        let mut value = std::ptr::null_mut();
        let mut len = 0;
        // Для строк VerQueryValueW возвращает число символов UTF-16 вместе с нулём.
        if unsafe { VerQueryValueW(data.as_ptr().cast(), query.as_ptr(), &mut value, &mut len) } == 0 {
            return None;
        }
        let start = (value as usize).checked_sub(data.as_ptr() as usize)?;
        data.get(start..)?.get(..(len as usize).checked_mul(2)?)
    })
}

/// Сохраняем предыдущий exe до успешного запуска нового процесса. При сбое
/// оставляем резервную копию, даже если восстановлению помешал другой процесс.
fn replace(exe: &Path, dir: &Path, start: impl FnOnce() -> io::Result<()>) -> Result<(), String> {
    let file = dir.join("download.tmp");
    let old = dir.join("previous.exe");
    fs::rename(exe, &old).map_err(|e| format!("не удалось переместить запущенный файл: {e}"))?;
    let restore = |e| {
        if fs::rename(&old, exe).is_err() {
            format!("сбой установки: {e}. Предыдущий файл сохранён в {}", old.display())
        } else {
            format!("предыдущая версия восстановлена: {e}")
        }
    };
    fs::rename(&file, exe).map_err(restore)?;
    if let Err(e) = start() {
        if fs::rename(exe, &file).is_err() {
            return Err(format!("запуск не удался: {e}. Предыдущий файл сохранён в {}", old.display()));
        }
        return Err(restore(e));
    }
    Ok(())
}

pub fn install(r: &Release) -> Result<(), String> {
    let (url, size, sha) = r.exe.as_ref().ok_or("у релиза нет exe")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let response = http_client(APP)?.get(url).timeout(Duration::from_secs(600))
        .send().and_then(|r| r.error_for_status()).map_err(|e| format!("загрузка: {}", e.without_url()))?;
    if response.url().scheme() != "https" || response.content_length().is_some_and(|n| n != *size) {
        return Err("сервер вернул неожиданный файл".into());
    }
    let id = format!("{:08x}{:016x}", std::process::id(), yamusic_core::config::now_secs());
    let dir = exe.with_file_name(format!(".yamusic-rs-update-{id}"));
    fs::create_dir(&dir).map_err(|e| format!("не удалось создать временную папку: {e}"))?;
    let file = dir.join("download.tmp");
    let result = receive(response, &file, *size, sha).and_then(|_| {
        #[cfg(windows)]
        if !matches_release(&file, &r.version) {
            return Err("имя программы или версия в EXE не совпадают с выпуском".into());
        }
        replace(&exe, &dir, || {
            // Следующая версия дождётся освобождения мьютекса при выходе этой.
            std::process::Command::new(&exe).args([AFTER_UPDATE, &id]).spawn().map(|_| ())
        })
    });
    if result.is_err() {
        let _ = fs::remove_file(file);
        let _ = fs::remove_dir(dir);
    }
    result
}

/// При обычном запуске соседние файлы не трогаем. После обновления удаляем
/// только файл предыдущего запуска из его собственной временной папки.
pub fn cleanup() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(AFTER_UPDATE) { return; }
    let Some(id) = args.next().filter(|s| s.len() == 24 && s.bytes().all(|b| b.is_ascii_hexdigit())) else { return };
    let Ok(exe) = std::env::current_exe() else { return };
    let dir = exe.with_file_name(format!(".yamusic-rs-update-{id}"));
    let Ok(meta) = dir.symlink_metadata() else { return };
    if !meta.is_dir() || meta.is_symlink() { return; }
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 { return; }
    std::thread::spawn(move || {
        let old = dir.join("previous.exe");
        for _ in 0..10 {
            if fs::remove_file(&old).is_ok() || !old.exists() {
                let _ = fs::remove_dir(dir);
                return;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn digest(bytes: &[u8]) -> String {
        Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn version_info_requires_the_player_and_exact_release() {
        let wide = |s: &str| s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<_>>();
        for (name, version, expected) in [
            (Some("yamusic-rs.exe"), "1.2.3", true),
            (None, "1.2.3", false), // Установщик без OriginalFilename.
            (Some("Setup.exe"), "1.2.3", false),
            (Some("yamusic-rs.exe"), "1.2.30", false),
            (Some("yamusic-rs.exe"), "1.2.3\0beta", false),
        ] {
            let filename = name.map(wide);
            let version = wide(version);
            let accepted = matches_version_info("1.2.3", |key| match key {
                "OriginalFilename" => filename.as_deref(),
                "FileVersion" => Some(&version),
                _ => None,
            });
            assert_eq!(accepted, expected);
        }
    }

    #[cfg(windows)]
    #[test]
    fn reads_real_windows_resources_before_renaming_download() {
        // build.rs встраивает ту же таблицу VERSIONINFO в тестовый EXE.
        // В момент проверки обновление ещё имеет расширение .tmp.
        let dir = std::env::temp_dir().join(format!("Проверка RS {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("download.tmp");
        fs::copy(std::env::current_exe().unwrap(), &file).unwrap();
        let matches = matches_release(&file, APP.version);
        let wrong_version = matches_release(&file, "9999.0.0");
        fs::remove_file(file).unwrap();
        fs::remove_dir(dir).unwrap();
        assert!(matches);
        assert!(!wrong_version);
    }

    #[test]
    fn rejects_wrong_size_hash_architecture_and_rolls_back() {
        let dir = std::env::temp_dir().join(format!("rs-update-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("download.tmp");
        let exe = dir.join("yamusic-rs.exe");
        let other = dir.join("yamusic-rs.old.exe");
        fs::write(&exe, b"old").unwrap();
        fs::write(&other, b"neighbour").unwrap();
        let mut bytes = vec![0u8; 200_000];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60] = 128;
        bytes[128..134].copy_from_slice(b"PE\0\0\x64\x86");
        bytes[150] = 2;
        bytes[152..154].copy_from_slice(b"\x0b\x02");
        bytes[220] = 2;
        let len = bytes.len() as u64;
        let expected = digest(&bytes);
        for (size, sha) in [(len-1, &expected[..]), (len+1, &expected[..]), (len, "abc")] {
            assert!(receive(bytes.as_slice(), &file, size, sha).is_err());
            fs::remove_file(&file).unwrap();
        }
        assert!(receive(&b"data"[..], &file, 4, &digest(b"data")).is_err());
        fs::remove_file(&file).unwrap();
        // Даже при правильном хеше не устанавливаем x86, объектный файл, DLL или консольный EXE.
        for (index, bad) in [(132, 0x014cu16), (150, 0), (150, 0x2002), (220, 3)] {
            let mut invalid = bytes.clone();
            invalid[index..index+2].copy_from_slice(&bad.to_le_bytes());
            assert!(receive(invalid.as_slice(), &file, len, &digest(&invalid)).is_err());
            fs::remove_file(&file).unwrap();
        }
        receive(bytes.as_slice(), &file, len, &expected).unwrap();
        #[cfg(windows)]
        assert!(!matches_release(&file, APP.version));
        assert!(replace(&exe, &dir, || Err(io::Error::other("ошибка запуска"))).is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"old");
        replace(&exe, &dir, || Ok(())).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), bytes);
        assert_eq!(fs::read(dir.join("previous.exe")).unwrap(), b"old");
        assert_eq!(fs::read(other).unwrap(), b"neighbour");
        fs::remove_dir_all(dir).unwrap();
    }
}
