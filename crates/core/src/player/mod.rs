//! Движок воспроизведения: очередь, сессия волны, предзагрузка и аудиопоток.

mod engine;
mod queue;
pub mod trailer;

type LocalAudio = fn(&crate::api::Track) -> Box<dyn Iterator<Item = (std::fs::File, String)>>;
pub static LOCAL_AUDIO: std::sync::OnceLock<LocalAudio> = std::sync::OnceLock::new();
type DeviceLibrary = fn() -> Arc<Vec<Track>>;
pub static DEVICE_LIBRARY: std::sync::OnceLock<DeviceLibrary> = std::sync::OnceLock::new();
pub static DEVICE_PAGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub static PREFETCH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
mod wave_session;

use crate::api::{Account, Batch, Res, Track, WAVE};
use crate::audio::decode::Decoded;
use crate::audio::eq::EqParams;
use crate::audio::stream::Buf;
use std::collections::HashSet;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use engine::Engine;
use wave_session::Resume;

#[derive(Clone, PartialEq, Default, Debug)]
pub enum Status {
    #[default]
    LoggedOut,
    Connecting,
    Ready,
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ListKind {
    Playlist,
    Album,
    Artist,
    Likes,
    Tracks,
}

/// Что сейчас играет.
#[derive(Clone, PartialEq, Debug, Default)]
pub enum Source {
    #[default]
    Wave,
    /// Волна по станции: `artist:ID`, `track:ID`, `album:ID`, `playlist:UID_KIND`.
    Seed { station: String, header: String, title: String },
    List { kind: ListKind, id: String, title: String },
}

impl Source {
    pub fn station(&self) -> Option<&str> {
        match self {
            Source::Wave => Some(WAVE),
            Source::Seed { station, .. } => Some(station),
            Source::List { .. } => None,
        }
    }
}

/// Что играть, когда список закончится.
#[derive(Clone, Debug)]
pub enum After {
    Loop,
    Wave(Source),
}

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

/// Таймер принадлежит плееру, чтобы не зависеть от жизненного цикла окна.
#[derive(Clone, Debug)]
pub enum SleepTimer {
    At(Instant),
    AfterTrack(String),
}

/// Источник выбран при открытии файла. Наличие другой копии не меняет его.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioOrigin {
    Network,
    Cache,
    Download,
}

#[derive(Clone, Default)]
pub struct Shared {
    pub sleep_timer: Option<SleepTimer>,
    pub status: Status,
    pub uid: String,
    pub login: String,
    pub has_plus: bool,
    pub track: Option<Track>,
    pub source: Source,
    pub upcoming: Arc<[Track]>,
    pub playing: bool,
    /// Пауза по воле слушателя, а не ожидание следующего трека.
    pub paused: bool,
    pub likes_revision: i32,
    /// Доступно только после начальной загрузки списка, а не из фрагментов волны.
    pub likes_count: Option<usize>,
    /// Текущий трек в «Не нравится».
    pub disliked: bool,
    pub loading: bool,
    /// Декодер ждёт данные. Позиция трека и MediaSession в это время стоят.
    pub buffering: bool,
    pub position: f32,
    pub track_generation: u64,
    pub(super) seek_request: u64,
    pub duration: f32,
    pub volume: f32,
    pub repeat: Repeat,
    pub shuffle: bool,
    pub error: Option<(String, Instant)>,
    /// Трек продолжен с того места, где его оставили в прошлый раз: плеер виден сразу, на паузе.
    pub resumed: bool,
    pub restore_device_page: bool,
    /// Формат играющего файла: «MP3 320», «AAC».
    pub format: String,
    pub signal: Option<(AudioOrigin, crate::audio::decode::SignalInfo)>,
    /// Сколько прослушиваний принял сервер: по нему обновляется история.
    pub plays_sent: u64,
}

/// Как положение ползунка громкости переводится в усиление.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Loudness {
    Square,
    /// 50 дБ на всю шкалу: каждый шаг ползунка на слух одинаковый (#44).
    Decibels,
}

