//! Фоновая загрузка и декодирование обложек в RGBA без привязки к UI-фреймворку.
//! Последний запрос обслуживается первым — при прокрутке видимые обложки приходят раньше.

mod disk;
mod embedded;
pub use embedded::LOCAL_ART;
pub use disk::{clear_cache, set_cache_limit, usage};

use crate::config::log;
use reqwest::blocking::Client;
use std::io::{Cursor, Read};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const WORKERS: usize = 4;
/// Ограничение запросов, которые можно снять с очереди при быстрой прокрутке.
const QUEUED: usize = 128;
const MAX_BYTES: usize = 8 << 20;

/// Декодированное изображение в RGBA8.
pub struct RgbaImage {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Когда запрос можно снять с очереди.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ask {
    Never,
    /// При уходе со страницы.
    Page,
    /// И при прокрутке: строка спросит обложку снова, когда вернётся на экран.
    Shown,
}

/// (ключ `url#px`, размер, когда снимать)
type Queue = Arc<(Mutex<Vec<(String, u32, Ask)>>, Condvar)>;
type OnDone = Arc<dyn Fn(String, Option<RgbaImage>) + Send + Sync>;

fn original(bytes: &[u8]) -> Option<image::DynamicImage> {
    if bytes.len() > MAX_BYTES { return None; }
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(32 << 20);
    reader.limits(limits);
    reader.decode().ok()
}

/// Декодировать картинку и уменьшить так, чтобы большая сторона не превышала `px`.
pub fn decode(bytes: &[u8], px: u32) -> Option<RgbaImage> {
    if px == 0 { return None; }
    let img = original(bytes)?;
    let img = if img.width() > px || img.height() > px {
        let (w, h) = if img.width() >= img.height() {
            (px, (px as u64 * img.height() as u64 / img.width() as u64).max(1) as u32)
        } else {
            ((px as u64 * img.width() as u64 / img.height() as u64).max(1) as u32, px)
        };
        // У JPEG и других RGB8 альфа всегда 255. Добавляем её уже к уменьшенной
        // копии, чтобы не разворачивать ещё один полноразмерный буфер в каждом
        // рабочем потоке. У остальных форматов сохраняем порядок преобразований.
        let thumbnail = px <= 192 && img.width() / w >= 3 && img.height() / h >= 3;
        match img {
            image::DynamicImage::ImageRgb8(rgb) => {
                image::DynamicImage::ImageRgb8(scale(&rgb, w, h, thumbnail)).into_rgba8()
            }
            other => scale(&other.into_rgba8(), w, h, thumbnail),
        }
    } else {
        img.into_rgba8()
    };
    let (width, height) = (img.width(), img.height());
    Some(RgbaImage { pixels: img.into_raw(), width, height })
}

fn scale<P: image::Pixel<Subpixel = u8> + 'static>(
    img: &image::ImageBuffer<P, Vec<u8>>, w: u32, h: u32, thumbnail: bool,
) -> image::ImageBuffer<P, Vec<u8>> {
    // Если сервер проигнорировал запрошенный размер, не создаём большой
    // промежуточный буфер f32 ради миниатюры.
    if thumbnail {
        image::imageops::thumbnail(img, w, h)
    } else {
        image::imageops::resize(img, w, h, image::imageops::FilterType::Triangle)
    }
}

/// Общий выключатель для интерфейса, медиасессии и тегов загрузок.
static ARTWORK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_artwork(enabled: bool) {
    ARTWORK.store(enabled, std::sync::atomic::Ordering::Release);
}

pub fn artwork() -> bool {
    ARTWORK.load(std::sync::atomic::Ordering::Acquire)
}

pub fn fetch(http: &Client, url: &str) -> Option<Vec<u8>> {
    fetch_with(url, || Some(http.clone()))
}

/// При попадании в кэш не запускаем HTTP и его служебные потоки.
pub fn fetch_with(url: &str, client: impl FnOnce() -> Option<Client>) -> Option<Vec<u8>> {
    if !artwork() { return None; }
    if url.starts_with("rs-art:") { return embedded::fetch(url).filter(|bytes| original(bytes).is_some()); }
    disk::fetch(url, || download(&client()?, url).filter(|bytes| original(bytes).is_some()))
}

