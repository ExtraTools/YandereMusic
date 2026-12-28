//! Slint-кэш обложек поверх `yamusic_core::data::images::Loader`.

use slint::{Image, Model, Rgba8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use yamusic_core::data::images::{Ask, Loader};

/// Бюджет кэша обложек на телефоне.
const BUDGET: usize = 16 << 20;

/// Маркер видимой обложки. Слабая ссылка освобождает слот и при отмене загрузки.
#[derive(Default)]
pub struct Tile {
    owner: Rc<()>,
    pending: Weak<()>,
}

impl Tile {
    pub fn pending(&self) -> bool {
        self.pending.strong_count() > 0
    }
}

#[path = "../../shared/window_rows.rs"]
mod window_rows;

/// Модель владеет текстом нескольких экранов и миниатюрами только текущего окна.
/// При ответе из кэша меняется одна строка, а не весь список.
struct Rows {
    text: window_rows::WindowRows<crate::Row>,
    covers: RefCell<HashMap<usize, Image>>,
    notify: slint::ModelNotify,
}

impl Model for Rows {
    type Data = crate::Row;

    fn row_count(&self) -> usize {
        self.text.len()
    }

    fn row_data(&self, index: usize) -> Option<crate::Row> {
        let mut row = (*self.text.get(index)?).clone();
        if let Some(cover) = self.covers.borrow().get(&index) {
            row.cover = cover.clone();
        }
        Some(row)
    }

    fn model_tracker(&self) -> &dyn slint::ModelTracker {
        &self.notify
    }
}

#[derive(Default)]
pub struct RowArt {
    range: std::ops::Range<usize>,
    tiles: HashMap<usize, Tile>,
    rows: Option<Rc<Rows>>,
}

impl RowArt {
    pub fn set_window(&mut self, first: i32, end: i32) -> bool {
        let range = first.max(0) as usize..end.max(0) as usize;
        if self.range == range { return false; }
        self.range = range;
        true
    }

    /// Список заменён. Даже у строки с тем же номером теперь может быть другая обложка.
    pub fn new_model(
        &mut self,
        images: &Images,
        len: usize,
        build: impl Fn(usize) -> crate::Row + 'static,
    ) -> slint::ModelRc<crate::Row> {
        self.tiles.clear();
        images.prune_rows();
        let model = Rc::new(Rows {
            text: window_rows::WindowRows::new(len, build),
            covers: RefCell::default(),
            notify: slint::ModelNotify::default(),
        });
        self.rows = Some(model.clone());
        slint::ModelRc::from(model)
    }

    pub fn load<'a>(&mut self, images: &Images, px: u32, uri: impl Fn(usize) -> Option<&'a str>) {
        let Some(model) = &self.rows else { return };
        let before = self.tiles.len();
        self.tiles.retain(|&i, _| {
            if self.range.contains(&i) { return true; }
            let removed = model.covers.borrow_mut().remove(&i).is_some();
            if removed { model.notify.row_changed(i); }
            false
        });
        if before != self.tiles.len() { images.prune_rows(); }
        for i in (self.range.start..self.range.end.min(model.row_count())).rev() {
            let Some(uri) = uri(i).filter(|s| !s.is_empty()) else { continue };
            let tile = self.tiles.entry(i).or_default();
            if tile.pending() || model.covers.borrow().contains_key(&i) { continue; }
            let weak = Rc::downgrade(model);
            images.get_for_tile(&yamusic_core::api::pic(uri, px), px, tile, move |img| {
                let Some(model) = weak.upgrade() else { return };
                model.covers.borrow_mut().insert(i, img.clone());
                model.notify.row_changed(i);
            });
        }
    }
}

enum Owner {
    Portrait,
    Tile(Weak<()>),
    Row(Weak<dyn Model<Data = crate::PRow>>),
    Card(Weak<dyn Model<Data = crate::PCard>>),
}

struct Waiter {
    owner: Option<Owner>,
    deliver: Box<dyn FnOnce(&Image)>,
}

