//! Локальная диагностика Android и ПК. В очередь попадают только фиксированные
//! метки, числа и время. Ни диск, ни заполненная очередь не задерживают плеер.
mod storage;
#[cfg(test)]
mod tests;

use chrono::{DateTime, Utc};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};
use storage::{Snapshot, PART_SIZE};

const QUEUE: usize = 2048;
const BATCH: usize = 16 * 1024;
const MAX_ROW: usize = 640;
static DIR: OnceLock<PathBuf> = OnceLock::new();
static WRITER: OnceLock<Option<SyncSender<Command>>> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static MISSED: AtomicU64 = AtomicU64::new(0);

type Field = (&'static str, u64);
const EMPTY: [Field; 4] = [("", 0); 4];

#[derive(Copy, Clone, Eq, PartialEq)]
enum Level {
    Info,
    Warning,
    Error,
}

enum Record {
    Event(Level, &'static str, &'static str, [Field; 4]),
    Fault(&'static Location<'static>, &'static str),
    Http(&'static str, Result<u16, &'static str>, Duration),
}

enum Command {
    Add(SystemTime, Record),
    Flush,
    Finish(SyncSender<()>),
    Read(bool, SyncSender<io::Result<Snapshot>>),
}

/// Вызывается после загрузки настроек, в том числе при отключённой записи.
pub fn init(enabled: bool) {
    DIR.get_or_init(crate::config::dir);
    #[cfg(target_os = "android")]
    let _ = std::fs::remove_file(crate::config::dir().join("log.txt"));
    set_enabled(enabled);
}

/// Статические сведения для сопоставления запусков. Не пишем модель
/// устройства, владельца, состояние авторизации или идентификаторы.
pub fn session(cfg: &crate::config::Config, elapsed: Duration) {
    detail(std::env::consts::OS, std::env::consts::ARCH, &[
        ("Запуск мс", elapsed.as_millis() as u64),
        ("Профиль качества", cfg.quality as u64),
        ("Анимация", cfg.wave_motion as u64),
        ("Экономия", if cfg!(target_os = "android") { cfg.power_saving } else { cfg.mode == "lite" } as u64),
    ]);
    detail("Хранилище", "Настройки", &[
        ("Аудиокэш МБ", if cfg.cache_audio { cfg.audio_cache_mb as u64 } else { 0 }),
        ("Обложки МБ", cfg.cover_cache_mb as u64),
    ]);
}

/// В панике не форматируем payload, который может содержать секреты.
pub fn panic_report(info: &std::panic::PanicHookInfo<'_>) {
    if std::thread::current().name() == Some("diagnostics") { return; }
    let line = info.location().map_or(0, |site| site.line());
    let column = info.location().map_or(0, |site| site.column());
    error("Приложение", "Паника Rust", &[("Строка", line.into()), ("Столбец", column.into())]);
    finish();
}

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled && writer().is_ok(), Ordering::Release);
    if !enabled {
        flush();
    }
}

fn writer() -> io::Result<&'static SyncSender<Command>> {
    // Android может вернуть результат выбора файла до загрузки настроек.
    let dir = DIR.get().ok_or_else(|| io::Error::other("Журнал ещё не инициализирован"))?;
    WRITER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        std::thread::Builder::new().name("diagnostics".into())
            .spawn(move || run(dir, rx)).ok()?;
        Some(tx)
    }).as_ref().ok_or_else(|| io::Error::other("Журнал недоступен"))
}

