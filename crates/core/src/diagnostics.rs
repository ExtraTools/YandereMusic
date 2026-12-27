//! Локальный журнал Android и ПК. В очереди только метки из кода, числа и время.
//! Поток интерфейса не форматирует строки и не ждёт ни диска, ни свободного места в очереди.

use chrono::{DateTime, Utc};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write as _};
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

const CURRENT: &str = "events.log";
const PREVIOUS: &str = "events.previous.log";
const LIMIT: u64 = 128 * 1024;
const LINES: usize = 100;
const QUEUE: usize = 128;
static DIR: OnceLock<PathBuf> = OnceLock::new();
static WRITER: OnceLock<Option<SyncSender<Command>>> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);

enum Record {
    Event(&'static str, &'static str),
    Fault(&'static Location<'static>),
    Http(&'static str, Result<u16, &'static str>, Duration),
}

enum Command {
    Add(SystemTime, Record),
    Flush,
    Finish(SyncSender<()>),
    Read(View, SyncSender<io::Result<String>>),
}

enum View {
    Recent,
    Export,
    Clear,
}

/// Вызвать после загрузки настроек на рабочем потоке, даже при отключённой записи.
pub fn init(enabled: bool) {
    // Старый журнал мог содержать адреса, имена файлов и ответы сервера. Не импортируем его.
    DIR.get_or_init(crate::config::dir);
    #[cfg(target_os = "android")]
    let _ = fs::remove_file(crate::config::dir().join("log.txt"));
    set_enabled(enabled);
}

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled && writer().is_ok(), Ordering::Release);
    if !enabled {
        flush();
    }
}

fn writer() -> io::Result<&'static SyncSender<Command>> {
    // После перезапуска процесса Android может вернуть результат выбора файла
    // до загрузки настроек. Не создаём в этот момент журнал во временной папке.
    let dir = DIR.get().ok_or_else(|| io::Error::other("Журнал ещё не инициализирован"))?;
    WRITER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        std::thread::Builder::new().name("diagnostics".into())
            .spawn(move || run(dir, rx)).ok()?;
        Some(tx)
    }).as_ref().ok_or_else(|| io::Error::other("Журнал недоступен"))
}

fn record(entry: Record) {
    if ENABLED.load(Ordering::Acquire) {
        if let Some(Some(tx)) = WRITER.get() {
            // При перегрузке пропускаем событие, чтобы не задерживать звук и интерфейс.
            let _ = tx.try_send(Command::Add(SystemTime::now(), entry));
        }
    }
}

/// Только фиксированные метки. Пользовательские строки, URL и ошибки сюда не передаём.
pub fn event(area: &'static str, text: &'static str) {
    record(Record::Event(area, text));
}

pub(crate) fn fault(location: &'static Location<'static>) {
    record(Record::Fault(location));
}

pub(crate) fn http(class: &'static str, status: Result<u16, &'static str>, elapsed: Duration) {
    record(Record::Http(class, status, elapsed));
}

/// При сворачивании не ждём подтверждения от накопителя.
pub fn flush() {
    if let Some(Some(tx)) = WRITER.get() {
        let _ = tx.try_send(Command::Flush);
    }
}

/// При закрытии процесса на ПК ждём только подтверждение записи, не читаем журнал.
pub fn finish() {
    let Some(Some(tx)) = WRITER.get() else { return };
    let (done, ready) = mpsc::sync_channel(1);
    if tx.try_send(Command::Finish(done)).is_ok() {
        let _ = ready.recv_timeout(Duration::from_millis(350));
    }
}

/// Запрос через ту же очередь учитывает записи в буфере. Вызывать вне потока интерфейса.
pub fn read(clear: bool) -> io::Result<String> {
    query(if clear { View::Clear } else { View::Recent })
}

/// Снимок обеих частей по порядку записи, только после выбора файла пользователем.
/// Вызов блокирующий. Писатель освобождается до передачи данных в Android.
pub fn export() -> io::Result<String> {
    query(View::Export)
}

fn query(view: View) -> io::Result<String> {
    let (reply, result) = mpsc::sync_channel(1);
    writer()?.send(Command::Read(view, reply)).map_err(io::Error::other)?;
    result.recv().map_err(io::Error::other)?
}

