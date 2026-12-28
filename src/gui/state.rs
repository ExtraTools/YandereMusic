//! Состояние интерфейса, разложенное по доменам.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use slint::{Image, Rgba8Pixel, SharedPixelBuffer, Timer};
use yamusic_core::api::{Album, Card, Pin, Playlist, RadioStation, SearchHistoryEntry, Track};
use yamusic_core::config::Config;
use yamusic_core::data::net_store::{Data, Net};
use yamusic_core::player::trailer::Trailer;

use super::scroll_memory;

/// В каталоге и на диске может быть один id, а у двух песен одна обложка.
/// Запоздалому декодированию принадлежит только создавшая его карточка.
pub(super) struct PlayingCard {
    id: String,
    cover: Option<String>,
    device: bool,
}

impl PlayingCard {
    pub fn new(t: &Track) -> Rc<Self> {
        Rc::new(Self { id: t.id.clone(), cover: t.cover.clone(), device: t.from_device() })
    }

    pub fn matches(&self, t: &Track) -> bool {
        self.device == t.from_device() && self.id == t.id && self.cover == t.cover
    }
}

/// Живое пятно «Моей волны»: что уже отправлено потоку анимации, повторно одно и то же не шлётся.
#[derive(Default)]
pub(super) struct VibeAnim {
    pub handle: Option<crate::vibe::Vibe>,
    pub mounted: bool,
    pub visible: Option<bool>,
    pub playing: Option<bool>,
    pub palette: Option<crate::vibe::Palette>,
    /// Трек и был ли он лайкнут: лайк того же трека — вспышка, как у оригинала.
    pub like: Option<(String, bool)>,
    /// Кадры не успевали: до перезапуска остаётся неподвижная картинка.
    pub failed: bool,
    /// Видимая часть холста в пикселях счёта; нули — страница её ещё не сообщила.
    pub crop: [usize; 4],
}

#[derive(Default)]
pub(super) struct NavState {
    pub history: Vec<scroll_memory::Visit>,
    pub forward: Vec<scroll_memory::Visit>,
}

#[derive(Default)]
pub(super) struct WaveUiState {
    pub wheel: Vec<yamusic_core::api::WheelItem>,
    /// Для какой волны загружено колесо; None — ещё не грузили.
    pub wheel_seeds: Option<Vec<String>>,
    /// Настройки «Моей волны», выбранные здесь (seeds `setting…`).
    pub tune_seeds: Vec<String>,
    /// Волны в Коллекции, ключи — `api::wave_key`.
    pub liked: HashSet<String>,
    /// Пункты меню волны, чей запрос ещё идёт: повторный клик по ним ничего не делает.
    pub busy: HashSet<&'static str>,
    /// Настройки «Моей волны» с сервера, выбранный вариант в каждой группе и картинки вариантов.
    pub tune: Vec<(yamusic_core::api::WaveSettingGroup, usize, Vec<Image>)>,
    /// Фото исполнителя для «Моей волны» как пришло; `cutout_gen` растёт с каждой сменой фото.
    pub cutout_raw: Option<SharedPixelBuffer<Rgba8Pixel>>,
    pub cutout_gen: u64,
    /// С какой доли высоты фото растворять его низ — сообщает раскладка страницы волны.
    pub cutout_from: Option<f32>,
    /// Фото растворяется в фоне: следующий расчёт — когда закончится этот.
    pub cutout_busy: bool,
    pub blob_src: Option<SharedPixelBuffer<Rgba8Pixel>>,
    pub blob_requested: bool,
    pub vibe_key: Option<(bool, Option<[u8; 3]>)>,
    pub vibe: VibeAnim,
}

#[derive(Default)]
pub(super) struct CollectionState {
    pub pins: Vec<Pin>,
    /// Когда закрепы последний раз сверялись с сервером: их могли поменять в другом клиенте.
    pub pins_checked: Option<Instant>,
    pub playlists: Vec<Playlist>,
    pub albums: Vec<Album>,
    pub shown: Option<Arc<Data>>,
    pub pl_tab: usize,
    pub album_tab: usize,
    pub liked_albums: HashSet<String>,
    pub liked_playlists: HashSet<String>,
    pub pending_playlist_likes: HashMap<String, Arc<()>>,
    pub playlist_card_menu: Option<(String, String)>,
}

#[derive(Default)]
pub(super) struct ListState {
    pub device_pending: bool,
    pub device_request: u64,
    pub key: Option<String>,
    pub shown: Option<Arc<Data>>,
    pub view: Vec<usize>,
    /// Только что созданный плейлист: когда откроется, сразу править название.
    pub rename_key: Option<String>,

}

#[derive(Default)]
pub(super) struct ArtistState {
    pub key: Option<String>,
    pub shown: Option<Arc<Data>>,
    pub tracks: Vec<Track>,
    pub liked: HashSet<String>,
    /// None, пока список не пришёл с сервера.
    pub disliked: Option<HashSet<String>>,
}

