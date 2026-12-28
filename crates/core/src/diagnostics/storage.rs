//! Писатель хранит до десяти частей. Снимок фиксирует открытые файлы и их
//! длины, поэтому медленное сохранение в облачный документ не тормозит запись.
use super::MAX_ROW;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

pub(super) const PART_SIZE: u64 = 10_000_000;
const PARTS: [&str; 10] = [
    "events.log", "events.previous.log", "events.2.log", "events.3.log",
    "events.4.log", "events.5.log", "events.6.log", "events.7.log",
    "events.8.log", "events.9.log",
];
const WINDOW: usize = 32 * 1024;
const LINES: usize = 100;

pub(super) fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

// Не следуем за ссылками и не открываем именованные каналы вместо журнала.
fn size(path: &Path) -> io::Result<Option<u64>> {
    let m = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if m.nlink() != 1 { return Err(io::Error::other("Некорректная ссылка журнала")); }
    }
    if !m.is_file() || m.len() > PART_SIZE { return Err(io::Error::other("Некорректная часть журнала")); }
    Ok(Some(m.len()))
}

pub(super) fn append(dir: &Path, data: &[u8], limit: u64) -> io::Result<()> {
    if data.is_empty() { return Ok(()); }
    if data.len() as u64 > limit { return Err(io::Error::other("Пакет превышает размер части")); }
    fs::create_dir_all(dir)?;
    let path = dir.join(PARTS[0]);
    if size(&path)?.unwrap_or(0) + data.len() as u64 > limit {
        // Сначала проверяем все имена. Не сдвигаем предыдущие части, если
        // одна из них подменена каталогом или ссылкой.
        for name in &PARTS[1..] { size(&dir.join(name))?; }
        for pair in PARTS.windows(2).rev() {
            if let Err(e) = fs::rename(dir.join(pair[0]), dir.join(pair[1])) {
                if e.kind() != io::ErrorKind::NotFound { return Err(e); }
            }
        }
    }
    private_options().create(true).append(true).open(path)?.write_all(data)
}

pub(super) fn erase(dir: &Path) -> io::Result<()> {
    let mut failure = None;
    for name in PARTS.into_iter().chain(["log.txt"]) {
        if let Err(e) = fs::remove_file(dir.join(name)) {
            if e.kind() != io::ErrorKind::NotFound { failure = Some(e); }
        }
    }
    failure.map_or(Ok(()), Err)
}

fn stamp(time: &str, template: &[u8]) -> bool {
    time.len() == template.len() && time.bytes().zip(template)
        .all(|(c, &t)| if t == b'0' { c.is_ascii_digit() } else { c == t })
}

// При чтении также проверяем длину, формат и целостность строк из 2.2.
// Оборванная или посторонняя строка не должна попасть в выгрузку.
pub(super) fn recorded(row: &str, errors_only: bool) -> Option<&str> {
    if row.len() > MAX_ROW { return None; }
    let text = row.strip_suffix('\n')?;
    let (time, body) = text.split_once("Z  ")?;
    if stamp(time, b"0000-00-00 00:00:00.000") {
        if !(body.starts_with("ОШИБКА  ") || body.starts_with("ВНИМАНИЕ  ")
            || (!errors_only && body.starts_with("ИНФО  "))) { return None; }
    } else if !stamp(time, b"00.00 00:00:00")
        || (errors_only && !(body.starts_with("Ошибка · ") || body.contains("HTTP 4") || body.contains("HTTP 5"))) {
        return None;
    }
    (body.contains(" · ") && !text.contains(['/', '\\', '@', '=', '?', '&'])
        && !text.contains(char::is_control)).then_some(text)
}

#[derive(Default)]
pub(super) struct Snapshot(Vec<(File, u64)>);

impl Snapshot {
    pub(super) fn open(dir: &Path) -> io::Result<Self> {
        let mut files = Vec::new();
        for name in PARTS {
            let path = dir.join(name);
            if let Some(len) = size(&path)? {
                files.push((File::open(path)?, len));
            }
        }
        Ok(Self(files))
    }

    pub(super) fn bytes(&self) -> u64 {
        self.0.iter().map(|(_, len)| len).sum()
    }

    // Читаем с конца небольшими окнами. Строку на границе двух окон
    // перечитываем целиком в следующей итерации, в том числе для UTF-8.
    pub(super) fn recent(&mut self, errors_only: bool) -> io::Result<String> {
        let mut data = vec![0; WINDOW];
        let mut rows = Vec::with_capacity(LINES);
        for (f, len) in &mut self.0 {
            let mut end = *len;
            while end > 0 {
                let start = end.saturating_sub(WINDOW as u64);
                let block = &mut data[..(end - start) as usize];
                f.seek(SeekFrom::Start(start))?;
                f.read_exact(block)?;
                let offset = if start == 0 { 0 } else {
                    block.iter().position(|b| *b == b'\n').map_or(0, |i| i + 1)
                };
                for row in block[offset..].split_inclusive(|b| *b == b'\n').rev() {
                    if row.len() > MAX_ROW { continue; }
                    if let Some(line) = std::str::from_utf8(row).ok().and_then(|v| recorded(v, errors_only)) {
                        rows.push(line.to_owned());
                        if rows.len() == LINES { return Ok(rows.join("\n")); }
                    }
                }
                end = if offset == block.len() { start } else { start + offset as u64 };
            }
        }
        Ok(rows.join("\n"))
    }

    pub(super) fn export(&mut self, output: impl Write) -> io::Result<u64> {
        let mut out = BufWriter::with_capacity(WINDOW, output);
        let mut count = 0;
        let mut row = Vec::with_capacity(MAX_ROW + 1);
        for (f, len) in self.0.iter_mut().rev() {
            f.rewind()?;
            let mut input = BufReader::with_capacity(WINDOW, f.take(*len));
            let mut partial = false;
            loop {
                row.clear();
                let n = input.by_ref().take(MAX_ROW as u64 + 1).read_until(b'\n', &mut row)?;
                if n == 0 { break; }
                let skip = partial;
                partial = !row.ends_with(b"\n");
                if skip || partial { continue; }
                if std::str::from_utf8(&row).ok().and_then(|v| recorded(v, false)).is_some() {
                    out.write_all(&row)?;
                    count += n as u64;
                }
            }
        }
        out.flush()?;
        Ok(count)
    }
}