pub enum Cmd {
    Login(String),
    Logout,
    PlayPause,
    /// Идемпотентная пауза для аудиофокуса, гарнитуры и таймера.
    Pause,
    SetSleepTimer(Option<SleepTimer>),
    /// В скрытом окне на паузе не повторяем сетевой вход по таймеру.
    Visible(bool),
    /// Снять с паузы (если уже играет — ничего не делать).
    Resume,
    Next,
    Prev,
    Seek(f32),
    Volume(f32),
    /// Уровень мультимедиа на телефоне. Звук уже регулирует сама система.
    #[cfg(any(target_os = "android", test))]
    SystemVolume(i32, i32),
    Loudness(Loudness),
    LikeTrack(Track, Option<LikeCompleted>),
    Dislike(Option<LikeCompleted>),
    /// Дизлайк трека из меню или снять его, если уже стоит; трек не пропускается.
    DislikeTrack(Track, Option<LikeCompleted>),
    Wave(Source),
    /// Закрыть текущий источник и сразу начать «Мою волну», даже с паузы.
    BackToWave,
    /// Заново начать «Мою волну» с настройками (seeds `setting…`).
    TuneWave(Vec<String>),
    PlayList { source: Source, tracks: Vec<Track>, start: usize, after: After },
    /// Перейти к треку из очереди (индекс в `upcoming`).
    Jump(usize),
    Repeat(Repeat),
    Shuffle(bool),
    /// «Играть следующим» (`next`) или «Добавить в конец очереди».
    Enqueue { tracks: Vec<Track>, next: bool },
    /// Переключатель «Треки 18+».
    AllowExplicit(bool),
    /// Сколько треки перетекают друг в друга; ноль — без кроссфейда.
    Crossfade(Duration),
    /// Приложение закрывается: записать в Ynison, где остановились, и ответить.
    Leave(Sender<()>),
    /// Перевести воспроизведение на другое устройство (`Some(id)`) или забрать на это (`None`).
    TransferDevice(Option<String>, Box<dyn FnOnce(Res<()>) + Send>),
}

#[derive(Clone, PartialEq, Eq)]
struct PrefetchKey {
    id: String,
    // Тот же ID в потоке и на диске не означает тот же файл.
    local: Option<String>,
    quality: u8,
}

impl PrefetchKey {
    fn current(id: &str) -> Self {
        Self { id: id.to_owned(), local: None, quality: crate::api::QUALITY.load(std::sync::atomic::Ordering::Relaxed) }
    }

    fn for_track(t: &Track) -> Self {
        let mut key = Self::current(&t.id);
        if t.from_device() { key.local = Some(t.cover.clone().unwrap_or_default()); }
        key
    }

    fn same_source(&self, t: &Track) -> bool {
        self.id == t.id && self.local.as_deref() == t.from_device().then(|| t.cover.as_deref().unwrap_or_default())
    }

    fn accepts(&self, t: &Track) -> bool {
        self.same_source(t) && self.matches(&t.id)
    }

    fn matches(&self, id: &str) -> bool {
        self.id == id && self.quality == crate::api::QUALITY.load(std::sync::atomic::Ordering::Relaxed)
    }
}

type Audio = (Arc<Buf>, Decoded, String, AudioOrigin);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reaction {
    Like,
    Dislike,
}

impl Reaction {
    fn applied(self, saved: Option<Self>, remove: bool) -> Option<Self> {
        if remove { saved.filter(|old| *old != self) } else { Some(self) }
    }
}

enum Msg {
    Cmd(Cmd),
    OutputFault,
    Ynison,
    Seek { seconds: f32, track_generation: u64, request: u64 },
    Account(u64, Res<Account>),
    Likes(u64, Res<Vec<String>>),
    Dislikes(u64, Res<Vec<String>>),
    ReactionFinished { uid: String, id: String, seq: u64, kind: Reaction, remove: bool, result: Res<()> },
    Batch { res: Res<Batch>, replace: bool, gen: u64 },
    Audio { gen: u64, res: Res<Audio> },
    Prefetch { request: u64, key: PrefetchKey, res: Res<Audio> },
    Resume(u64, Res<Option<Resume>>),
    DeviceResume(u64, engine::local::Restored),
    Remote { request: u64, paused: bool, res: Res<Option<Resume>> },
    TransferOut { session: u64, request: u64 },
    Claimed { session: u64, request: u64, res: Res<Option<Resume>>, done: Box<dyn FnOnce(Res<()>) + Send> },
    PlaySent,
}

type Notify = Arc<dyn Fn() + Send + Sync>;
pub type LikeCompleted = Box<dyn FnOnce(&Track, bool, &Res<()>) + Send>;
type Job = Box<dyn FnOnce() + Send>;
pub type Likes = Arc<Mutex<HashSet<String>>>;

#[derive(Clone)]
pub struct Player {
    tx: Sender<Msg>,
    shared: Arc<Mutex<Shared>>,
    likes: Likes,
    dislikes: Likes,
    pub eq: Arc<EqParams>,
}