#[derive(Default)]
pub(super) struct SearchState {
    pub shown: Option<Arc<Data>>,
    pub results_key: Option<String>,
    pub results_shown: Option<Arc<Data>>,
    pub results: Vec<Track>,
    pub timer: Option<Timer>,
    pub chart: Vec<Track>,
    pub history: Vec<SearchHistoryEntry>,
}

#[derive(Default)]
pub(super) struct BrowseState {
    /// «Смотреть всё»: ключ страницы, её вкладки и выбранная вкладка.
    pub grid_key: Option<String>,
    pub grid_titles: HashMap<String, String>,
    pub grid: Vec<(String, Vec<Card>)>,
    pub grid_tab: usize,
    /// Лендинг по скелету («Жанры», «Эпохи»): id скелета.
    pub landing_key: Option<String>,
    pub cards: HashMap<String, Vec<Card>>,
    pub play_target_request: u64,
}

#[derive(Default)]
pub(super) struct MenuState {
    pub track: Option<Track>,
    pub playlists: Vec<Playlist>,
    /// Картинка, у которой открыли меню «Скопировать изображение».
    pub image: Option<slint::Image>,
}

pub(super) struct LyricsState {
    pub for_key: Option<String>,
    pub track: Option<String>,
    pub timing: super::lyric_timing::Timing,
    /// Текст без меток времени: все строки видны, прокрутка свободная.
    pub is_static: bool,
    pub target: i32,
    pub wheel_timer: Option<Timer>,
    pub mouse_timer: Option<Timer>,
}

impl Default for LyricsState {
    fn default() -> Self {
        Self {
            for_key: None,
            track: None,
            timing: Default::default(),
            is_static: false,
            target: -1,
            wheel_timer: None,
            mouse_timer: None,
        }
    }
}

#[derive(Default)]
pub(super) struct PlaybackUiState {
    pub signal: Option<(yamusic_core::player::AudioOrigin, yamusic_core::audio::decode::SignalInfo)>,
    pub sleep: Option<(bool, u64)>,
    /// Ядро сохраняет тот же Arc, пока состав и метаданные очереди не менялись.
    pub queue: Arc<[Track]>,
    pub queue_classic: bool,
    pub queue_source: Option<yamusic_core::player::Source>,
    pub trailer: Option<Trailer>,
    pub plays_sent: u64,
}

/// Станции «Радио» классического интерфейса.
#[derive(Default)]
pub(super) struct RadioState {
    pub stations: Option<Vec<RadioStation>>,
    pub tiles: Vec<RadioStation>,
    pub requested: bool,
    pub shown: bool,
    /// Жанр, чьи поджанры открыты.
    pub genre: Option<String>,
}

#[derive(Default)]
pub(super) struct ClassicState {
    pub radio: RadioState,
    /// Порядок «Альбомов» и «Исполнителей»: `albums` → `title`.
    pub sort: HashMap<String, String>,
}

pub(super) struct State {
    pub cfg: Config,
    pub dark: bool,
    pub uid: String,
    pub net: Option<Net>,
    /// Пока пользователь ничего не включил, плеер показывается пустым — как в официальном приложении.
    pub started: bool,
    pub plus_warned: bool,
    pub likes_private: bool,
    pub playing_card: Option<Rc<PlayingCard>>,
    pub toast_timer: Option<Timer>,
    /// Включённые серверные эксперименты оригинала (`WebNext…` с группой `on`).
    pub experiments: HashSet<String>,
    pub nav: NavState,
    pub wave: WaveUiState,
    pub collection: CollectionState,
    pub list: ListState,
    pub artist: ArtistState,
    pub search: SearchState,
    pub browse: BrowseState,
    pub menu: MenuState,
    pub lyrics: LyricsState,
    pub playback: PlaybackUiState,
    pub classic: ClassicState,
}

impl State {
    pub(super) fn new(cfg: Config, dark: bool) -> Self {
        Self {
            cfg,
            dark,
            uid: String::new(),
            net: None,
            started: false,
            plus_warned: false,
            likes_private: false,
            playing_card: None,
            toast_timer: None,
            experiments: HashSet::new(),
            nav: NavState::default(),
            wave: WaveUiState::default(),
            collection: CollectionState::default(),
            list: ListState::default(),
            artist: ArtistState::default(),
            search: SearchState::default(),
            browse: BrowseState::default(),
            menu: MenuState::default(),
            lyrics: LyricsState::default(),
            playback: PlaybackUiState::default(),
            classic: ClassicState::default(),
        }
    }

}

#[test]
fn same_album_and_local_copies_have_distinct_playback_cards() {
    let mut t = yamusic_core::api::parse_track(&serde_json::json!({"id": 41,"title":"Первый"})).unwrap();
    t.cover = Some("album-cover".into());
    let card = PlayingCard::new(&t);
    assert!(card.matches(&t));
    t.id = "42".into();
    assert!(!card.matches(&t));
    t.id = "41".into();
    t.kind = "rs-local".into();
    assert!(!card.matches(&t));
    let local = PlayingCard::new(&t);
    t.cover = None;
    assert!(!local.matches(&t));
    assert!(!Rc::ptr_eq(&local, &PlayingCard::new(&t)));
}
