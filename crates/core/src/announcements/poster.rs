//! Постер из локального редактора. Приложение не исполняет удалённый HTML.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};

const MAX_BYTES: usize = 120 * 1024;
const SIZE: (u32, u32) = (720, 792);

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Poster {
    bytes: Arc<[u8]>,
    pixels: Arc<OnceLock<Option<image::RgbImage>>>,
}

impl PartialEq for Poster {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.bytes, &other.bytes) || self.bytes == other.bytes
    }
}

impl From<Poster> for String {
    fn from(p: Poster) -> Self {
        STANDARD.encode(p.bytes)
    }
}

impl TryFrom<String> for Poster {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() > MAX_BYTES / 3 * 4 {
            return Err("слишком большой постер");
        }
        let b = STANDARD.decode(value).map_err(|_| "ошибка base64")?;
        // Единственный чанк VP8, без анимации, метаданных или внешних ссылок.
        if b.len() < 30 || &b[..4] != b"RIFF" || &b[8..16] != b"WEBPVP8 " {
            return Err("ожидается WebP VP8");
        }
        let chunk = u32::from_le_bytes(b[16..20].try_into().unwrap()) as usize;
        if u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize != b.len() - 8
            || chunk > b.len() - 20
            || chunk + (chunk & 1) != b.len() - 20
            || b[20] & 1 != 0
            || b[23..26] != [0x9d, 0x01, 0x2a]
            || u16::from_le_bytes([b[26], b[27]]) as u32 != SIZE.0
            || u16::from_le_bytes([b[28], b[29]]) as u32 != SIZE.1
        {
            return Err("нужен один кадр 720 × 792");
        }
        Ok(Self {
            bytes: b.into(),
            pixels: Arc::default(),
        })
    }
}

impl Poster {
    // Только из рабочего потока и только для своей платформы. При HTTP 304
    // повторно используем уже декодированный буфер, при ошибке остаётся текст.
    pub(super) fn prepare(&self) {
        self.pixels.get_or_init(|| {
            image::load_from_memory_with_format(&self.bytes, image::ImageFormat::WebP)
                .ok()
                .filter(|img| (img.width(), img.height()) == SIZE)
                .map(image::DynamicImage::into_rgb8)
        });
    }

    pub fn pixels(&self) -> Option<&image::RgbImage> {
        self.pixels.get()?.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_external_and_unbounded_content() {
        for s in [
            "https://example.org/a".into(),
            "data:image/webp;base64,AA==".into(),
            STANDARD.encode([0; 30]),
            STANDARD.encode([0; MAX_BYTES + 1]),
        ] {
            assert!(Poster::try_from(s).is_err());
        }
    }

    #[test]
    fn rejects_wrong_size_extra_chunks_and_animation() {
        let header = *b"RIFF\x16\0\0\0WEBPVP8 \x0a\0\0\0\x10\0\0\x9d\x01\x2a\xd0\x02\x18\x03";
        for index in [4, 15, 16, 20, 23, 26, 29] {
            let mut b = header;
            b[index] ^= 1;
            assert!(Poster::try_from(STANDARD.encode(b)).is_err());
        }
        let truncated = Poster::try_from(STANDARD.encode(header)).unwrap();
        truncated.prepare();
        assert!(truncated.pixels().is_none());
    }
}
