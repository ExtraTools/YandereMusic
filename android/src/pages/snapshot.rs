//! Последние успешно отрисованные данные для холодного входа. Приватный кэш
//! Android, без токенов, HTTP-ответов, ссылок на аудио и пользовательских файлов.
use super::{collection_blocks, likes_page, Key, LCard, PageData, Track, ARTISTS, TILES};
use crate::Session;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use yamusic_core::config::cache_dir;

const MAX_SIZE: u64 = 12 << 20;
const MAX_AGE: Duration = Duration::from_secs(3 * 24 * 3600);
static COMMIT: Mutex<()> = Mutex::new(());
static LIKES: AtomicU64 = AtomicU64::new(0);
static COLLECTION: AtomicU64 = AtomicU64::new(0);

/// Последний запрос владеет правом публикации, даже если на диске ещё пишется предыдущий.
pub(super) struct WriteTicket(&'static AtomicU64, u64);

pub(super) fn reserve(key: &Key) -> WriteTicket {
    let owner = if *key == Key::Likes { &LIKES } else { &COLLECTION };
    WriteTicket(owner, owner.fetch_add(1, Ordering::AcqRel).wrapping_add(1))
}

struct BoundedFile {
    file: fs::File,
    left: usize,
}

impl Write for BoundedFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() > self.left {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        let count = self.file.write(buf)?;
        self.left -= count;
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

#[derive(Serialize, Deserialize)]
struct Snapshot<T, C, S> {
    uid: S,
    // Необратимый идентификатор текущего входа уже используется у очередей.
    // Снимки 2.2 без него читаются только после подтверждения uid сервисом.
    scope: Option<S>,
    count: S,
    tracks: T,
    artists: C,
    tiles: C,
}

fn path(key: &Key) -> PathBuf {
    cache_dir().join(if *key == Key::Likes { "likes-v1.json" } else { "collection-v1.json" })
}

pub(super) enum Owner<'a> {
    Verified(&'a str),
    Offline(&'a str),
}

pub(super) fn load(key: &Key, owner: Owner<'_>) -> Option<(PageData, Duration, Option<String>)> {
    if matches!(owner, Owner::Verified("") | Owner::Offline("")) { return None; }
    let file = fs::File::open(path(key)).ok()?;
    let meta = file.metadata().ok()?;
    let age = meta.modified().ok()?.elapsed().ok()?;
    if meta.len() > MAX_SIZE || age > MAX_AGE {
        return None;
    }
    let mut buffer = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_SIZE + 1).read_to_end(&mut buffer).ok()?;
    if buffer.len() as u64 > MAX_SIZE {
        return None;
    }
    let (page, scope) = decode(&buffer, key, owner)?;
    Some((page, age, scope))
}

fn decode(buffer: &[u8], key: &Key, owner: Owner<'_>) -> Option<(PageData, Option<String>)> {
    let saved: Snapshot<Vec<Track>, Vec<LCard>, String> = serde_json::from_slice(buffer).ok()?;
    let allowed = match owner {
        Owner::Verified(uid) => !uid.is_empty() && saved.uid == uid,
        Owner::Offline(scope) => !scope.is_empty() && saved.scope.as_deref() == Some(scope),
    };
    if !allowed || saved.uid.is_empty() || saved.tracks.len() > 12_000 {
        return None;
    }
    let page = match key {
        Key::Likes => likes_page(saved.tracks.into()),
        Key::Collection if saved.tracks.len() <= 3 && saved.tiles.len() == 6 => {
            collection_blocks(saved.count, saved.tracks, saved.artists, saved.tiles)
        }
        _ => return None,
    };
    Some((page, saved.scope))
}

fn encode<'a>(data: &'a PageData, uid: &'a str, scope: Option<&'a str>) -> Snapshot<&'a [Track], &'a [LCard], &'a str> {
    let cards = |kind| data.head.iter().find(|b| b.kind == kind).map(|b| b.cards.as_slice()).unwrap_or_default();
    Snapshot {
        uid,
        scope,
        count: data.head.first().map(|b| b.subtitle.as_str()).unwrap_or_default(),
        tracks: data.tracks(),
        artists: cards(ARTISTS),
        tiles: cards(TILES),
    }
}

