//! Выбор качества и отображение очереди. Активная задача живёт независимо от окна.

mod queue;
pub use queue::{cancel, login, on_like, safe_id};
use queue::{busy, enqueue, Request};
use crate::{sys, toast, ui_weak, App, Pages, Prof};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use yamusic_core::api::{Api, Track};
use yamusic_core::data::save::Naming;

thread_local! {
    static PENDING: RefCell<Option<Request>> = const { RefCell::new(None) };
}

fn show_progress(ui: &App) {
    let progress = queue::progress();
    let pages = ui.global::<Pages>();
    pages.set_saving_likes(progress.active);
    pages.set_likes_fraction(progress.fraction);
    pages.set_likes_status(progress.text.into());
}

fn progress_changed() {
    let Some(weak) = ui_weak() else { return };
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = weak.upgrade() { show_progress(&ui); }
    });
}

fn persist(ui: &App) {
    let p = ui.global::<Prof>();
    let quality = p.get_save_quality() as usize;
    let auto = p.get_auto_save();
    queue::configure(quality, auto);
    crate::settings::save_downloads(quality, auto);
}

pub fn bind(ui: &App) {
    let (quality, auto) = crate::settings::downloads();
    let p = ui.global::<Prof>();
    p.set_save_quality(quality as i32);
    p.set_auto_save(auto);
    queue::configure(quality, auto);
    show_progress(ui);
    let w = ui.as_weak();
    p.on_set_auto_save(move |on| {
        let Some(ui) = w.upgrade() else { return };
        if on && !sys::storage_permission() {
            toast("Разрешите доступ к музыке и включите ещё раз");
            return;
        }
        ui.global::<Prof>().set_auto_save(on);
        persist(&ui);
    });
    let w = ui.as_weak();
    p.on_choose_save(move |q| {
        let Some(ui) = w.upgrade() else { return };
        let p = ui.global::<Prof>();
        if !(0..4).contains(&q) { return; }
        let pending = PENDING.with(|r| r.take());
        p.set_save_dialog(false);
        if p.get_save_prefs() {
            p.set_save_quality(q);
            persist(&ui);
        } else if let Some(req) = pending {
            if sys::storage_permission() {
                enqueue(req, q as usize);
            } else {
                toast("Разрешите доступ к файлам и нажмите ещё раз");
            }
        }
    });
    p.on_dismiss_save(|| { PENDING.with(|r| r.take()); });
}

pub fn logout(ui: &App) {
    queue::logout();
    PENDING.with(|r| r.take());
    let p = ui.global::<Prof>();
    p.set_save_dialog(false);
    p.set_auto_save(false);
    persist(ui);
    show_progress(ui);
}

fn ask(api: Arc<Api>, folder: PathBuf, naming: Naming, tracks: Vec<Track>, likes: bool) {
    let request = Request::new(api, folder, naming, tracks, likes);
    if request.tracks.is_empty() {
        toast("Нет доступных треков");
        return;
    }
    if busy() {
        toast("Скачивание уже идёт");
        return;
    }
    let Some(ui) = ui_weak().and_then(|weak| weak.upgrade()) else { return };
    let p = ui.global::<Prof>();
    let count = crate::pages::tracks_word(request.tracks.len() as u64);
    p.set_save_caption(format!("{count} · выбери качество для этой загрузки").into());
    PENDING.with(|r| r.replace(Some(request)));
    p.set_save_prefs(false);
    p.set_save_dialog(true);
}

pub fn likes(api: Arc<Api>, tracks: Vec<Track>) {
    ask(api, PathBuf::from("Likes"), Naming::Plain, tracks, true);
}

pub fn start(api: Arc<Api>, folder: &Path, naming: Naming, tracks: Vec<Track>) {
    let dir = if folder.as_os_str().is_empty() { PathBuf::from("Tracks") } else { folder.to_owned() };
    ask(api, dir, naming, tracks, false);
}