impl Waiter {
    fn alive(&self) -> bool {
        match &self.owner {
            Some(Owner::Tile(tile)) => tile.strong_count() > 0,
            Some(Owner::Row(row)) => row.strong_count() > 0,
            Some(Owner::Card(card)) => card.strong_count() > 0,
            Some(Owner::Portrait) | None => true,
        }
    }
}

struct Entry {
    image: Image,
    bytes: usize,
    tick: u64,
}

#[derive(Default)]
struct Inner {
    cache: HashMap<String, Entry>,
    bytes: usize,
    tick: u64,
    waiting: HashMap<String, Vec<Waiter>>,
}

/// Кэш обложек в UI-потоке с бюджетом по байтам.
#[derive(Clone)]
pub struct Images {
    inner: Rc<RefCell<Inner>>,
    loader: Loader,
}

thread_local! {
    static CURRENT: RefCell<Option<Images>> = const { RefCell::new(None) };
}

impl Images {
    pub fn new() -> Images {
        // Рабочие потоки принадлежат процессу. При пересоздании Activity повторно используем пул.
        static LOADER: std::sync::OnceLock<Loader> = std::sync::OnceLock::new();
        let loader = LOADER.get_or_init(|| Loader::new(|key, img| {
            // Копируем пиксели на рабочем потоке. На кадр остаётся только обёртка Image.
            let img = img.map(|mut img| {
                if key.ends_with(":portrait") {
                    fade_bottom(&mut img.pixels, img.width as usize, img.height as usize);
                }
                SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&img.pixels, img.width, img.height)
            });
            let _ = slint::invoke_from_event_loop(move || {
                CURRENT.with(|c| {
                    if let Some(images) = c.borrow().as_ref() {
                        images.done(key, img);
                    }
                });
            });
        })).clone();
        let images = Images { inner: Default::default(), loader };
        CURRENT.with(|c| *c.borrow_mut() = Some(images.clone()));
        images
    }

    /// `px` — сторона в физических пикселях. Колбэк вызывается сразу, если картинка уже в кэше.
    pub fn get(&self, url: &str, px: u32, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, Ask::Never, None, f)
    }

    /// То же, но запрос снимается `cancel_pending`, если до него не дошла очередь.
    pub fn get_cancellable(&self, url: &str, px: u32, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, Ask::Page, None, f)
    }

    pub fn get_portrait(&self, url: &str, px: u32, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, Ask::Never, Some(Owner::Portrait), f)
    }

    pub fn get_for_tile(&self, url: &str, px: u32, tile: &mut Tile, f: impl FnOnce(&Image) + 'static) {
        let request = Rc::new(());
        tile.pending = Rc::downgrade(&request);
        self.request(url, px, Ask::Shown, Some(Owner::Tile(Rc::downgrade(&tile.owner))), move |image| {
            drop(request);
            f(image);
        });
    }

    pub fn get_for_row(&self, url: &str, px: u32, owner: Weak<dyn Model<Data = crate::PRow>>, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, Ask::Shown, Some(Owner::Row(owner)), f)
    }

    pub fn get_for_card(&self, url: &str, px: u32, owner: Weak<dyn Model<Data = crate::PCard>>, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, Ask::Shown, Some(Owner::Card(owner)), f)
    }

    /// Общая обложка для строки и мини-плеера. На промахе не создаём
    /// дополнительный сетевой запрос.
    pub fn cached(&self, url: &str, px: u32) -> Option<Image> {
        if !yamusic_core::data::images::artwork() { return None; }
        let mut inner = self.inner.borrow_mut();
        inner.tick += 1;
        let tick = inner.tick;
        let e = inner.cache.get_mut(&format!("{url}#{px}"))?;
        e.tick = tick;
        Some(e.image.clone())
    }

    pub fn prune_rows(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.waiting.retain(|_, waiters| {
            waiters.retain(Waiter::alive);
            !waiters.is_empty()
        });
        self.loader.retain_shown(|key| inner.waiting.contains_key(key));
    }

    fn request(&self, url: &str, px: u32, ask: Ask, owner: Option<Owner>, f: impl FnOnce(&Image) + 'static) {
        if !yamusic_core::data::images::artwork() { return; }
        if url.trim_start_matches("https://").is_empty() {
            return;
        }
        let key = if matches!(owner, Some(Owner::Portrait)) {
            format!("{url}#{px}:portrait")
        } else {
            format!("{url}#{px}")
        };
        let mut inner = self.inner.borrow_mut();
        inner.tick += 1;
        let tick = inner.tick;
        if let Some(e) = inner.cache.get_mut(&key) {
            e.tick = tick;
            let image = e.image.clone();
            drop(inner);
            f(&image);
            return;
        }
        let first = !inner.waiting.contains_key(&key);
        inner.waiting.entry(key.clone()).or_default().push(Waiter { owner, deliver: Box::new(f) });
        drop(inner);
        if !first {
            self.loader.promote(&key, ask);
            return;
        }
        if let Some(old) = self.loader.enqueue(key, px, ask) {
            self.forget(&old);
        }
    }

    fn forget(&self, key: &str) {
        let waiters = self.inner.borrow_mut().waiting.remove(key);
        drop(waiters);
    }

    /// Убрать из очереди отменяемые запросы, которые ещё не начали качать.
    pub fn cancel_pending(&self) {
        for key in self.loader.cancel_pending() {
            self.forget(&key);
        }
    }

    pub fn reset(&self) {
        self.cancel_pending();
        *self.inner.borrow_mut() = Inner::default();
    }

    pub fn clear(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.cache.clear();
        inner.bytes = 0;
    }

    fn evict(inner: &mut Inner, limit: usize) {
        while inner.bytes > limit && inner.cache.len() > 1 {
            let oldest = inner.cache.iter().min_by_key(|(_, e)| e.tick).map(|(k, _)| k.clone()).unwrap();
            let e = inner.cache.remove(&oldest).unwrap();
            inner.bytes -= e.bytes;
        }
    }

    fn done(&self, key: String, img: Option<SharedPixelBuffer<Rgba8Pixel>>) {
        let mut inner = self.inner.borrow_mut();
        let Some(waiters) = inner.waiting.remove(&key) else { return };
        let Some(buf) = img else { return };
        if !waiters.iter().any(Waiter::alive) { return; }
        let bytes = buf.as_bytes().len();
        let image = Image::from_rgba8(buf);
        inner.tick += 1;
        let tick = inner.tick;
        inner.bytes += bytes;
        inner.cache.insert(key, Entry { image: image.clone(), bytes, tick });
        Self::evict(&mut inner, BUDGET);
        drop(inner);
        for w in waiters {
            if w.alive() { (w.deliver)(&image); }
        }
    }
}

/// Портрет плавно исчезает у плашки трека. Меняем альфа-канал ещё до
/// передачи пикселей в Slint, не копируем большой буфер на каждом показе.
fn fade_bottom(pixels: &mut [u8], w: usize, h: usize) {
    for y in h * 6 / 10..h {
        let k = ((0.92 - y as f32 / h as f32) / 0.32).clamp(0.0, 1.0);
        let k = k * k * (3.0 - 2.0 * k);
        for alpha in pixels[y * w * 4..(y + 1) * w * 4].iter_mut().skip(3).step_by(4) {
            *alpha = (f32::from(*alpha) * k) as u8;
        }
    }
}

#[test]
fn portrait_fade_only_changes_alpha_below_the_face() {
    let mut image = [18, 19, 20, 200].repeat(20);
    fade_bottom(&mut image, 2, 10);
    for (i, px) in image.as_chunks::<4>().0.iter().enumerate() {
        assert_eq!(&px[..3], &[18, 19, 20]);
        if i < 12 { assert_eq!(px[3], 200); }
    }
    assert!(image[19 * 4 + 3] < 5);
}