fn line(buffer: &mut String, at: SystemTime, record: Record) {
    let timestamp = DateTime::<Utc>::from(at);
    let time = timestamp.format("%d.%m %H:%M:%SZ");
    match record {
        Record::Event(area, text) => {
            if area.len() + text.len() <= 256 && !area.contains(char::is_control) && !text.contains(char::is_control) {
                let _ = writeln!(buffer, "{time}  {area} · {text}");
            }
        }
        Record::Fault(site) => {
            let file = site.file().rsplit(['/', '\\']).next().unwrap_or_default();
            let kind = if cfg!(target_os = "android") { "Ошибка" } else { "Событие" };
            let _ = writeln!(buffer, "{time}  {kind} · {file}:{}", site.line());
        }
        Record::Http(class, result, elapsed) => {
            let ms = elapsed.as_millis();
            let _ = match result {
                Ok(code) => writeln!(buffer, "{time}  {class} · HTTP {code} · {ms} мс"),
                Err(kind) => writeln!(buffer, "{time}  {class} · {kind} · {ms} мс"),
            };
        }
    }
}

fn run(dir: &Path, rx: Receiver<Command>) {
    let mut buffer = String::new();
    let mut failure = None;
    // Без событий спим бессрочно. Единственный таймер ограничивает задержку записи пачки.
    while let Ok(mut command) = rx.recv() {
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match command {
                Command::Add(at, entry) => line(&mut buffer, at, entry),
                Command::Flush => break,
                Command::Finish(done) => {
                    if let Err(e) = append(dir, &buffer) { failure = Some(e); }
                    buffer.clear();
                    let _ = done.send(());
                    break;
                }
                Command::Read(view, reply) => {
                    let result = if matches!(view, View::Clear) {
                        failure = None;
                        erase(dir).map(|()| String::new())
                    } else {
                        append(dir, &buffer)
                            .and_then(|()| failure.take().map_or(Ok(()), Err))
                            .and_then(|()| snapshot(dir, view))
                    };
                    buffer.clear();
                    let _ = reply.send(result);
                    break;
                }
            }
            if buffer.len() >= 8192 || Instant::now() >= deadline {
                break;
            }
            let Ok(next) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) else { break };
            command = next;
        }
        if let Err(e) = append(dir, &buffer) {
            failure = Some(e);
        }
        buffer.clear();
    }
}

fn append(dir: &Path, data: &str) -> io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    let path = dir.join(CURRENT);
    if fs::metadata(&path).is_ok_and(|m| m.len() + data.len() as u64 > LIMIT) {
        fs::rename(&path, dir.join(PREVIOUS))?;
    }
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.create(true).append(true).open(path)?.write_all(data.as_bytes())
}

// Не выдаём произвольный файл вместо журнала и отбрасываем оборванную последнюю
// строку. Источник данных — только Record, старый log.txt в выборку не попадает.
fn recorded(row: &str) -> Option<&str> {
    let text = row.strip_suffix('\n')?;
    let (time, body) = text.split_once("Z  ")?;
    (time.len() == 14 && text.len() <= 384 && body.contains(" · ")
        && !text.contains(['/', '\\', '@', '=', '?']) && !text.contains(char::is_control))
        .then_some(text)
}