fn record(entry: Record) {
    if !ENABLED.load(Ordering::Acquire) { return; }
    if let Some(Some(tx)) = WRITER.get() {
        if tx.try_send(Command::Add(SystemTime::now(), entry)).is_err() {
            MISSED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn message(level: Level, area: &'static str, text: &'static str, values: &[Field]) {
    let mut fields = EMPTY;
    for (field, value) in fields.iter_mut().zip(values) {
        *field = *value;
    }
    record(Record::Event(level, area, text, fields));
}

/// Никаких пользовательских строк, идентификаторов, URL или фрагментов ответа.
pub fn event(area: &'static str, text: &'static str) {
    record(Record::Event(Level::Info, area, text, EMPTY));
}

/// До четырёх числовых показателей, например длительность запроса и размер списка.
pub fn detail(area: &'static str, text: &'static str, values: &[Field]) {
    message(Level::Info, area, text, values);
}

pub fn warn(area: &'static str, text: &'static str, values: &[Field]) {
    message(Level::Warning, area, text, values);
}

pub fn error(area: &'static str, text: &'static str, values: &[Field]) {
    message(Level::Error, area, text, values);
}

pub(crate) fn fault(site: &'static Location<'static>, message: &str) {
    if !ENABLED.load(Ordering::Relaxed) { return; }
    // Часть старых сообщений — успешные операции со значком и внешними
    // клиентами. Их исходные строки могут содержать приватные поля.
    let known = if message.starts_with("discord TX ") { Some(("Discord", "Отправка")) }
        else if message.starts_with("discord RX ") { Some(("Discord", "Ответ")) }
        else if message.starts_with("discord OK ") { Some(("Discord", "Подключено")) }
        else if matches!(message, "трей снова доступен" | "значок в трее добавлен") {
            Some(("Окно", "Значок в трее"))
        } else { None };
    if let Some((area, text)) = known { event(area, text); }
    else { record(Record::Fault(site, reason(message))); }
}

/// Совместимость со старыми местами вызова. Исходная ошибка может содержать
/// секреты. Из неё выбираем только категорию, строка никогда не копируется.
pub fn reason(message: &str) -> &'static str {
    if message.contains("timed out") || message.contains("ответил вовремя") || message.contains("таймаут") {
        "Превышено время ожидания"
    } else if message.contains("No space left") || message.contains("недостаточно места") || message.contains("os error 28") {
        "Недостаточно места"
    } else if message.contains("Permission denied") || message.contains("Access is denied") || message.contains("нет доступа") {
        "Доступ запрещён"
    } else if message.contains("No such file") || message.contains("not found") || message.contains("не найден") {
        "Ресурс не найден"
    } else if message.contains("HTTP 401") || message.contains("авторизац") || message.contains("войти") {
        "Нужна авторизация"
    } else if message.contains("HTTP 403") {
        "Сервер отклонил доступ"
    } else if message.contains("HTTP 429") {
        "Лимит запросов"
    } else if message.contains("TLS") || message.contains("certificate") {
        "Защищённое соединение"
    } else if message.contains("соединен") || message.contains("сеть") || message.contains("connect") || message.contains("network") {
        "Ошибка соединения"
    } else if message.contains("JSON") || message.contains("ответ сервера") {
        "Не удалось разобрать ответ"
    } else if message.contains("декод") || message.contains("decode") {
        "Ошибка декодирования"
    } else {
        "Сбой операции"
    }
}

pub(crate) fn http(class: &'static str, status: Result<u16, &'static str>, elapsed: Duration) {
    record(Record::Http(class, status, elapsed));
}

pub fn flush() {
    if let Some(Some(tx)) = WRITER.get() { let _ = tx.try_send(Command::Flush); }
}

/// Ограниченное ожидание только при завершении работы или после паники.
pub fn finish() {
    let Some(Some(tx)) = WRITER.get() else { return };
    let (done, ready) = mpsc::sync_channel(1);
    if tx.try_send(Command::Finish(done)).is_ok() {
        let _ = ready.recv_timeout(Duration::from_millis(350));
    }
}

fn snapshot(clear: bool) -> io::Result<Snapshot> {
    let (reply, result) = mpsc::sync_channel(1);
    writer()?.send(Command::Read(clear, reply)).map_err(|_| io::Error::other("Журнал закрыт"))?;
    result.recv().map_err(io::Error::other)?
}

pub struct Preview {
    pub text: String,
    pub size: String,
    pub megabytes: f32,
}

/// Все операции чтения выполняются рабочим потоком, не писателем и не UI.
pub fn read(clear: bool, errors_only: bool) -> io::Result<Preview> {
    let mut snap = snapshot(clear)?;
    let bytes = snap.bytes();
    let size = if bytes < 1_000_000 {
        format!("{} КБ", bytes.div_ceil(1000))
    } else {
        format!("{:.1} МБ", bytes as f64 / 1e6).replace('.', ",")
    };
    Ok(Preview { text: snap.recent(errors_only)?, size, megabytes: bytes as f32 / 1e6 })
}

/// Без промежуточного файла или большой строки в Rust и Java.
pub fn export_to(output: impl Write) -> io::Result<u64> {
    snapshot(false)?.export(output)
}

/// Сохранять на ПК только в папку, выбранную пользователем. Никогда не
/// перезаписываем существующие файлы даже при двух одновременных экспортах.
pub fn export_folder(dir: &Path) -> io::Result<PathBuf> {
    let mut snap = snapshot(false)?;
    let path = dir.join(format!("RS-log-{}.txt", Utc::now().format("%Y%m%d-%H%M%S-%3f")));
    let out = storage::private_options().create_new(true).open(&path)?;
    if let Err(e) = snap.export(out) {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}

fn line(buffer: &mut String, at: SystemTime, record: Record) {
    let start = buffer.len();
    let timestamp = DateTime::<Utc>::from(at);
    let time = timestamp.format("%Y-%m-%d %H:%M:%S%.3fZ");
    let level = match &record {
        Record::Event(level, ..) => *level,
        Record::Http(_, Ok(200..=399), _) => Level::Info,
        _ => Level::Error,
    };
    let label = match level {
        Level::Info => "ИНФО",
        Level::Warning => "ВНИМАНИЕ",
        Level::Error => "ОШИБКА",
    };
    let _ = write!(buffer, "{time}  {label}  ");
    match record {
        Record::Event(_, area, text, fields) => {
            let _ = write!(buffer, "{area} · {text}");
            for (name, value) in fields {
                if name.is_empty() { break; }
                let _ = write!(buffer, " · {name}: {value}");
            }
            buffer.push('\n');
        }
        Record::Fault(site, category) => {
            let file = site.file().rsplit(['/', '\\']).next().unwrap_or_default();
            let _ = writeln!(buffer, "{category} · {file}:{}", site.line());
        }
        Record::Http(class, result, elapsed) => {
            let ms = elapsed.as_millis();
            let _ = match result {
                Ok(code) => writeln!(buffer, "{class} · HTTP {code} · {ms} мс"),
                Err(kind) => writeln!(buffer, "{class} · {kind} · {ms} мс"),
            };
        }
    }
    if storage::recorded(&buffer[start..], false).is_none() {
        buffer.truncate(start);
    }
}

/// Сигнализируем о переполнении и сбоях накопителя в следующей успешной
/// пачке. Нет циклов повторной записи и роста буфера при нехватке места.
fn commit(dir: &Path, buffer: &mut String, lost: &mut u64) {
    let overflow = MISSED.swap(0, Ordering::Relaxed);
    if overflow > 0 || *lost > 0 {
        line(buffer, SystemTime::now(), Record::Event(Level::Warning, "Журнал", "Пропуски",
            [("Очередь", overflow), ("Запись на диск", *lost), ("", 0), ("", 0)]));
    }
    if buffer.is_empty() { return; }
    if storage::append(dir, buffer.as_bytes(), PART_SIZE).is_err() {
        *lost = lost.saturating_add(overflow).saturating_add(buffer.lines().count() as u64);
    } else {
        *lost = 0;
    }
    buffer.clear();
}

fn run(dir: &Path, rx: Receiver<Command>) {
    let mut buffer = String::new();
    let mut lost = 0;
    while let Ok(mut command) = rx.recv() {
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match command {
                Command::Add(at, entry) => line(&mut buffer, at, entry),
                Command::Flush => break,
                Command::Finish(done) => {
                    commit(dir, &mut buffer, &mut lost);
                    let _ = done.send(());
                    break;
                }
                Command::Read(clear, reply) => {
                    let result = if clear {
                        buffer.clear();
                        lost = 0;
                        MISSED.store(0, Ordering::Relaxed);
                        storage::erase(dir).map(|()| Snapshot::default())
                    } else {
                        commit(dir, &mut buffer, &mut lost);
                        Snapshot::open(dir)
                    };
                    let _ = reply.send(result);
                    break;
                }
            }
            if buffer.len() >= BATCH || Instant::now() >= deadline { break; }
            let Ok(next) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) else { break };
            command = next;
        }
        if !buffer.is_empty() { commit(dir, &mut buffer, &mut lost); }
    }
}
