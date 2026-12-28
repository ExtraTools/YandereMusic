//! Фильтр «Скачанные» живёт в том же стеке, что и «Мне нравится».
//! Для открытия не нужны uid, ответ сервиса или снимок предыдущего аккаунта.
use super::{navigate_after_input, tracks_word, with, Block, Key, PageData, Pages, St, EMPTY, PLAY, TRACKS};
use crate::{download, Session};
use slint::{ComponentHandle, TimerMode};
use std::sync::Arc;
use std::time::Duration;

pub(super) fn bind(ui: &crate::App) {
    let p = ui.global::<Pages>();
    p.on_select_device(|local| navigate_after_input(move || {
        with(|s| {
            let Some(top) = s.top() else { return };
            let key = if local { Key::Device } else { Key::Likes };
            if top.key == key { return; }
            yamusic_core::diagnostics::event("Экран", if local { "Скачанные" } else { "Все лайки" });
            let switch = matches!(top.key, Key::Likes | Key::Device);
            let Some(ui) = s.ui.upgrade() else { return };
            ui.invoke_refocus();
            ui.global::<Pages>().set_device_query("".into());
            if !switch { s.open(key); return; }
            // Вкладки принадлежат одной странице. Не меняем позицию предыдущей страницы.
            s.device_timer.stop();
            s.serial += 1;
            let id = s.serial;
            let data = s.library.get(&key).and_then(|slot| slot.visible(&key));
            let entry = s.stack.last_mut().unwrap();
            entry.id = id;
            entry.key = key.clone();
            entry.data = data;
            entry.error.clear();
            entry.scroll = Default::default();
            crate::IMAGES.with(|images| images.cancel_pending());
            s.show();
            s.fetch_page(id, key);
        });
    }));
    p.on_scan_device(|| {
        with(|s| {
            if let Some(ui) = s.ui.upgrade() {
                ui.global::<Pages>().set_device_scanning(true);
                download::refresh_catalog();
            }
        });
    });
    p.on_find_device(|| {
        with(|s| {
            // Отменяем и предыдущий ответ, уже поставленный в очередь главного потока.
            s.device_request = s.device_request.wrapping_add(1);
            s.device_timer.start(TimerMode::SingleShot, Duration::from_millis(115), || refresh(true));
        });
    });
}

pub(super) fn refresh(reset: bool) {
    with(|s| {
        if let Some(id) = s.top().filter(|e| e.key == Key::Device).map(|e| e.id) {
            s.load_device(id, reset);
        }
    });
}

impl St {
    pub(super) fn load_device(&mut self, id: u64, reset: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        let query = ui.global::<Pages>().get_device_query().trim().to_lowercase();
        self.device_request = self.device_request.wrapping_add(1);
        let request = self.device_request;
        Session::spawn(move |session| {
            let started = std::time::Instant::now();
            let files = download::device_list();
            let count = files.tracks.len();
            let filtered = !query.is_empty();
            let data = device_page(files, &query);
            yamusic_core::diagnostics::detail("Скачанные", if filtered { "Поиск" } else { "Открытие" }, &[
                ("Всего", count as u64), ("Время мс", started.elapsed().as_millis() as u64),
            ]);
            session.post(move || {
                with(|s| {
                    if s.device_request != request { return; }
                    let Some(entry) = s.stack.iter_mut().find(|e| e.id == id && e.key == Key::Device) else { return };
                    let initial = entry.data.is_none();
                    entry.data = Some(data);
                    entry.error.clear();
                    if reset { entry.scroll = Default::default(); }
                    if s.top().is_some_and(|e| e.id == id) { s.render_page(initial || reset); }
                });
            });
        });
    }
}

fn device_page(files: download::DeviceList, query: &str) -> PageData {
    let tracks = if query.is_empty() { files.tracks.clone() } else {
        Arc::new(files.tracks.iter().filter(|t| t.matches(query)).cloned().collect())
    };
    let subtitle = if files.incomplete {
        "Часть папок недоступна".into()
    } else if query.is_empty() {
        files.summary(tracks_word(tracks.len() as u64))
    } else {
        format!("Найдено {} из {}", tracks.len(), files.tracks.len())
    };
    let header = Block { text: "likes-device".into(), subtitle, ..Block::new(PLAY, "") };
    let body = if tracks.is_empty() {
        let text = if !query.is_empty() {
            "Ничего не найдено. Попробуй другое название или имя исполнителя"
        } else if files.incomplete {
            "Не удалось открыть папку с музыкой. Проверь доступ и обнови список"
        } else {
            "Скачай трек, альбом или плейлист. Здесь их можно слушать без интернета"
        };
        Block { text: text.into(), ..Block::new(EMPTY, "") }
    } else { Block { tracks, ..Block::new(TRACKS, "") } };
    PageData::new("Мне нравится", vec![header, body])
}
