//! При смене конфигурации Android создаёт новый поток Slint. Переносим только
//! данные текущей навигации. Окно, модели, таймеры и изображения остаются в старом потоке.
use super::{now, with, App, ComponentHandle, Entry, Key, PageData, Pages, ScrollPosition, Shared};
use crate::Prof;
use std::sync::Mutex;
use yamusic_core::player::Status;

static NEXT_WINDOW: Mutex<Option<Navigation>> = Mutex::new(None);

struct Page {
    key: Key,
    data: Option<PageData>,
    error: String,
    scroll: ScrollPosition,
}

pub(crate) struct Navigation {
    uid: String,
    tab: i32,
    stack: Vec<Page>,
    query: String,
    profile: i32,
    shortcut: bool,
    settings_y: f32,
}

pub(crate) fn retain() {
    let saved = with(|s| {
        let ui = s.ui.upgrade()?;
        let uid = now::uid();
        if uid.is_empty() || !ui.get_logged_in() {
            return None;
        }
        let pages = ui.global::<Pages>();
        let profile = ui.global::<Prof>();
        if let Some(top) = s.stack.last_mut() {
            top.scroll = pages.invoke_remember_scroll();
        } else if profile.get_screen() == 0 {
            return None;
        }
        let query = if s.stack.iter().any(|e| e.key == Key::Search) {
            pages.get_query().to_string()
        } else {
            String::new()
        };
        let stack = s
            .stack
            .drain(..)
            .map(|e| Page {
                key: e.key,
                data: e.data,
                error: e.error,
                scroll: e.scroll,
            })
            .collect();
        Some(Navigation {
            uid,
            tab: s.tab,
            stack,
            query,
            profile: profile.get_screen(),
            shortcut: profile.get_shortcut(),
            settings_y: profile.get_settings_y(),
        })
    })
    .flatten();
    *NEXT_WINDOW.lock().unwrap() = saved;
}

pub(crate) fn take() -> Option<Navigation> {
    NEXT_WINDOW.lock().unwrap().take()
}

fn needs_request(page: &Entry) -> bool {
    if !page.error.is_empty() {
        return false;
    }
    let Some(data) = &page.data else { return true };
    page.key == Key::Likes && data.head.first().is_some_and(|b| b.text == "likes-refresh")
}

impl Navigation {
    fn accepts(&self, user: &Shared, link: bool) -> bool {
        !link && !self.uid.is_empty() && user.uid == self.uid && user.status == Status::Ready
    }

    pub(crate) fn restore(self, ui: &App, user: &Shared, link: bool) {
        if !self.accepts(user, link) {
            return;
        }
        now::set_uid(&user.uid);
        with(|s| {
            let pages = ui.global::<Pages>();
            if pages.get_shown() || !s.stack.is_empty() {
                return;
            }
            s.tab = self.tab;
            ui.set_tab(s.tab);
            pages.set_query(self.query.as_str().into());
            for page in self.stack {
                s.serial += 1;
                if let Some(slot) = s.library.get_mut(&page.key) {
                    slot.data.clone_from(&page.data);
                }
                s.stack.push(Entry {
                    id: s.serial,
                    key: page.key,
                    data: page.data,
                    error: page.error,
                    scroll: page.scroll,
                    blocks: Default::default(),
                    parts: Vec::new(),
                    loaded: Vec::new(),
                });
            }
            if !s.stack.is_empty() {
                s.show();
            }
            let profile = ui.global::<Prof>();
            profile.set_settings_y(self.settings_y);
            profile.set_shortcut(self.shortcut);
            profile.set_screen(self.profile);
            // Ответы старой сессии отбрасываются. Возобновляем только прерванные запросы.
            let pending: Vec<_> = s.stack.iter().filter(|page| needs_request(page))
                .map(|page| (page.id, page.key.clone())).collect();
            for (id, key) in pending {
                if key == Key::Search && !self.query.trim().is_empty() {
                    super::fetch_search(s.api.clone(), id, self.query.trim().to_owned());
                } else {
                    s.fetch_page(id, key);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_and_new_link_have_priority_over_previous_window() {
        let nav = Navigation {
            uid: "100".into(),
            tab: 3,
            stack: Vec::new(),
            query: String::new(),
            profile: 0,
            shortcut: false,
            settings_y: 0.0,
        };
        let mut user = Shared::default();
        user.uid.clone_from(&nav.uid);
        user.status = Status::Ready;
        assert!(nav.accepts(&user, false));
        assert!(!nav.accepts(&user, true));
        user.uid = "101".into();
        assert!(!nav.accepts(&user, false));
        user.uid = nav.uid.clone();
        for state in [
            Status::LoggedOut,
            Status::Connecting,
            Status::Failed("Нет сети".into()),
        ] {
            user.status = state;
            assert!(!nav.accepts(&user, false));
        }
    }

    #[test]
    fn only_unfinished_requests_restart() {
        let mut page = Entry {
            id: 1,
            key: Key::Likes,
            data: None,
            error: String::new(),
            scroll: ScrollPosition {
                block: 1,
                offset: -180.0,
            },
            blocks: Default::default(),
            parts: Vec::new(),
            loaded: Vec::new(),
        };
        assert!(needs_request(&page));
        page.error = "Нет сети".into();
        assert!(!needs_request(&page));
        page.error.clear();
        let mut data = PageData::default();
        data.head.push(super::super::Block {
            text: "likes".into(),
            ..Default::default()
        });
        page.data = Some(data);
        assert!(!needs_request(&page));
        page.data.as_mut().unwrap().head[0].text = "likes-refresh".into();
        assert!(needs_request(&page));
        page.data.as_mut().unwrap().head[0].text = "likes-retry".into();
        assert!(!needs_request(&page));
    }
}
