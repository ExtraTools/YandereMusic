//! Обложки очереди привязаны к видимым строкам, а не к сроку жизни плеера.
use crate::{covers::RowArt, now, App, Now, IMAGES};
use slint::{ComponentHandle, Model, ModelRc};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use yamusic_core::api::Track;

#[derive(Default)]
pub struct View {
    tracks: Option<Weak<[Track]>>,
    art: RowArt,
}

pub fn bind(ui: &App) -> Rc<RefCell<View>> {
    let view = Rc::new(RefCell::new(View::default()));
    let (weak, state) = (ui.as_weak(), view.clone());
    ui.global::<Now>().on_queue_window(move |first, end| {
        let Some(ui) = weak.upgrade() else { return };
        let mut view = state.borrow_mut();
        if !view.art.set_window(first, end) { return; }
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

    let mut view = queue.borrow_mut();
    view.tracks = Some(Arc::downgrade(tracks));
    let source = tracks.clone();
    let rows = IMAGES.with(|images| {
        view.art.new_model(images, source.len(), move |i| now::track_row(&source[i]))
    });
    now.set_queue(rows);
    view.load(ui, tracks);
}

impl View {
    fn load(&mut self, ui: &App, tracks: &[Track]) {
        let px = (52.0 * ui.window().scale_factor()).round() as u32;
        IMAGES.with(|images| self.art.load(images, px, |i| tracks.get(i)?.cover.as_deref()));
    }
}