fn load_image(url: &str, px: u32, client: impl FnOnce() -> Option<Client>) -> Option<RgbaImage> {
    if !artwork() { return None; }
    if url.starts_with("rs-art:") { return decode(&embedded::fetch(url)?, px); }
    // В кэш попадают только полностью декодированные ответы. При промахе используем
    // результат проверки и для показа, чтобы не декодировать картинку второй раз.
    let mut fresh = None;
    let bytes = disk::fetch(url, || {
        let bytes = download(&client()?, url)?;
        fresh = Some(decode(&bytes, px)?);
        Some(bytes)
    })?;
    fresh.or_else(|| decode(&bytes, px))
}

fn download(http: &Client, url: &str) -> Option<Vec<u8>> {
    let resp = http.get(url).send().and_then(|r| r.error_for_status())
        .map_err(|e| log(format!("обложка: {}", e.without_url()))).ok()?;
    let len = resp.content_length().unwrap_or(0);
    if len > MAX_BYTES as u64 { return None; }
    let mut bytes = Vec::with_capacity((len as usize).min(64 * 1024));
    // Лимит применяется и к ответам без Content-Length.
    resp.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= MAX_BYTES && !bytes.is_empty()).then_some(bytes)
}

fn worker(pool: Arc<Mutex<Option<Client>>>, queue: Queue, on_done: OnDone) {
    // В Android нативный поток окна имеет повышенный приоритет. Не даём
    // фоновым декодерам унаследовать его на время прокрутки и смены страниц.
    #[cfg(target_os = "android")]
    // SAFETY: nice меняет только приоритет текущего потока Linux. Ошибка
    // безопасна, загрузчик в этом случае работает с унаследованным приоритетом.
    unsafe { libc::nice(8); }
    let mut client = None;
    loop {
        let (key, px) = {
            let (lock, cv) = &*queue;
            let mut q = lock.lock().unwrap();
            while q.is_empty() {
                q = cv.wait(q).unwrap();
            }
            let (key, px, _) = q.pop().unwrap();
            (key, px)
        };
        let src = key.rsplit_once('#').map_or(key.as_str(), |(u, _)| u);
        let img = load_image(src, px, || {
            if client.is_none() {
                // HTTP создаётся один раз при первом запросе, на рабочем потоке.
                // Поток получает свой дескриптор общего пула и дальше не берёт этот замок.
                let mut http = pool.lock().unwrap();
                if http.is_none() {
                    *http = crate::http_builder().timeout(Duration::from_secs(30))
                        .connect_timeout(Duration::from_secs(10)).build().ok();
                }
                client.clone_from(&http);
            }
            client.clone()
        });
        on_done(key, img);
    }
}

/// Фоновый пул загрузки и декодирования обложек.
#[derive(Clone)]
pub struct Loader {
    queue: Queue,
}

