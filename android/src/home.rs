//! Колесо волн под плашкой трека. Данные качаются в фоне, состояние живёт в UI-потоке.

use crate::blob::{self, Blobs};
use crate::covers::Images;
use crate::{App, WheelCard};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use yamusic_core::api::{self, Api, WheelItem};
use yamusic_core::config::log;

#[derive(Default)]
struct Tile {
    owner: Rc<()>,
    pending: Weak<()>,
}

struct Home {
    ui: slint::Weak<App>,
    images: Images,
    wheel: Vec<WheelItem>,
    tiles: HashMap<usize, Tile>,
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
        *h.borrow_mut() = Some(Home { ui: ui.as_weak(), images, wheel: Vec::new(), tiles: HashMap::new() });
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
        self.tiles.clear();
        self.wheel = items;
        ui.set_wheel(ModelRc::from(model));
        // У оригинала по центру вторая карточка, первая выглядывает слева.
        if self.wheel.len() > 1 {
            ui.set_wheel_offset(ui.get_wheel_home());
        }
    }
}

/// Отрицательный номер слота встречается у начала ленты. Каждый индекс
/// запрашиваем один раз, даже если на экране несколько оборотов колеса.
pub fn load_visible(first: i32, count: i32) {
    with_home(|home| {
        let n = home.wheel.len();
        if n == 0 || count <= 0 { return; }
        let Some(ui) = home.ui.upgrade() else { return };
        let Ok(model): Result<Rc<dyn Model<Data = WheelCard>>, _> = ui.get_wheel().try_into() else { return };
        let px = (64.0 * ui.window().scale_factor()).round() as u32;
        // Загрузчик берёт последние запросы первыми, видимый центр важнее краёв.
        let center = first as i64 + (count / 2) as i64;
        // Даже после полного оборота модель не закрепляет в памяти все
        // обложки поверх лимита общего кэша. Учитываем склейку краёв ленты.
        let middle = center.rem_euclid(n as i64) as usize;
        let before = home.tiles.len();
        home.tiles.retain(|&i, _| {
            let distance = middle.abs_diff(i);
            if distance.min(n - distance) <= count as usize { return true; }
            if let Some(mut row) = model.row_data(i).filter(|row| row.cover.size().width > 0) {
                row.cover = Default::default();
                model.set_row_data(i, row);
            }
            false
        });
        if before != home.tiles.len() { home.images.prune_rows(); }
        for step in (0..n.min(count as usize)).rev() {
            let d = if step % 2 == 0 { step as i64 / 2 } else { -(step as i64 + 1) / 2 };
            let i = (center + d).rem_euclid(n as i64) as usize;
            let Some(uri) = &home.wheel[i].cover else { continue };
            let tile = home.tiles.entry(i).or_default();
            if tile.pending.strong_count() > 0 || model.row_data(i).is_some_and(|row| row.cover.size().width > 0) { continue; }
            let m = Rc::downgrade(&model);
            // Если загрузчик отменит запрос, слабая ссылка сама освободит слот.
            let request = Rc::new(());
            tile.pending = Rc::downgrade(&request);
            home.images.get_for_wheel(&api::pic(uri, px), px, Rc::downgrade(&tile.owner), move |img| {
                drop(request);
                let Some(m) = m.upgrade() else { return };
                if let Some(mut row) = m.row_data(i) {
                    row.cover = img.clone();
                    m.set_row_data(i, row);
                }
            });
        }
    });
}