fn snapshot(dir: &Path, view: View) -> io::Result<String> {
    let export = matches!(view, View::Export);
    let mut result = String::new();
    let mut left = LINES;
    for name in if export { [PREVIOUS, CURRENT] } else { [CURRENT, PREVIOUS] } {
        let mut data = String::new();
        match File::open(dir.join(name)) {
            Ok(f) => f.take(LIMIT).read_to_string(&mut data)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let rows = data.split_inclusive('\n').filter_map(recorded);
        if export {
            // Сохраняем исходные переводы строк. В сумме не более двух частей по LIMIT байт.
            for row in rows {
                result.push_str(row);
                result.push('\n');
            }
        } else {
            for row in rows.rev() {
                if !result.is_empty() {
                    result.push('\n');
                }
                result.push_str(row);
                left -= 1;
                if left == 0 {
                    return Ok(result);
                }
            }
        }
    }
    Ok(result)
}

fn erase(dir: &Path) -> io::Result<()> {
    for name in [CURRENT, PREVIOUS, "log.txt"] {
        if let Err(e) = fs::remove_file(dir.join(name)) {
            if e.kind() != io::ErrorKind::NotFound {
                return Err(e);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn diagnostics_defaults_and_opt_out() {
        let old: Config = serde_json::from_str("{}").unwrap();
        assert!(old.diagnostics);
        let disabled: Config = serde_json::from_str(r#"{"diagnostics": false}"#).unwrap();
        assert!(!disabled.diagnostics);
        assert_eq!(serde_json::to_value(disabled).unwrap()["diagnostics"], false);
    }

    #[test]
    fn diagnostics_no_paths_or_injected_lines() {
        let mut text = String::new();
        line(&mut text, SystemTime::UNIX_EPOCH, Record::Fault(Location::caller()));
        line(&mut text, SystemTime::UNIX_EPOCH, Record::Http("API", Ok(503), Duration::from_millis(37)));
        line(&mut text, SystemTime::UNIX_EPOCH, Record::Event("Сеть", "перенос\nновая строка"));
        assert!(!text.contains(['/', '\\']));
        assert!(text.contains(" · diagnostics.rs:"));
        assert!(text.contains("API · HTTP 503 · 37 мс"));
        assert_eq!(text.lines().count(), 2);
        assert!(recorded("01.01 00:00:00Z  Сеть · https://host/token\n").is_none());
        assert!(recorded("01.01 00:00:00Z  Ошибка · /tmp/private\n").is_none());
        assert!(recorded("01.01 00:00:00Z  Тест · обрыв").is_none());
    }

    #[test]
    fn diagnostics_rotation_and_ordered_clear() {
        let dir = std::env::temp_dir().join(format!("ym-journal-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        erase(&dir).unwrap();
        assert!(snapshot(&dir, View::Recent).unwrap().is_empty());
        fs::write(dir.join("log.txt"), "legacy").unwrap();
        let mut data = String::new();
        for i in 0..100 {
            line(&mut data, SystemTime::UNIX_EPOCH, Record::Http("API", Ok(200), Duration::from_millis(i)));
        }
        fs::write(dir.join(CURRENT), format!("{}\n{data}", "x".repeat(LIMIT as usize - data.len() - 1))).unwrap();
        std::thread::scope(|scope| {
            let (tx, rx) = mpsc::sync_channel(QUEUE);
            scope.spawn(|| run(&dir, rx));
            let push = |label| tx.send(Command::Add(SystemTime::now(), Record::Event("Тест", label))).unwrap();
            let query = |view| {
                let (reply, result) = mpsc::sync_channel(1);
                tx.send(Command::Read(view, reply)).unwrap();
                result.recv().unwrap().unwrap()
            };
            push("первое");
            tx.send(Command::Flush).unwrap();
            push("второе");
            let recent = query(View::Recent);
            let rows = recent.lines().collect::<Vec<_>>();
            assert_eq!(rows.len(), 100);
            assert!(rows[0].ends_with("второе") && rows[1].ends_with("первое"));
            assert!(rows[2].ends_with("· 99 мс"));
            assert!(rows[99].ends_with("· 2 мс"));
            assert_eq!(fs::metadata(dir.join(PREVIOUS)).unwrap().len(), LIMIT);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(fs::metadata(dir.join(CURRENT)).unwrap().permissions().mode() & 0o777, 0o600);
            }
            push("третье");
            let all = query(View::Export);
            assert!(all.len() as u64 <= 2 * LIMIT);
            assert!(all.starts_with(&data) && !all.contains("legacy"));
            assert!(all.find("первое").unwrap() < all.find("второе").unwrap());
            assert!(all.ends_with("третье\n"));
            push("очистить и буфер");
            assert!(query(View::Clear).is_empty());
            assert!(query(View::Recent).is_empty());
            assert!(query(View::Export).is_empty());
        });
        fs::remove_dir(dir).unwrap();
    }
}
