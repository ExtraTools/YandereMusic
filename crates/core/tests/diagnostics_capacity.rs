//! Проверка полной ротации без выделения 100 МБ в памяти.
//! cargo test -p yamusic-core --test diagnostics_capacity -- --ignored

use std::fs;
use std::io::{self, Write};
use yamusic_core::{config, diagnostics};

#[derive(Default)]
struct Counter {
    size: u64,
    largest: usize,
}

impl Write for Counter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.size += data.len() as u64;
        self.largest = self.largest.max(data.len());
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
#[ignore = "стресс-тест со 100 МБ временных файлов"]
fn export_full_log_and_rotate_on_next_event() {
    let dir = std::env::temp_dir().join(format!("rs-log-capacity-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    config::init(
        dir.clone(),
        dir.join("cache"),
        config::Secrets {
            open: |_| None,
            seal: |_, _| None,
            forget: |_| {},
        },
    );
    let mut row = String::from("2026-01-01 01:02:03.456Z  ИНФО  Стенд · Накопление");
    row.push_str(&" ".repeat(199 - row.len()));
    row.push('\n');
    let block = row.repeat(500);
    assert_eq!(block.len(), 100_000);
    for part in 0..10 {
        let name = match part {
            0 => "events.log".into(),
            1 => "events.previous.log".into(),
            i => format!("events.{i}.log"),
        };
        let mut f = fs::File::create(dir.join(name)).unwrap();
        for _ in 0..100 {
            f.write_all(block.as_bytes()).unwrap();
        }
    }

    diagnostics::init(true);
    let status = diagnostics::read(false, false).unwrap();
    assert_eq!(status.megabytes, 100.);
    assert_eq!(status.text.lines().count(), 100);
    assert!(diagnostics::read(false, true).unwrap().text.is_empty());
    let mut output = Counter::default();
    assert_eq!(diagnostics::export_to(&mut output).unwrap(), 100_000_000);
    assert_eq!(output.size, 100_000_000);
    assert!(output.largest <= 32 * 1024);

    diagnostics::error("Стенд", "Ошибка после ротации", &[]);
    diagnostics::set_enabled(false);
    diagnostics::event("Стенд", "Выключено");
    let status = diagnostics::read(false, true).unwrap();
    assert!(status.text.contains("Ошибка после ротации"));
    let bytes = diagnostics::export_to(io::sink()).unwrap();
    assert_eq!(bytes, 90_000_000 + status.text.len() as u64 + 1);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 10);
    assert!(diagnostics::read(true, false).unwrap().text.is_empty());
    assert_eq!(diagnostics::export_to(io::sink()).unwrap(), 0);
    fs::remove_dir(&dir).unwrap();
}
