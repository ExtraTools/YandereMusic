//! Сохранение трека в файл с тегами: общее для десктопа и Android.

use crate::api::{Api, Track, STOPPED};
use crate::config::log;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

mod names;
pub use names::*;

/// Расширение по первым байтам: mp3, AAC (ADTS), MP4 или FLAC.
pub fn audio_ext(b: &[u8]) -> Option<&'static str> {
    match b {
        [b'I', b'D', b'3', ..] => Some("mp3"),
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => Some("m4a"),
        [b'f', b'L', b'a', b'C', ..] => Some("flac"),
        [0xFF, x, ..] if x & 0xF6 == 0xF0 => Some("aac"),
        [0xFF, x, ..] if x & 0xE6 == 0xE2 => Some("mp3"),
        _ => None,
    }
}

/// Сохранение на десктопе использует выбранный профиль прослушивания.
pub fn save_track(api: &Api, dir: &std::path::Path, t: &Track, naming: Naming, flac: bool, vendor: &str, stop: &AtomicBool) -> Result<std::path::PathBuf, String> {
    save_track_at_quality(api, dir, t, naming, flac, crate::api::QUALITY.load(Ordering::Relaxed), vendor, stop)
}

fn check_stop(stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::Acquire) { Err(STOPPED.into()) } else { Ok(()) }
}

fn retry_wait(stop: &AtomicBool, seconds: u64) -> Result<(), String> {
    for _ in 0..seconds * 10 {
        check_stop(stop)?;
        std::thread::sleep(Duration::from_millis(100));
    }
    check_stop(stop)
}

/// Сигнатура сама по себе не доказывает, что в файле есть звук.
fn inspect_file(path: &std::path::Path, lossless: bool) -> Result<&'static str, String> {
    use std::io::{Read, Seek};
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut header = [0; 16];
    file.read_exact(&mut header).map_err(|_| "файл слишком короткий")?;
    let ext = audio_ext(&header).ok_or("неизвестный формат аудио")?;
    if lossless && !matches!(ext, "flac" | "m4a") || !lossless && ext != "mp3" {
        return Err("сервис вернул другой формат аудио".into());
    }
    if ext == "mp3" {
        let skip = super::tags::existing_id3_len(&header);
        if skip > 16 << 20 || skip as u64 >= file.metadata().map_err(|e| e.to_string())?.len() {
            return Err("повреждён тег ID3".into());
        }
    }
    file.rewind().map_err(|e| e.to_string())?;
    let decoded = crate::audio::decode::Decoded::open_stream(file, lossless)?;
    if !lossless && !decoded.is_mp3() {
        return Err("вместо MP3 получен другой кодек".into());
    }
    Ok(ext)
}

fn disk_full(e: &str) -> bool {
    e.contains("os error 28") || e.contains("os error 112")
}

