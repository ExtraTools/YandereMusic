//! Обложки из файлов, записанных через data::tags. Читаем только видимые строки
//! в обычной очереди изображений, без сетевого запроса и второй копии на диске.
use super::MAX_BYTES;
use std::io::{BufReader, Read};

type Resolver = fn(&str) -> Option<std::fs::File>;
pub static LOCAL_ART: std::sync::OnceLock<Resolver> = std::sync::OnceLock::new();

pub(super) fn fetch(key: &str) -> Option<Vec<u8>> {
    picture(BufReader::new(LOCAL_ART.get()?(key)?))
}

fn word(bytes: &[u8]) -> Option<usize> {
    Some(u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize)
}

fn block(src: &mut impl Read, len: usize) -> Option<Vec<u8>> {
    if len == 0 || len > MAX_BYTES { return None; }
    let mut body = Vec::new();
    src.take(len as u64).read_to_end(&mut body).ok()?;
    (body.len() == len).then_some(body)
}

fn picture(mut src: impl Read) -> Option<Vec<u8>> {
    let mut head = [0; 10];
    src.read_exact(&mut head[..4]).ok()?;
    if &head[..4] == b"fLaC" {
        let mut budget = MAX_BYTES;
        for _ in 0..64 {
            src.read_exact(&mut head[..4]).ok()?;
            let n = word(&head)? & 0x00ff_ffff;
            budget = budget.checked_sub(n + 4)?;
            if head[0] & 127 == 6 {
                let body = block(&mut src, n)?;
                let mut tail = body.get(4..)?;
                for _ in 0..2 {
                    // Тип MIME и описание.
                    tail = tail.get(4usize.checked_add(word(tail)?)?..)?;
                }
                let len = word(tail.get(16..)?)?;
                let data = tail.get(20..)?;
                return (len > 0 && len == data.len()).then(|| data.to_vec());
            }
            if head[0] & 128 != 0 { return None; }
            if std::io::copy(&mut src.by_ref().take(n as u64), &mut std::io::sink()).ok()? != n as u64 { return None; }
        }
        return None;
    }
    if &head[..4] != b"ID3\x03" { return None; }
    src.read_exact(&mut head[4..]).ok()?;
    if head[5] != 0 { return None; }
    let len = crate::data::tags::existing_id3_len(&head).checked_sub(10)?;
    let bytes = block(&mut src, len)?;
    let mut rest = bytes.as_slice();
    while rest.len() >= 10 {
        let size = word(&rest[4..])?;
        let body = rest.get(10..10 + size)?;
        if &rest[..4] == b"APIC" && body.first() == Some(&0) {
            let mime = body[1..].iter().position(|&b| b == 0)?;
            let description = body.get(mime + 3..)?;
            let end = description.iter().position(|&b| b == 0)?;
            return Some(description.get(end + 1..)?.to_vec());
        }
        rest = rest.get(10 + size..)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::tags::{self, Tags};

    #[test]
    fn both_local_formats_roundtrip_and_reject_truncation() {
        let cover = b"\xff\xd8\xfftest";
        let t = Tags { title: "Заря", artist: "Город", album: "", year: None, track: None, cover: Some(cover) };
        let mut flac = b"fLaC".to_vec();
        for (kind, body) in tags::flac_blocks(&t, "RS") {
            flac.push(kind);
            flac.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
            flac.extend(body);
        }
        for bytes in [tags::id3(&t), flac] {
            assert_eq!(picture(&bytes[..]).as_deref(), Some(cover.as_slice()));
            for len in 0..bytes.len() { assert!(picture(&bytes[..len]).is_none()); }
        }
        assert!(picture(&b"ID3\x03\x00\x00\x7f\x7f\x7f\x7f"[..]).is_none());
        assert!(picture(&b"fLaC\x86\xff\xff\xff"[..]).is_none());
    }
}
