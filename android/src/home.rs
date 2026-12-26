//! Колесо волн под плашкой трека. Данные качаются в фоне, состояние живёт в UI-потоке.

use crate::blob::{self, Blobs};
use crate::covers::Images;
use crate::{App, WheelCard};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use yamusic_core::api::{self, Api, WheelItem};
use yamusic_core::config::log;

struct Home {
    ui: slint::Weak<App>,
    images: Images,
    wheel: Vec<WheelItem>,
}

thread_local! {
    static HOME: RefCell<Option<Home>> = const { RefCell::new(None) };
}

fn with_home<R>(f: impl FnOnce(&mut Home) -> R) -> Option<R> {
    HOME.with(|h| h.borrow_mut().as_mut().map(f))
}

/// Вошли в аккаунт: загрузить колесо.
pub fn clear(ui: &App) {
    HOME.with(|h| h.take());
    ui.set_wheel(ModelRc::default());
}

pub fn start(ui: &App, api: Arc<Api>, images: Images) {
    HOME.with(|h| {
        *h.borrow_mut() = Some(Home { ui: ui.as_weak(), images, wheel: Vec::new() });
    });
    crate::Session::spawn(move |session| {
        let wheel = api.wheel(&[]).map(|items| {
            let buffers = Blobs::prepare(items.iter().map(|w| blob::tint(w.color)));
            (items, buffers)
        });
        session.post(move || match wheel {
            Ok((items, buffers)) => {
                with_home(|h| h.set_wheel(items, Blobs::ready(buffers)));
            }
            Err(e) => log(format!("колесо: {e}")),
        });
    });
}

/// Карточка колеса по номеру.
pub fn wheel_item(i: usize) -> Option<WheelItem> {
    with_home(|h| h.wheel.get(i).cloned()).flatten()
}

impl Home {
    fn set_wheel(&mut self, items: Vec<WheelItem>, mut blobs: Blobs) {
        let Some(ui) = self.ui.upgrade() else { return };
        let rows: Vec<WheelCard> = items
            .iter()
            .map(|w| WheelCard {
                name: w.name.clone().into(),
                description: w.description.clone().into(),
                cover: Default::default(),
                round: w.round,
                blob: blobs.get(blob::tint(w.color)),
            })
            .collect();
        let model: Rc<dyn Model<Data = WheelCard>> = Rc::new(VecModel::from(rows));
        ui.set_wheel(ModelRc::from(model.clone()));
        // У оригинала по центру вторая карточка, первая выглядывает слева.
        if items.len() > 1 {
            ui.set_wheel_offset(ui.get_wheel_home());
        }
        self.wheel = items;
        self.load_covers(&ui, &model);
    }

    fn load_covers(&self, ui: &App, model: &Rc<dyn Model<Data = WheelCard>>) {
        let px = (64.0 * ui.window().scale_factor()).round() as u32;
        for (i, w) in self.wheel.iter().enumerate().rev() {
            let Some(uri) = &w.cover else { continue };
            if model.row_data(i).is_some_and(|row| row.cover.size().width > 0) { continue; }
            let m = Rc::downgrade(model);
            self.images.get(&api::pic(uri, px), px, move |img| {
                let Some(m) = m.upgrade() else { return };
                if let Some(mut row) = m.row_data(i) {
                    row.cover = img.clone();
                    m.set_row_data(i, row);
                }
            });
        }
    }
}

/// После экономии возвращаем только недостающие картинки, сохраняя
/// позицию колеса. Повторный запрос рекомендаций не нужен.
pub fn refresh_art() {
    with_home(|home| {
        let Some(ui) = home.ui.upgrade() else { return };
        if let Ok(model) = ui.get_wheel().try_into() {
            home.load_covers(&ui, &model);
        }
    });
}