fn receive(api: &Api, part: &std::path::Path, id: &str, flac: bool, quality: u8, stop: &AtomicBool) -> Result<&'static str, String> {
    let fetch = |url: &str, lossless: bool| {
        check_stop(stop)?;
        api.download_to(url, part, stop)?;
        check_stop(stop)?;
        inspect_file(part, lossless)
    };
    check_stop(stop)?;
    if flac {
        let res = api.flac_url(id).and_then(|url| url.map(|u| fetch(&u, true)).transpose());
        match res {
            Ok(Some(format)) => return Ok(format),
            Ok(None) => {}
            Err(e) if disk_full(&e) || e == STOPPED => return Err(e),
            Err(e) => log(format!("FLAC {id}: {e}")),
        }
    }
    let mut last = String::new();
    for attempt in 0..3 {
        retry_wait(stop, 2 * attempt)?;
        match api.download_mp3(id, quality).and_then(|url| fetch(&url, false)) {
            Ok(ext) => return Ok(ext),
            Err(e) if disk_full(&e) || e.starts_with("нет доступа") || e.starts_with("нет полного MP3") || e == STOPPED => return Err(e),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn tag_mp3(part: &std::path::Path, tagged: &std::path::Path, tags: &super::tags::Tags, stop: &AtomicBool) -> Result<(), String> {
    use std::io::{Read, Seek, Write};
    let mut src = std::fs::File::open(part).map_err(|e| e.to_string())?;
    let mut probe = [0; 10];
    src.read_exact(&mut probe).map_err(|e| e.to_string())?;
    let skip = super::tags::existing_id3_len(&probe) as u64;
    src.seek(std::io::SeekFrom::Start(skip)).map_err(|e| e.to_string())?;
    let mut out = std::fs::File::create(tagged).map_err(|e| e.to_string())?;
    out.write_all(&super::tags::id3(tags)).map_err(|e| e.to_string())?;
    let mut buf = vec![0; 64 * 1024];
    loop {
        check_stop(stop)?;
        let n = src.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 { break; }
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
    }
    out.sync_all().map_err(|e| e.to_string())
}

/// Фиксированный профиль всей партии, независимый от качества воспроизведения.
#[allow(clippy::too_many_arguments)]
pub fn save_track_at_quality(api: &Api, dir: &std::path::Path, t: &Track, naming: Naming, flac: bool, quality: u8, vendor: &str, stop: &AtomicBool) -> Result<std::path::PathBuf, String> {
    check_stop(stop)?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let stem = track_file_stem(t, naming);
    let part = dir.join(format!("{stem}.part"));
    let tagged = dir.join(format!("{stem}.tagged.part"));
    let result = (|| {
        let ext = receive(api, &part, &t.id, flac, quality, stop)?;
        check_stop(stop)?;
        let title = if t.version.is_empty() { t.title.clone() } else { format!("{} ({})", t.title, t.version) };
        let cover = t.cover_url(400).and_then(|u| api.download_art(&u));
        check_stop(stop)?;
        let tags = super::tags::Tags { title: &title, artist: &t.artists, album: &t.album_title, year: t.year, track: t.position, cover: cover.as_deref() };
        let output = if ext == "mp3" {
            tag_mp3(&part, &tagged, &tags, stop)?;
            "mp3"
        } else {
            crate::audio::flac::write_tagged(&part, &tagged, super::tags::flac_blocks(&tags, vendor), ext == "m4a", stop)?;
            "flac"
        };
        check_stop(stop)?;
        let path = dir.join(format!("{stem}.{output}"));
        if path.try_exists().map_err(|e| e.to_string())? {
            return Err("Файл с таким именем уже есть".into());
        }
        std::fs::rename(&tagged, &path).map_err(|e| e.to_string())?;
        Ok(path)
    })();
    let _ = std::fs::remove_file(&part);
    if result.is_err() { let _ = std::fs::remove_file(&tagged); }
    result
}

#[cfg(test)]
#[test]
fn album_goes_to_artist_folder() {
    use std::path::Path;
    assert_eq!(list_dir(Some("AC/DC"), "Back in Black"), (Path::new("AC_DC").join("Back in Black"), Naming::Numbered));
    assert_eq!(list_dir(Some(""), "Мне нравится"), ("Мне нравится".into(), Naming::Plain));
    assert_eq!(list_dir(None, "Плейлист: лучшее"), ("Плейлист_ лучшее".into(), Naming::Plain));
}

#[cfg(test)]
#[test]
fn saved_stems_matches_plain_and_legacy_dash() {
    let dir = std::env::temp_dir().join(format!("yamusic-save-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Perfume - Electro World.mp3"), b"ID3").unwrap();
    std::fs::write(dir.join("Old — Track.flac"), b"fLaC").unwrap();
    std::fs::write(dir.join("Empty - Song.mp3"), b"").unwrap();
    std::fs::write(dir.join("Pending - Song.part"), b"123").unwrap();

    let stems = saved_stems(&dir);
    let mk = |artists: &str, title: &str| {
        crate::api::parse_track(&serde_json::json!({"id": "1", "title": title, "artists": [{"name": artists}]})).unwrap()
    };
    assert!(is_saved_in(&stems, &mk("Perfume", "Electro World"), Naming::Plain));
    assert!(is_saved_in(&stems, &mk("Old", "Track"), Naming::Plain));
    assert!(!is_saved_in(&stems, &mk("Empty", "Song"), Naming::Plain));
    assert!(!is_saved_in(&stems, &mk("Pending", "Song"), Naming::Plain));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Temp {
            static N: AtomicUsize = AtomicUsize::new(0);
            let name = format!("music-save-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
            let path = std::env::temp_dir().join(name);
            fs::create_dir(&path).unwrap();
            Temp(path)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    fn track() -> Track {
        crate::api::parse_track(&serde_json::json!({
            "id": 7, "title": "Песня", "artists": [{"name": "Исполнитель"}]
        })).unwrap()
    }

    /// Локальный сервер выдаёт вариант FLAC, затем при необходимости второй вариант MP3.
    fn local_download(first: &'static [u8], fallback: bool) -> (Api, std::thread::JoinHandle<()>) {
        let socket = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = format!("http://{}", socket.local_addr().unwrap());
        let api = Api::local_server(base.clone());
        let worker = std::thread::spawn(move || {
            for i in 0..if fallback { 5 } else { 2 } {
                let (mut client, _) = socket.accept().unwrap();
                let mut reader = BufReader::new(&client);
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                for line in reader.lines() {
                    if line.unwrap().is_empty() { break; }
                }
                let body = match i {
                    0 | 3 => {
                        let (quality, codec, path) = if i == 0 { ("lossless", "flac-mp4", "first") } else { ("nq", "mp3", "second") };
                        assert!(request.contains("/get-file-info?") && request.contains(&format!("quality={quality}")));
                        serde_json::json!({"result":{"downloadInfo":{"url":format!("{base}/{path}"),"codec":codec,"bitrateInKbps":192}}}).to_string().into_bytes()
                    }
                    1 => { assert!(request.contains("GET /first ")); first.to_vec() }
                    2 => { assert!(request.contains("/tracks/7/download-info")); br#"{"result":[]}"#.to_vec() }
                    4 => { assert!(request.contains("GET /second ")); include_bytes!("../../tests/fixtures/silence.mp3").to_vec() }
                    _ => unreachable!(),
                };
                write!(client, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", body.len()).unwrap();
                client.write_all(&body).unwrap();
            }
        });
        (api, worker)
    }

    #[test]
    fn download_preserves_audio_and_tags_for_both_flac_containers() {
        for first in [
            &include_bytes!("../../tests/fixtures/flac24.m4a")[..],
            &include_bytes!("../../tests/fixtures/native.flac")[..],
        ] {
            let dir = Temp::new();
            let (api, worker) = local_download(first, false);
            let saved = save_track_at_quality(&api, &dir.0, &track(), Naming::Plain, true, 0, "test", &AtomicBool::new(false)).unwrap();
            worker.join().unwrap();
            assert!(saved.ends_with("Исполнитель - Песня.flac"));
            let bytes = fs::read(&saved).unwrap();
            assert_eq!(inspect_file(&saved, true).unwrap(), "flac");
            for tag in ["TITLE=Песня", "ARTIST=Исполнитель"] {
                assert!(bytes.windows(tag.len()).any(|x| x == tag.as_bytes()));
            }
            let decode = |bytes| crate::audio::decode::Decoded::open(std::io::Cursor::new(bytes)).unwrap().collect::<Vec<_>>();
            assert_eq!(decode(first.to_vec()), decode(bytes));
            assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        }
    }

    #[test]
    fn bad_flac_falls_back_to_real_mp3_with_id3() {
        let dir = Temp::new();
        let (api, worker) = local_download(b"<html>not an audio file</html>", true);
        let saved = save_track_at_quality(&api, &dir.0, &track(), Naming::Plain, true, 0, "test", &AtomicBool::new(false)).unwrap();
        worker.join().unwrap();
        assert!(saved.ends_with("Исполнитель - Песня.mp3"));
        assert_eq!(inspect_file(&saved, false).unwrap(), "mp3");
        assert!(fs::read(&saved).unwrap().starts_with(b"ID3"));
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn no_replacement_or_temporary_files_on_publication_failure() {
        let dir = Temp::new();
        let path = dir.0.join("Исполнитель - Песня.flac");
        fs::write(&path, "original").unwrap();
        let (api, worker) = local_download(include_bytes!("../../tests/fixtures/flac24.m4a"), false);
        assert!(save_track_at_quality(&api, &dir.0, &track(), Naming::Plain, true, 0, "test", &AtomicBool::new(false)).is_err());
        worker.join().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn truncated_id3_invalid_audio_and_cancellation() {
        let dir = Temp::new();
        let bad = dir.0.join("bad");
        for bytes in [&b"ID3\x03\x00\x00\x7f\x7f\x7f\x7fabcdef"[..], b"<html>Access denied</html>", b"ID3"] {
            fs::write(&bad, bytes).unwrap();
            assert!(inspect_file(&bad, false).is_err());
        }
        let stop = AtomicBool::new(true);
        assert_eq!(retry_wait(&stop, 4).unwrap_err(), STOPPED);
        let api = Api::local_server("http://127.0.0.1:1".to_string());
        assert_eq!(save_track_at_quality(&api, &dir.0, &track(), Naming::Plain, true, 0, "test", &stop).unwrap_err(), STOPPED);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn filenames_fit_utf8_without_splitting_characters() {
        let name = file_name_max(&"З🎤".repeat(90), 120);
        assert!(name.len() <= 240);
        assert!("З🎤".repeat(90).starts_with(&name));
        assert_eq!(file_name_max("Певец - Песня", 120), "Певец - Песня");
        assert_eq!(file_name_max("CON.", 120), "_CON");
    }
}
