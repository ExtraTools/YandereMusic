use super::*;
use crate::config::Config;
use std::fs;


struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("rs-log-{}-{name}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) { fs::remove_dir_all(&self.0).unwrap(); }
}

fn example(level: Level, i: u64) -> String {
    let mut text = String::new();
    line(&mut text, SystemTime::UNIX_EPOCH, Record::Event(level, "Тест", "Метка",
        [("Порядок", i), ("", 0), ("", 0), ("", 0)]));
    text
}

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
    let at = SystemTime::UNIX_EPOCH;
    line(&mut text, at, Record::Fault(Location::caller(), reason("No space left /home/name/secret")));
    line(&mut text, at, Record::Http("API", Ok(503), Duration::from_millis(37)));
    for bad in ["перенос\nновая строка", "https://host/secret", "a@b", "token=abc"] {
        line(&mut text, at, Record::Event(Level::Info, "Сеть", bad, EMPTY));
    }
    assert_eq!(text.lines().count(), 2);
    assert!(!text.contains("secret"));
    assert!(text.contains("Недостаточно места · tests.rs:"));
    assert!(text.contains("1970-01-01 00:00:00.000Z  ОШИБКА  API · HTTP 503 · 37 мс"));
    for row in ["01.01 00:00:00Z  Сеть · https://host/token\n", "01.01 00:00:00Z  Ошибка · /tmp/private\n",
        "01.01 00:00:00Z  Тест · обрыв", "00.01 00:00:00Z  Тест · a@b\n", "xxxxxxxxxxxxxxZ  Тест · дата\n"] {
        assert!(storage::recorded(row, false).is_none());
    }
}

#[test]
fn ten_parts_rotate_in_order_and_keep_a_consistent_streaming_snapshot() {
    let d = Temp::new("rotation");
    let dir = &d.0;
    let size = example(Level::Info, 100).len() as u64;
    assert_eq!(PART_SIZE * 10, 100_000_000);
    assert!(storage::append(dir, &[0; 128], 127).is_err());
    let append = |i| storage::append(dir, example(Level::Info, i).as_bytes(), size).unwrap();
    for i in 100..115 { append(i); }
    let mut snap = Snapshot::open(dir).unwrap();
    assert_eq!(snap.bytes(), 10 * size);
    for i in 115..120 { append(i); }
    let mut copy = vec![];
    assert_eq!(snap.export(&mut copy).unwrap(), size * 10);
    assert_eq!(copy, (105..115).map(|i| example(Level::Info, i)).collect::<String>().as_bytes());
    assert_eq!(Snapshot::open(dir).unwrap().recent(false).unwrap().lines().count(), 10);
    assert!(Snapshot::open(dir).unwrap().recent(false).unwrap().starts_with(example(Level::Info,119).trim_end()));
    storage::erase(dir).unwrap();
    assert_eq!(Snapshot::open(dir).unwrap().bytes(), 0);
}

#[test]
fn preview_reads_backwards_across_utf8_boundaries_and_export_skips_corrupt_rows() {
    let d = Temp::new("read");
    let dir = &d.0;
    let legacy = "01.01 00:00:00Z  Сеть · Подключено\n";
    fs::write(dir.join("events.previous.log"), legacy).unwrap();
    let first = example(Level::Warning, 0);
    let mut data = first.clone();
    for i in 1..4407 {
        data.push_str(&example(if i == 4380 { Level::Error } else { Level::Info }, i));
    }
    let mut binary = data.clone().into_bytes();
    binary.extend_from_slice(&[0xff, b'\n']);
    binary.extend_from_slice(&vec![b'a'; 60000]);
    binary.extend_from_slice(b"\nincomplete");
    fs::write(dir.join("events.log"), binary).unwrap();
    let mut snap = Snapshot::open(dir).unwrap();
    let recent = snap.recent(false).unwrap();
    assert_eq!(recent.lines().count(), 100);
    assert_eq!(recent.lines().next(), Some(example(Level::Info, 4406).trim_end()));
    assert_eq!(recent.lines().last(), Some(example(Level::Info, 4307).trim_end()));
    assert_eq!(snap.recent(true).unwrap(), format!("{}{}",example(Level::Error, 4380),first.trim_end()));
    let mut out = vec![];
    snap.export(&mut out).unwrap();
    assert_eq!(out, format!("{legacy}{data}").as_bytes());
}

#[test]
fn diagnostics_ordered_clear_and_immediate_flush() {
    let d = Temp::new("clear");
    let dir = &d.0;
    fs::write(dir.join("log.txt"), "legacy").unwrap();
    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        scope.spawn(|| run(dir, rx));
        let push = |label| tx.send(Command::Add(SystemTime::now(), Record::Event(Level::Info, "Тест", label, EMPTY))).unwrap();
        let query = |clear| {
            let (reply, result) = mpsc::sync_channel(1);
            tx.send(Command::Read(clear, reply)).unwrap();
            result.recv().unwrap().unwrap()
        };
        push("Первое");
        tx.send(Command::Flush).unwrap();
        push("Второе");
        let mut saved = query(false);
        push("Третье");
        let (done, ready) = mpsc::sync_channel(1);
        tx.send(Command::Finish(done)).unwrap();
        ready.recv().unwrap();
        assert_eq!(Snapshot::open(dir).unwrap().recent(false).unwrap().lines().count(), 3);
        let mut out = vec![];
        saved.export(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(text.ends_with("Второе\n"));
        push("Удалить вместе с буфером");
        assert_eq!(query(true).bytes(), 0);
        assert_eq!(query(false).bytes(), 0);
        assert!(!dir.join("log.txt").exists());
    });
}

#[test]
fn failed_destination_preserves_private_original() {
    struct Broken;
    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> { Err(io::Error::other("Недостаточно места")) }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }
    let d = Temp::new("full");
    let row = example(Level::Info, 3);
    storage::append(&d.0, row.as_bytes(), PART_SIZE).unwrap();
    let mut snap = Snapshot::open(&d.0).unwrap();
    assert!(snap.export(Broken).is_err());
    assert_eq!(snap.recent(false).unwrap(), row.trim_end());
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(d.0.join("events.log")).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[cfg(unix)]
#[test]
fn journal_never_follows_a_symlink() {
    let d = Temp::new("link");
    let target = d.0.join("other");
    fs::write(&target, b"private").unwrap();
    std::os::unix::fs::symlink(&target, d.0.join("events.log")).unwrap();
    assert!(Snapshot::open(&d.0).is_err());
    assert!(storage::append(&d.0, b"x", PART_SIZE).is_err());
    storage::erase(&d.0).unwrap();
    assert_eq!(fs::read(target).unwrap(), b"private");
}
