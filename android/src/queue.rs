//! Обложки очереди привязаны к видимым строкам, а не к сроку жизни плеера.
use crate::{covers::Tile, now, App, Now, Row, IMAGES};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use yamusic_core::api::{self, Track};

#[derive(Default)]
pub struct View {
    tracks: Option<Weak<[Track]>>,
    range: Range<usize>,
    tiles: HashMap<usize, Tile>,
}

pub fn bind(ui: &App) -> Rc<RefCell<View>> {
    let view = Rc::new(RefCell::new(View::default()));
    let (weak, state) = (ui.as_weak(), view.clone());
    ui.global::<Now>().on_queue_window(move |first, end| {
        let Some(ui) = weak.upgrade() else { return };
        let mut view = state.borrow_mut();
        let range = first.max(0) as usize..end.max(0) as usize;
        if view.range == range { return; }
        view.range = range;
        if let Some(tracks) = view.tracks.as_ref().and_then(Weak::upgrade) {
            view.load(&ui, &tracks);
        }
    });
    view
}

pub fn sync(ui: &App, queue: &RefCell<View>, tracks: &Arc<[Track]>) {
    let now = ui.global::<Now>();
    if !ui.get_queue_visible() {
        if queue.borrow().tracks.is_some() {
            *queue.borrow_mut() = View::default();
            now.set_queue(ModelRc::default());
            IMAGES.with(|images| images.prune_rows());
        }
        return;
    }
    let same = queue.borrow().tracks.as_ref().is_some_and(|old| old.ptr_eq(&Arc::downgrade(tracks)));
    if same && now.get_queue().row_count() == tracks.len() { return; }

    let rows = tracks.iter().map(now::track_row).collect::<Vec<_>>();
    now.set_queue(ModelRc::new(VecModel::from(rows)));
    let mut view = queue.borrow_mut();
    view.tracks = Some(Arc::downgrade(tracks));
    view.tiles.clear();
    IMAGES.with(|images| images.prune_rows());
    view.load(ui, tracks);
}

impl View {
    fn load(&mut self, ui: &App, tracks: &[Track]) {
        let Ok(model): Result<Rc<dyn Model<Data = Row>>, _> = ui.global::<Now>().get_queue().try_into() else { return };
        let px = (52.0 * ui.window().scale_factor()).round() as u32;
        IMAGES.with(|images| {
            let before = self.tiles.len();
            self.tiles.retain(|i, _| self.range.contains(i));
            if before != self.tiles.len() { images.prune_rows(); }
            for i in (self.range.start..self.range.end.min(tracks.len())).rev() {
                let Some(uri) = &tracks[i].cover else { continue };
                let tile = self.tiles.entry(i).or_default();
                if tile.pending() || model.row_data(i).is_some_and(|row| row.cover.size().width > 0) { continue; }
                let weak = Rc::downgrade(&model);
                images.get_for_tile(&api::pic(uri, px), px, tile, move |img| {
                    let Some(model) = weak.upgrade() else { return };
                    if let Some(mut row) = model.row_data(i) {
                        row.cover = img.clone();
                        model.set_row_data(i, row);
                    }
                });
            }
        });
    }
}
