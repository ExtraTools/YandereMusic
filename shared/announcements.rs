//! Единая лента Android и ПК. Чтение диска и сети выполняется вне потока Slint.
#[cfg(target_os = "android")]
use super::App as Window;
#[cfg(not(target_os = "android"))]
use super::AppWindow as Window;
use super::{Bulletin, News, NoticeBlock};
use slint::{ComponentHandle, Model, ModelRc, StyledText, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use yamusic_core::announcements::{self, now, Audience, Cache, Notice, Poster, State};

static STORE: OnceLock<Mutex<State>> = OnceLock::new();
// Один буфер на уникальный постер для всей ленты и Image в Slint. В том
// числе запоминаем ошибку WebP, чтобы не повторять декодирование при HTTP 304.
type Posters = Vec<(Poster, Option<slint::SharedPixelBuffer<slint::Rgb8Pixel>>)>;
static POSTERS: Mutex<Posters> = Mutex::new(Vec::new());
static BUSY: AtomicBool = AtomicBool::new(false);
thread_local! {
    static NEXT: Timer = Timer::default();
    static SHOWN: RefCell<Vec<Notice>> = const { RefCell::new(Vec::new()) };
}

fn audience() -> Audience {
    #[cfg(target_os = "android")]
    return Audience {
        platform: "android",
        version: env!("ANDROID_VERSION_NAME"),
        build: Some(env!("ANDROID_VERSION_CODE").parse().unwrap()),
    };
    #[cfg(not(target_os = "android"))]
    Audience {
        platform: if cfg!(windows) { "windows" } else { "linux" },
        version: env!("CARGO_PKG_VERSION"),
        build: None,
    }
}

fn prepare_posters(cache: &Cache, hidden: &[String]) -> Posters {
    let previous = POSTERS.lock().unwrap().clone();
    let mut next = Posters::new();
    for poster in cache.posters(audience(), now(), hidden) {
        if next.iter().any(|(p, _)| p == poster) {
            continue;
        }
        let buffer = match previous.iter().find(|(p, _)| p == poster) {
            Some((_, buffer)) => buffer.clone(),
            None => poster.decode().map(|img| {
                slint::SharedPixelBuffer::clone_from_slice(img.as_raw(), img.width(), img.height())
            }),
        };
        next.push((poster.clone(), buffer));
    }
    next
}

fn format_notice(n: &Notice) -> Bulletin {
    let blocks = if let Some(html) = &n.html {
        html.blocks
            .iter()
            .map(|b| NoticeBlock {
                kind: b.kind.into(),
                marker: b.marker.as_str().into(),
                plain: b.text.as_str().into(),
                text: StyledText::from_markdown(&b.markdown)
                    .unwrap_or_else(|_| StyledText::from_plain_text(&b.text)),
            })
            .collect()
    } else if !n.body.is_empty() {
        vec![NoticeBlock {
            kind: "paragraph".into(),
            plain: n.body.as_str().into(),
            text: StyledText::from_plain_text(&n.body),
            ..Default::default()
        }]
    } else {
        Vec::new()
    };
    let poster = n.poster.as_ref().and_then(|poster| {
        let buffers = POSTERS.lock().unwrap();
        let (_, buf) = buffers.iter().find(|(p, _)| p == poster)?;
        buf.clone().map(slint::Image::from_rgb8)
    });
    let poster_description = if poster.is_some() {
        blocks
            .iter()
            .map(|b| b.plain.as_str())
            .collect::<Vec<_>>()
            .join("\n")
            .into()
    } else {
        Default::default()
    };
    Bulletin {
        poster: poster.unwrap_or_default(),
        poster_description,
        id: n.id.as_str().into(),
        title: n.title.as_str().into(),
        kind: n.kind.as_str().into(),
        action: n.action.as_str().into(),
        blocks: ModelRc::new(VecModel::from(blocks)),
    }
}

// Единственный таймер останавливается при уходе в фон. Смена даты показа
// и истечение срока кэша работают и без нового сетевого запроса.
fn render(ui: &Window) {
    let news = ui.global::<News>();
    NEXT.with(|t| t.stop());
    let busy = BUSY.load(Ordering::Acquire);
    news.set_loading(busy);
    let Some(store) = STORE.get() else { return };
    let time = now();
    let state = store.lock().unwrap();
    let snapshot = state.snapshot(time, audience());
    let pending = snapshot.first_new.map_or(-1, |i| i as i32);
    let mut next = snapshot.change_in;
    if news.get_enabled() && !busy {
        let delay = state.next_check(time);
        if delay > 0 {
            next = Some(next.map_or(delay, |n| n.min(delay)));
        }
    }
    let changes = SHOWN.with_borrow(|seen| {
        (!seen.iter().eq(snapshot.items.iter().copied()))
            .then(|| snapshot.items.into_iter().cloned().collect::<Vec<_>>())
    });
    drop(state);

    if let Some(list) = changes {
        let current = news.get_items().row_data(news.get_index() as usize);
        let index = current.and_then(|n| list.iter().position(|v| v.id == n.id.as_str()));
        if index.is_none() {
            news.set_open(false);
        }
        let items: Vec<_> = list.iter().map(format_notice).collect();
        SHOWN.set(list);
        news.set_items(ModelRc::new(VecModel::from(items)));
        news.set_index(index.unwrap_or_default() as i32);
    }
    news.set_pending(pending);
    if let Some(delay) = next.filter(|_| news.get_active()) {
        let weak = ui.as_weak();
        NEXT.with(|t| {
            t.start(
                TimerMode::SingleShot,
                Duration::from_secs(delay),
                move || {
                    if let Some(ui) = weak.upgrade() {
                        refresh(&ui, false);
                    }
                },
            );
        });
    }
}

fn refresh(ui: &Window, manual: bool) {
    let news = ui.global::<News>();
    if !news.get_active() {
        NEXT.with(|t| t.stop());
        return;
    }
    if (!manual && !news.get_enabled())
        || STORE
            .get()
            .is_some_and(|s| s.lock().unwrap().wait(now(), manual) > 0)
        || BUSY.swap(true, Ordering::AcqRel)
    {
        render(ui);
        return;
    }
    render(ui);
    #[cfg(not(target_os = "android"))]
    let window = ui.as_weak();
    if std::thread::Builder::new()
        .name("announcements".into())
        .spawn(move || {
            let store = STORE.get_or_init(|| {
                let state = announcements::load();
                if let Some(cache) = &state.cache {
                    let buffers = prepare_posters(cache, &state.dismissed);
                    *POSTERS.lock().unwrap() = buffers;
                }
                Mutex::new(state)
            });
            let mut state = store.lock().unwrap();
            let time = now();
            if state.wait(time, manual) == 0 {
                state.attempted = Some(time);
                let cached = state.cache.clone();
                drop(state);
                if let Some(cache) = announcements::fetch(cached) {
                    let hidden = store.lock().unwrap().dismissed.clone();
                    let buffers = prepare_posters(&cache, &hidden);
                    let mut state = store.lock().unwrap();
                    *POSTERS.lock().unwrap() = buffers;
                    state.cache = Some(cache);
                }
            } else {
                drop(state);
            }
            BUSY.store(false, Ordering::Release);
            // Android может успеть пересоздать Activity, пока шёл запрос.
            #[cfg(target_os = "android")]
            let Some(window) = crate::ui_weak() else {
                return;
            };
            let _ = window.upgrade_in_event_loop(|ui| render(&ui));
        })
        .is_err()
    {
        BUSY.store(false, Ordering::Release);
        render(ui);
    }
}

fn remember(ui: &Window, hidden: Option<&str>) {
    let Some(store) = STORE.get() else { return };
    let mut state = store.lock().unwrap();
    if let Some(id) = hidden {
        // Удаляем ровно тот ID, который был на экране в момент нажатия.
        state.dismiss(id);
    } else {
        // Одна подборка — одно автоматическое открытие. Перечитать её можно
        // в любой момент с главной и со страницы обновлений.
        SHOWN.with_borrow(|notices| {
            for n in notices {
                state.present(&n.id);
            }
        });
    }
    drop(state);
    render(ui);
    let dismissed = hidden.is_some();
    let _ = std::thread::Builder::new()
        .name("save-announcements".into())
        .spawn(move || announcements::save_ids(store, dismissed));
}

pub(super) fn bind(ui: &Window, enabled: bool, open_url: fn(&str)) {
    SHOWN.set(Vec::new());
    let news = ui.global::<News>();
    news.set_enabled(enabled);
    // В ленте разрешено только имя действия. Адрес задаётся при сборке.
    news.on_windows(move || open_url("https://github.com/ExtraTools/YandexMusicRS/releases"));
    let weak = ui.as_weak();
    news.on_refresh(move |manual| {
        if let Some(ui) = weak.upgrade() {
            refresh(&ui, manual);
        }
    });
    let weak = ui.as_weak();
    news.on_presented(move || {
        if let Some(ui) = weak.upgrade() {
            remember(&ui, None);
        }
    });
    let weak = ui.as_weak();
    news.on_dismiss(move |id| {
        if let Some(ui) = weak.upgrade() {
            remember(&ui, Some(&id));
        }
    });
    refresh(ui, false);
}