// Запись только на рабочем потоке. На последнем шаге повторно проверяем
// владельца окна, чтобы старый ответ не вернул данные после выхода.
pub(super) fn save(ticket: WriteTicket, session: Session, key: &Key, uid: &str, scope: Option<&str>, data: &PageData) {
    if uid.is_empty() || !session.active() || data.tracks().len() > 12_000 {
        return;
    }
    let path = path(key);
    let temp = path.with_extension(format!("tmp-{}-{}", session.0, ticket.1));
    let write = || -> std::io::Result<()> {
        fs::create_dir_all(cache_dir())?;
        let mut out = BufWriter::new(BoundedFile { file: fs::File::create(&temp)?, left: MAX_SIZE as usize });
        serde_json::to_writer(&mut out, &encode(data, uid, scope))?;
        out.flush()?;
        drop(out);
        let _lock = COMMIT.lock().unwrap();
        if session.active() && ticket.0.load(Ordering::Acquire) == ticket.1 {
            fs::rename(&temp, path)?;
        }
        Ok(())
    };
    let _ = write();
    let _ = fs::remove_file(temp);
}

pub(super) fn clear() {
    let keys = [Key::Collection, Key::Likes].map(|key| (reserve(&key), key));
    // Не ждём завершения ввода-вывода в UI. Если новый аккаунт уже начал
    // сверку, его файл удалять нельзя. Чтение дополнительно проверяет uid.
    let _ = std::thread::Builder::new().name("library-clear".into()).spawn(move || {
        let _lock = COMMIT.lock().unwrap();
        for (ticket, key) in keys {
            if ticket.0.load(Ordering::Acquire) == ticket.1 {
                let _ = fs::remove_file(path(&key));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::collection;
    use yamusic_core::api;

    #[test]
    fn private_snapshot_checks_owner_and_handles_corruption() {
        let t = api::parse_track(&serde_json::json!({"id":131, "title":"Море", "artists":[{"name":"Ира"}]})).unwrap();
        let data = likes_page(vec![t.clone()].into());
        let bytes = serde_json::to_vec(&encode(&data, "100", Some("сессия-1"))).unwrap();
        let (page, scope) = decode(&bytes, &Key::Likes, Owner::Verified("100")).unwrap();
        assert_eq!(page.tracks(), data.tracks());
        assert_eq!(scope.as_deref(), Some("сессия-1"));
        for uid in ["", "101"] {
            assert!(decode(&bytes, &Key::Likes, Owner::Verified(uid)).is_none());
        }
        assert_eq!(decode(&bytes, &Key::Likes, Owner::Offline("сессия-1")).unwrap().0.tracks(), data.tracks());
        for scope in ["", "100", "другой аккаунт"] {
            assert!(decode(&bytes, &Key::Likes, Owner::Offline(scope)).is_none());
        }
        let mut old = serde_json::to_value(encode(&data, "100", None)).unwrap();
        old.as_object_mut().unwrap().remove("scope");
        let old = serde_json::to_vec(&old).unwrap();
        assert!(decode(&old, &Key::Likes, Owner::Offline("сессия-1")).is_none());
        let (page, scope) = decode(&old, &Key::Likes, Owner::Verified("100")).unwrap();
        assert_eq!(page.tracks(), data.tracks());
        assert!(scope.is_none());
        assert!(decode(&bytes[..bytes.len() - 3], &Key::Likes, Owner::Verified("100")).is_none());
        let page = collection(api::Collection { likes_count: 409, likes_preview: vec![t], ..Default::default() });
        let saved = serde_json::to_vec(&encode(&page, "100", None)).unwrap();
        let (result, _) = decode(&saved, &Key::Collection, Owner::Verified("100")).unwrap();
        assert_eq!(result.head[0].subtitle, "409 треков");
        assert_eq!(result.tracks(), data.tracks());
    }
}
