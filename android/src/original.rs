//! Шрифты и шейдер волны берутся из установленной Яндекс Музыки, как на десктопе из
//! app.asar: в репозитории их нет. APK — обычный zip, читаем из него только нужные файлы.

use yamusic_core::config::log;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const PACKAGE: &str = "ru.yandex.music";

struct Entry {
    header: u64,
    method: u16,
    packed: u64,
    size: u64,
}

pub struct Apk {
    file: File,
    entries: HashMap<String, Entry>,
    stamp: u64,
}

impl Apk {
    /// APK официального приложения, если оно установлено.
    pub fn open_installed() -> Option<Apk> {
        let path = crate::sys::package_path(PACKAGE)?;
        let apk = Apk::open(&path);
        if apk.is_none() {
            log(format!("не прочитался {}", path.display()));
        }
        apk
    }

    fn open(path: &Path) -> Option<Apk> {
        let mut file = File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        // Конец центрального каталога — в последних 64 КБ (плюс 22 байта самой записи).
        let tail_len = len.min(65_557);
        file.seek(SeekFrom::Start(len - tail_len)).ok()?;
        let mut tail = vec![0u8; tail_len as usize];
        file.read_exact(&mut tail).ok()?;
        let eocd = tail.windows(4).rposition(|w| w == [0x50, 0x4b, 0x05, 0x06])?;
        tail.get(eocd..eocd + 22)?;
        let u16_at = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        let u32_at = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let count = u16_at(&tail, eocd + 10) as usize;
        let dir_size = u32_at(&tail, eocd + 12) as usize;
        let dir_offset = u32_at(&tail, eocd + 16) as u64;

        if dir_size > 32 << 20 || dir_offset + dir_size as u64 > len {
            return None;
        }
        let mut dir = vec![0u8; dir_size];
        file.seek(SeekFrom::Start(dir_offset)).ok()?;
        file.read_exact(&mut dir).ok()?;
        // В современных APK тысячи ресурсов с сокращёнными именами. Индекс
        // оставляем только для шрифтов, векторов и байткода. Сумма размеров
        // нужна для совместимости с уже сохранённым фоном версии 1.9.
        let mut stamp = 0u64;
        let mut entries = HashMap::with_capacity(count.min(128));
        let mut at = 0;
        while at + 46 <= dir.len() && u32_at(&dir, at) == 0x0201_4b50 {
            let name_len = u16_at(&dir, at + 28) as usize;
            let extra_len = u16_at(&dir, at + 30) as usize;
            let comment_len = u16_at(&dir, at + 32) as usize;
            let name = dir.get(at + 46..at + 46 + name_len)?;
            let size = u32_at(&dir, at + 24) as u64;
            stamp += size;
            if name.starts_with(b"res/font/") || name.starts_with(b"res/drawable") && name.ends_with(b".xml")
                || name.starts_with(b"classes") && name.ends_with(b".dex") {
                entries.insert(String::from_utf8_lossy(name).into_owned(), Entry {
                    header: u32_at(&dir, at + 42) as u64,
                    method: u16_at(&dir, at + 10),
                    packed: u32_at(&dir, at + 20) as u64,
                    size,
                });
            }
            at += 46 + name_len + extra_len + comment_len;
        }
        Some(Apk { file, entries, stamp })
    }

    fn stream(&mut self, name: &str) -> Option<Box<dyn Read + '_>> {
        let e = self.entries.get(name)?;
        let limit = if name.ends_with(".dex") { 64 << 20 } else { 8 << 20 };
        if e.size > limit || e.packed > limit { return None; }
        let mut head = [0u8; 30];
        self.file.seek(SeekFrom::Start(e.header)).ok()?;
        self.file.read_exact(&mut head).ok()?;
        if &head[..4] != b"PK\x03\x04" { return None; }
        let skip = u16::from_le_bytes([head[26], head[27]]) as u64 + u16::from_le_bytes([head[28], head[29]]) as u64;
        self.file.seek(SeekFrom::Start(e.header + 30 + skip)).ok()?;
        let packed = (&mut self.file).take(e.packed);
        match e.method {
            0 if e.packed == e.size => Some(Box::new(packed)),
            8 => Some(Box::new(flate2::read::DeflateDecoder::new(packed).take(e.size + 1))),
            _ => None,
        }
    }

    fn read(&mut self, name: &str) -> Option<Vec<u8>> {
        let size = self.entries.get(name)?.size;
        let mut stream = self.stream(name)?;
        let mut bytes = Vec::with_capacity(size as usize);
        stream.read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 == size).then_some(bytes)
    }

    /// Векторная иконка `res/drawable*/<name>.xml` в виде SVG.
    pub fn icon(&mut self, name: &str) -> Option<String> {
        let suffix = format!("/{name}.xml");
        let path = self.entries.keys().find(|k| k.starts_with("res/drawable") && k.ends_with(&suffix))?.clone();
        let svg = crate::vector::to_svg(&self.read(&path)?);
        if svg.is_none() {
            log(format!("иконка {name} не разобралась"));
        }
        svg
    }

    fn dex_names(&self) -> Vec<String> {
        let mut names: Vec<String> =
            self.entries.keys().filter(|n| n.starts_with("classes") && n.ends_with(".dex")).cloned().collect();
        // В старших dex код приложения, а не библиотек: шейдер найдётся быстрее.
        names.sort_by_cached_key(|n| {
            let number = n.trim_start_matches("classes").trim_end_matches(".dex");
            std::cmp::Reverse(number.parse::<u32>().unwrap_or(1))
        });
        names
    }
}

