//! Один неизменяемый снимок CHANGELOG из тега выпуска вместо обхода списка GitHub.
//! Запрос выполняется на потоке проверки после передачи сведений об APK в UI.
use super::history::{missing, Entry};
use std::fs::{self, File};
use std::io::Read;
use std::time::Duration;
use yamusic_core::config;

const MAX_BYTES: u64 = 512 * 1024;

fn read(input: impl Read) -> Option<String> {
    let mut text = String::new();
    input.take(MAX_BYTES + 1).read_to_string(&mut text).ok()?;
    (text.len() <= MAX_BYTES as usize).then_some(text)
}

pub(super) fn load(installed: u32, latest: u32, version: &str) -> Option<Vec<Entry>> {
    // Версию уже проверил android_release. При соседних выпусках сети не нужно.
    if latest <= installed.saturating_add(1) {
        return None;
    }
    let dir = config::cache_dir();
    let path = dir.join("release-history.md");
    if let Some(text) = File::open(&path).ok().and_then(read) {
        if let Some(rows) = missing(&text, installed, latest, version) {
            return Some(rows);
        }
    }
    let response = yamusic_core::http_builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?
        .get(format!("{}/contents/CHANGELOG.md?ref=v{version}-build{latest}", yamusic_core::update::PROJECT_API))
        .header(reqwest::header::USER_AGENT, "YandexMusicRS")
        .header(reqwest::header::ACCEPT, "application/vnd.github.raw+json")
        .send()
        .ok()?;
    if response.status() != reqwest::StatusCode::OK {
        return None;
    }
    let text = read(response)?;
    let rows = missing(&text, installed, latest, version)?;
    let tmp = path.with_extension(format!("{latest}.tmp"));
    let _ = fs::create_dir_all(dir)
        .and_then(|_| fs::write(&tmp, text))
        .and_then(|_| fs::rename(tmp, path));
    Some(rows)
}