impl Player {
    pub fn spawn(notify: Notify) -> Player {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared { volume: 0.6, ..Default::default() }));
        let likes: Likes = Default::default();
        let eq: Arc<EqParams> = Default::default();
        let dislikes: Likes = Default::default();
        let p = Player { tx: tx.clone(), shared: shared.clone(), likes: likes.clone(), dislikes: dislikes.clone(), eq: eq.clone() };
        thread::Builder::new()
            .name("audio".into())
            .spawn(move || {
                let mut engine = Engine::new(tx, shared, likes, notify, eq);
                engine.dislikes = dislikes;
                engine.run(rx)
            })
            .expect("audio thread");
        p
    }

    pub fn send(&self, c: Cmd) {
        // Логируем вид команды до передачи движку. Содержимое команд приватно.
        crate::diagnostics::event("Плеер", match &c {
            Cmd::Login(_) => "Подключение",
            Cmd::Logout => "Выход",
            Cmd::Pause => "Пауза",
            Cmd::Resume => "Продолжить",
            Cmd::PlayPause => "Воспроизведение или пауза",
            Cmd::SetSleepTimer(Some(_)) => "Таймер включён",
            Cmd::SetSleepTimer(None) => "Таймер отключён",
            Cmd::Visible(true) => "На переднем плане",
            Cmd::Visible(false) => "В фоне",
            Cmd::Next => "Следующий трек",
            Cmd::Prev => "Предыдущий трек",
            Cmd::Jump(_) | Cmd::Enqueue { .. } => "Очередь",
            Cmd::Seek(_) => "Перемотка",
            Cmd::Volume(_) | Cmd::Loudness(_) => "Громкость",
            #[cfg(any(target_os = "android", test))]
            Cmd::SystemVolume(..) => "Громкость",
            Cmd::LikeTrack(..) => "Отметка нравится",
            Cmd::Dislike(_) | Cmd::DislikeTrack(..) => "Отметка не нравится",
            Cmd::Wave(_) | Cmd::TuneWave(_) => "Запуск волны",
            Cmd::BackToWave => "Возврат к Моей волне",
            Cmd::PlayList { .. } => "Запуск списка",
            Cmd::Repeat(_) => "Повтор",
            Cmd::Shuffle(true) => "Перемешивание включено",
            Cmd::Shuffle(false) => "Перемешивание отключено",
            Cmd::AllowExplicit(_) => "Фильтр контента",
            Cmd::Crossfade(_) => "Плавный переход",
            Cmd::Leave(_) => "Завершение",
            Cmd::TransferDevice(..) => "Выбор устройства",
        });
        if let Cmd::PlayList { tracks, start, .. } = &c {
            crate::diagnostics::detail("Очередь", "Выбран список", &[
                ("Всего", tracks.len() as u64), ("Начало", start.saturating_add(1) as u64),
                ("На устройстве", tracks.first().is_some_and(Track::from_device) as u64),
            ]);
        }
        if self.tx.send(Msg::Cmd(c)).is_err() {
            crate::diagnostics::error("Плеер", "Канал команд закрыт", &[]);
        }
    }

    /// Перед выходом: дождаться, пока Ynison запишет, где остановились, но не дольше 3 секунд.
    pub fn leave(&self) {
        let (done, wait) = mpsc::channel();
        self.send(Cmd::Leave(done));
        let _ = wait.recv_timeout(Duration::from_secs(3));
    }

    /// Сразу запоминаем выбранное время, иначе бегунок на миг вернётся к старой позиции.
    pub fn seek(&self, seconds: f32) -> Option<f32> {
        let mut s = self.shared.lock().unwrap();
        if !seconds.is_finite() || s.track.is_none() || s.duration <= 0.0 {
            return None;
        }
        let seconds = seconds.clamp(0.0, s.duration);
        let request = s.seek_request.wrapping_add(1);
        self.tx.send(Msg::Seek { seconds, track_generation: s.track_generation, request }).ok()?;
        crate::diagnostics::detail("Плеер", "Перемотка", &[("Секунд", seconds as u64)]);
        s.seek_request = request;
        s.position = seconds;
        Some(seconds)
    }

    /// Короткий снимок для позиции в интерфейсе, без копирования очереди и метаданных.
    pub fn progress(&self) -> (f32, f32, Option<SleepTimer>) {
        let s = self.shared.lock().unwrap();
        (s.position, s.duration, s.sleep_timer.clone())
    }

    pub fn state(&self) -> Shared {
        self.shared.lock().unwrap().clone()
    }

    pub fn is_liked(&self, id: &str) -> bool {
        self.likes.lock().unwrap().contains(id)
    }

    pub fn is_disliked(&self, id: &str) -> bool {
        self.dislikes.lock().unwrap().contains(id)
    }
}
