//! Новости проекта. Никаких заголовков музыкального сервиса и данных аккаунта.
mod data;
mod html;
mod poster;

pub use data::{Audience, Cache, Notice, State};
pub use poster::Poster;

use crate::config;
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;


fn cache_path() -> PathBuf {
    config::cache_dir().join("announcement-v2.json")
}

fn ids_path(hidden: bool) -> PathBuf {
    config::dir().join(if hidden {
        "dismissed-notices.json"
    } else {
        "presented-notices.json"
    })
}

pub fn load() -> State {
    let ids = |hidden| {
        File::open(ids_path(hidden))
            .ok()
            .and_then(|f| data::read(f, 8192))
            .unwrap_or_default()
    };
    State {
        cache: File::open(cache_path())
            .ok()
            .and_then(|f| data::read::<Cache>(f, data::LIMIT * 2))
            .filter(|c| c.notice.valid()),
        dismissed: ids(true),
        presented: ids(false),
        attempted: None,
    }
}

fn save(path: PathBuf, value: &impl serde::Serialize) {
    if let Ok(bytes) = serde_json::to_vec(value) {
        let tmp = path.with_extension("tmp");
        let _ = fs::create_dir_all(path.parent().unwrap())
            .and_then(|_| fs::write(&tmp, bytes))
            .and_then(|_| fs::rename(tmp, path));
    }
}

// Перезапись после серии быстрых нажатий всегда берёт актуальный снимок.
pub fn save_ids(store: &Mutex<State>, hidden: bool) {
    static WRITE: Mutex<()> = Mutex::new(());
    let _guard = WRITE.lock().unwrap();
    let ids = {
        let s = store.lock().unwrap();
        if hidden {
            s.dismissed.clone()
        } else {
            s.presented.clone()
        }
    };
    save(ids_path(hidden), &ids);
}

pub use crate::config::now_secs as now;

/// Вызывается только в рабочем потоке. Сетевой запрос не держит блокировку состояния.
pub fn fetch(previous: Option<Cache>) -> Option<Cache> {
    let client = crate::http_builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?;
    let mut request = client
        .get(format!("{}/contents/announcement-v2.json?ref=main", crate::update::PROJECT_API))
        .header(reqwest::header::USER_AGENT, "YandexMusicRS")
        .header(reqwest::header::ACCEPT, "application/vnd.github.raw+json");
    if let Some(tag) = previous.as_ref().and_then(|c| c.etag.as_deref()) {
        request = request.header(reqwest::header::IF_NONE_MATCH, tag);
    }
    let response = request.send().ok()?;
    let etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|t| t.to_str().ok())
        .map(str::to_owned);
    let next = Cache::from_response(response.status().as_u16(), etag, response, previous, now())?;
    save(cache_path(), &next);
    Some(next)
}