const FONTS: &[&str] = &[
    "res/font/ys_text_regular.ttf",
    "res/font/ys_text_medium.ttf",
    "res/font/ys_text_bold.ttf",
    "res/font/ys_display_medium.ttf",
    "res/font/ys_display_bold.ttf",
    "res/font/ym_headline_bold_font.ttf",
    "res/font/ym_headline_black_font.otf",
];

pub fn fonts(apk: &mut Apk) -> Vec<Vec<u8>> {
    FONTS.iter().filter_map(|name| apk.read(name)).collect()
}

/// Фрагментный шейдер «Моей волны» из байткода приложения. Строки dex хранятся как есть,
/// поэтому шейдер ищется по своему тексту. Найденный кладётся в кэш, чтобы не разжимать
/// мегабайты dex при каждом запуске.
pub fn wave_shader(apk: &mut Apk) -> Option<String> {
    let stamp = apk.stamp;
    let cached = crate::config::cache_dir().join(format!("wave-{stamp:x}.frag"));
    if let Ok(s) = std::fs::read_to_string(&cached) {
        return Some(s);
    }
    for name in apk.dex_names() {
        if let Some(src) = apk.stream(&name).and_then(find_shader) {
            let _ = std::fs::create_dir_all(crate::config::cache_dir());
            let tmp = cached.with_extension("part");
            if std::fs::write(&tmp, &src).is_ok() { let _ = std::fs::rename(tmp, &cached); }
            return Some(src);
        }
    }
    log("шейдер волны в приложении не найден");
    None
}

/// Новый вариант шейдера (с vBlobsAlpha и градиентом фона) — его оригинал и включает.
fn find_shader(mut input: impl Read) -> Option<String> {
    const MARK: &[u8] = b"uniform float vBlobsAlpha;";
    const START: &[u8] = b"precision highp float;";
    const CHUNK: usize = 64 * 1024;
    const MAX_SOURCE: usize = 256 * 1024;
    // Маркер и начало строки могут оказаться по разные стороны границы чтения.
    const CARRY: usize = 256 + MARK.len() - 1;
    let mut buffer = vec![0; CARRY + CHUNK];
    let mut tail = 0;
    loop {
        let n = input.read(&mut buffer[tail..]).ok()?;
        if n == 0 { return None; }
        let len = tail + n;
        let part = &buffer[..len];
        if let Some(mark) = part.windows(MARK.len()).position(|w| w == MARK) {
            let from = mark.saturating_sub(256);
            let start = from + part[from..mark].windows(START.len()).rposition(|w| w == START)?;
            let mut source = part[start..].to_vec();
            if !source.contains(&0) {
                // Читаем хвост только найденной строки, не весь оставшийся DEX.
                use std::io::BufRead;
                let rest = input.take((MAX_SOURCE - source.len()) as u64);
                std::io::BufReader::new(rest).read_until(0, &mut source).ok()?;
            }
            source.truncate(source.iter().position(|&b| b == 0)?);
            let src = String::from_utf8(source).ok()?;
            return (src.contains("void main()") && src.contains("vColor[6]")).then_some(src);
        }
        tail = len.min(CARRY);
        buffer.copy_within(len - tail..len, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn search_handles_fragmented_and_compressed_input() {
        let shader = "precision highp float;\nuniform float vBlobsAlpha;\nvec4 vColor[6]; void main() {}";
        for start in [0, 65535, 65536 - 29, 65536 - shader.len(), 130_000] {
            let mut data = vec![7; start];
            data.extend(shader.as_bytes());
            data.extend([0, 7, 7]);
            assert_eq!(find_shader(data.as_slice()).as_deref(), Some(shader));
            let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(&data).unwrap();
            let wire = encoder.finish().unwrap();
            assert_eq!(find_shader(flate2::read::DeflateDecoder::new(wire.as_slice())).as_deref(), Some(shader));
            assert!(find_shader(&data[..data.len() - 3]).is_none());
        }
    }

    #[test]
    fn shader_is_bounded_even_if_terminator_is_missing() {
        let mut bytes = b"precision highp float;uniform float vBlobsAlpha; vColor[6]; void main(){}".to_vec();
        bytes.resize(300_000, 32);
        bytes.push(0);
        assert!(find_shader(bytes.as_slice()).is_none());
    }
}
