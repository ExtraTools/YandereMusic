//! Объявление из репозитория получает отдельная короткая задача.
//! Ошибка сети не влияет на проверку обновлений и не удаляет годную копию.
mod data;

use crate::{App, Prof};
use data::{read, Cache, State, LIMIT};
use reqwest::header;
use slint::{ComponentHandle, Timer, TimerMode};
use std::cell::RefCell;
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use yamusic_core::config;

const URL: &str =
    "https://raw.githubusercontent.com/ExtraTools/YandereMusic/main/announcement.json";
static STORE: OnceLock<Mutex<State>> = OnceLock::new();
static BUSY: AtomicBool = AtomicBool::new(false);
thread_local! {
    static SHOWN: RefCell<String> = const { RefCell::new(String::new()) };
    static EXPIRY: Timer = Timer::default();
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn cache_path() -> PathBuf {
    config::cache_dir().join("announcement-v1.json")
}

fn closed_path() -> PathBuf {
    config::dir().join("dismissed-notices.json")
}

fn load() -> State {
    let cache = File::open(cache_path())
        .ok()
        .and_then(|f| read::<Cache>(f, LIMIT * 2))
        .filter(|c| c.notice.valid());
    let dismissed = File::open(closed_path())
        .ok()
        .and_then(|f| read(f, LIMIT))
        .unwrap_or_default();
    State {
        cache,
        dismissed,
        attempted: None,
    }
}

fn save(path: PathBuf, value: &impl serde::Serialize) {
    let Ok(bytes) = serde_json::to_vec(value) else {
        return;
    };
    let tmp = path.with_extension("tmp");
    let _ = fs::create_dir_all(path.parent().unwrap())
        .and_then(|_| fs::write(&tmp, bytes))
        .and_then(|_| fs::rename(tmp, path));
}

fn fetch(previous: Option<Cache>) -> Option<Cache> {
    let client = yamusic_core::http_builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?;
    let mut request = client.get(URL);
    if let Some(tag) = previous.as_ref().and_then(|c| c.etag.as_deref()) {
        request = request.header(header::IF_NONE_MATCH, tag);
    }
    let response = request.send().ok()?;
    let etag = response
        .headers()
        .get(header::ETAG)
        .and_then(|tag| tag.to_str().ok())
        .map(str::to_owned);
    Cache::from_response(response.status().as_u16(), etag, response, previous, now())
}

fn show(ui: &App) {
    let build = env!("ANDROID_VERSION_CODE").parse().unwrap();
    let visible = STORE.get().and_then(|store| {
        let state = store.lock().ok()?;
        state.visible(now(), build).map(|(n, ttl)| (n.clone(), ttl))
    });
    let p = ui.global::<Prof>();
    EXPIRY.with(|timer| {
        timer.stop();
        if let Some((_, ttl)) = &visible {
            // Одно пробуждение в момент истечения срока, без постоянного опроса.
            let weak = ui.as_weak();
            timer.start(
                TimerMode::SingleShot,
                Duration::from_secs(*ttl),
                move || {
                    if let Some(ui) = weak.upgrade() {
                        show(&ui);
                    }
                },
            );
        }
    });
    let notice = visible.map(|(n, _)| n).unwrap_or_default();
    SHOWN.set(notice.id);
    p.set_notice_kind(notice.kind.into());
    p.set_notice_action(notice.action.into());
    p.set_notice_body(notice.body.into());
    p.set_notice_title(notice.title.into());
}

fn repaint() {
    if let Some(weak) = crate::ui_weak() {
        let _ = weak.upgrade_in_event_loop(|ui| show(&ui));
    }
}

fn dismiss(ui: &App) {
    let Some(store) = STORE.get() else { return };
    let id = SHOWN.take();
    if id.is_empty() {
        return;
    }
    // Закрываем именно показанный ID, даже если сеть уже вернула новую карточку.
    store.lock().unwrap().dismiss(id);
    show(ui);
    let _ = std::thread::Builder::new().spawn(move || {
        static WRITE: Mutex<()> = Mutex::new(());
        let _guard = WRITE.lock().unwrap();
        let latest = store.lock().unwrap().dismissed.clone();
        save(closed_path(), &latest);
    });
}

pub(super) fn bind(ui: &App) {
    let weak = ui.as_weak();
    ui.global::<Prof>().on_dismiss_notice(move || {
        if let Some(ui) = weak.upgrade() {
            dismiss(&ui);
        }
    });
    refresh(ui, false);
}

pub(super) fn refresh(ui: &App, manual: bool) {
    if STORE.get().is_some() {
        show(ui);
    }
    if !manual && (!crate::VISIBLE.load(Ordering::Acquire) || !ui.global::<Prof>().get_auto_check())
    {
        return;
    }
    if STORE
        .get()
        .is_some_and(|s| !s.lock().unwrap().due(now(), manual))
        || BUSY.swap(true, Ordering::AcqRel)
    {
        return;
    }
    if std::thread::Builder::new()
        .name("announcement".into())
        .spawn(move || {
            let store = STORE.get_or_init(|| Mutex::new(load()));
            repaint();
            let time = now();
            let mut state = store.lock().unwrap();
            if state.due(time, manual) {
                state.attempted = Some(time);
                let previous = state.cache.clone();
                drop(state);
                if let Some(cache) = fetch(previous) {
                    store.lock().unwrap().cache = Some(cache.clone());
                    repaint();
                    save(cache_path(), &cache);
                }
            }
            BUSY.store(false, Ordering::Release);
        })
        .is_err()
    {
        BUSY.store(false, Ordering::Release);
    }
}