impl Loader {
    /// Запустить пул воркеров; `on_done` вызывается из рабочего потока.
    pub fn new(on_done: impl Fn(String, Option<RgbaImage>) + Send + Sync + 'static) -> Loader {
        let http = Arc::new(Mutex::new(None));
        let queue: Queue = Default::default();
        let on_done: OnDone = Arc::new(on_done);
        #[cfg(target_os = "android")]
        let workers = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(2, WORKERS));
        #[cfg(not(target_os = "android"))]
        let workers = WORKERS;
        for i in 0..workers {
            let (http, queue, on_done) = (http.clone(), queue.clone(), on_done.clone());
            std::thread::Builder::new()
                .name(format!("img{i}"))
                .spawn(move || worker(http, queue, on_done))
                .expect("img thread");
        }
        Loader { queue }
    }

    /// Поставить запрос в очередь; возвращает снятый ключ, если очередь переполнена.
    pub fn enqueue(&self, key: String, px: u32, ask: Ask) -> Option<String> {
        let (lock, cv) = &*self.queue;
        let mut q = lock.lock().unwrap();
        q.push((key, px, ask));
        let full = q.iter().filter(|e| e.2 != Ask::Never).count() > QUEUED;
        let old = if full {
            q.iter().position(|e| e.2 == Ask::Shown)
                .or_else(|| q.iter().position(|e| e.2 == Ask::Page))
                .map(|i| q.remove(i).0)
        } else { None };
        drop(q);
        cv.notify_one();
        old
    }

    /// Поднять приоритет уже стоящего в очереди запроса.
    pub fn promote(&self, key: &str, ask: Ask) {
        let (lock, _) = &*self.queue;
        let mut q = lock.lock().unwrap();
        if let Some(e) = q.iter_mut().find(|e| e.0 == key) {
            e.2 = e.2.min(ask);
        }
    }

    /// Убираем строки далеко за пределами окна, не затрагивая шторку, плеер и карточки.
    pub fn retain_shown(&self, keep: impl Fn(&str) -> bool) {
        let mut q = self.queue.0.lock().unwrap();
        q.retain(|(key, _, ask)| *ask != Ask::Shown || keep(key));
    }

    /// Снять из очереди отменяемые запросы и вернуть их ключи.
    pub fn cancel_pending(&self) -> Vec<String> {
        let (lock, _) = &*self.queue;
        let mut q = lock.lock().unwrap();
        let dropped: Vec<String> = q.iter().filter(|e| e.2 != Ask::Never).map(|e| e.0.clone()).collect();
        q.retain(|e| e.2 == Ask::Never);
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_or_oversized_images() {
        assert!(decode(&[], 64).is_none());
        assert!(decode(&[0; 20], 0).is_none());
        assert!(decode(&vec![0; MAX_BYTES + 1], 64).is_none());
        let pixels = image::RgbaImage::new(4097, 1);
        let mut bytes = Cursor::new(Vec::new());
        pixels.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        assert!(decode(&bytes.into_inner(), 64).is_none());
    }

    #[test]
    fn rgb_resize_matches_full_rgba_for_both_filters() {
        let rgb = image::RgbImage::from_fn(631, 327, |x, y| {
            image::Rgb([x as u8, (x * y) as u8, (y + x) as u8])
        });
        for format in [image::ImageFormat::Jpeg, image::ImageFormat::Png] {
            let mut buf = Cursor::new(Vec::new());
            rgb.write_to(&mut buf, format).unwrap();
            let img = original(buf.get_ref()).unwrap();
            assert!(matches!(img, image::DynamicImage::ImageRgb8(_)));
            let full = img.into_rgba8();
            for px in [1, 128, 192, 193, 513, 630] {
                let h = (px * full.height() / full.width()).max(1);
                let expected = scale(&full, px, h, px <= 192);
                let actual = decode(buf.get_ref(), px).unwrap();
                assert_eq!((actual.width, actual.height), (px, h));
                assert_eq!(&actual.pixels, expected.as_raw());
            }
        }
    }

    #[test]
    fn oversized_thumbnail_preserves_aspect_ratio_and_alpha() {
        for (src, dst) in [((768, 384), (128, 64)), ((384, 768), (64, 128)), ((84, 106), (84, 106))] {
            let rgba = [51, 35, 217, 115];
            let pixels = image::RgbaImage::from_pixel(src.0, src.1, image::Rgba(rgba));
            let mut buf = Cursor::new(Vec::new());
            pixels.write_to(&mut buf, image::ImageFormat::Png).unwrap();
            let out = decode(buf.get_ref(), 128).unwrap();
            assert_eq!((out.width, out.height), dst);
            assert!(out.pixels.as_chunks::<4>().0.iter().all(|p| *p == rgba));
        }
    }

    #[test]
    fn scrolling_prunes_only_invisible_tracks() {
        let loader = Loader { queue: Default::default() };
        for (name, ask) in [("player", Ask::Never), ("header", Ask::Page), ("old", Ask::Shown),
            ("visible", Ask::Shown), ("same", Ask::Shown)] {
            loader.enqueue(name.into(), 128, ask);
        }
        loader.promote("same", Ask::Never);
        loader.retain_shown(|name| name == "visible");
        assert_eq!(loader.cancel_pending(), ["header", "visible"]);
        assert_eq!(loader.queue.0.lock().unwrap().len(), 2);
    }

    #[test]
    fn page_queue_is_bounded_and_preserves_playing_cover() {
        let loader = Loader { queue: Default::default() };
        loader.enqueue("playing".into(), 64, Ask::Never);
        for i in 0..QUEUED { assert!(loader.enqueue(i.to_string(), 64, Ask::Page).is_none()); }
        assert_eq!(loader.enqueue("last".into(), 64, Ask::Page).as_deref(), Some("0"));
        assert_eq!(loader.cancel_pending().len(), QUEUED);
        assert_eq!(loader.queue.0.lock().unwrap()[0].0, "playing");
    }
}
