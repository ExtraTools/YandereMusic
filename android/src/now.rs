//! Что играет: картинки трека, текст песни, исполнители, похожие треки и плейлисты для плеера.
//! Картинки и подробности запрашиваются в фоне по мере показа. Состояние живёт в UI-потоке.

mod details;

use crate::covers::{Images, RowArt};
use crate::{App, ArtistCard, DeviceRow, Now, Row};
use slint::{ComponentHandle, Image, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use yamusic_core::api::{self, Api, Playlist, Track};
use yamusic_core::audio::decode::SignalInfo;
use yamusic_core::config::log;
use yamusic_core::player::AudioOrigin;

/// Данные исходной дорожки. Настройка пользователя и формат аудиовыхода
/// могут отличаться от того, что открыл декодер.
pub(crate) fn track_signal((origin, info): (AudioOrigin, SignalInfo)) -> crate::TrackSignal {
    let source = match origin {
        AudioOrigin::Network => "Из сети",
        AudioOrigin::Cache => "Из кэша",
        AudioOrigin::Download => "Из загрузок",
    };
    let channels = match info.channels {
        0 => String::new(),
        1 => "Моно".into(),
        2 => "Стерео".into(),
        n => format!("{n} кан."),
    };
    let rate = if info.sample_rate == 0 {
        String::new()
    } else {
        format!("{} кГц", info.sample_rate as f64 / 1000.).replace('.', ",")
    };
    crate::TrackSignal {
        codec: info.codec.into(),
        rate: rate.into(),
        depth: info.bits.map(|b| format!("{b} бит")).unwrap_or_default().into(),
        bitrate: info.estimated_kbps.map(|k| format!("≈{k} кбит/с")).unwrap_or_default().into(),
        channels: channels.into(),
        origin: source.into(),
    }
}

struct ArtistLink {
    id: String,
    cover: Option<String>,
}

struct State {
    ui: slint::Weak<App>,
    api: Arc<Api>,
    images: Images,
    uid: String,
    track: Option<Track>,
    synced: crate::progress::Lyrics,
    details: details::Details,
    artists: Vec<ArtistLink>,
    liked_artists: HashSet<String>,
    disliked_artists: HashSet<String>,
    similar: Vec<Track>,
    playlists: Arc<[Playlist]>,
    playlist_art: RowArt,
    devices: Vec<api::ynison::Device>,
    devices_seq: u64,
}

thread_local! {
    static NOW: RefCell<Option<State>> = const { RefCell::new(None) };
    // Обложка может измениться при том же ID. Колбэк из кэша вызывается
    // прямо внутри with(), поэтому номер запроса хранится отдельно от NOW.
    static ART_GENERATION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Copy)]
enum Pic {
    Cover,
    CoverBig,
    Avatar,
    Cutout,
}

fn set_pic(now: &Now, pic: Pic, img: Image) {
    match pic {
        Pic::Cover => now.set_cover(img),
        Pic::CoverBig => now.set_cover_big(img),
        Pic::Avatar => now.set_avatar(img),
        Pic::Cutout => now.set_cutout(img),
    }
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    NOW.with(|n| n.borrow_mut().as_mut().map(f))
}

/// Для ответа нужны и та же сессия окна, и тот же экземпляр трека.
fn deliver<T: Send + 'static>(
    session: crate::Session,
    ticket: std::sync::Weak<()>,
    res: api::Res<T>,
    what: &'static str,
    f: impl FnOnce(&mut State, &App, Option<T>) + Send + 'static,
) {
    session.post(move || {
        if ticket.strong_count() == 0 { return; }
        with(|s| {
            let Some(ui) = s.ui.upgrade() else { return };
            let value = res.map_err(|e| log(format!("{what}: {e}"))).ok();
            f(s, &ui, value);
        });
    });
}

pub fn clear(ui: &App) {
    NOW.with(|n| n.take());
    ART_GENERATION.set(ART_GENERATION.get().wrapping_add(1));
    let now = ui.global::<Now>();
    now.set_has_track(false);
    now.set_track_id("".into());
    now.set_sleeve(0);
    now.set_lyrics_failed(false);
    now.set_lyrics_mode(false);
    now.set_toast("".into());
    now.set_lyrics(ModelRc::default());
    now.set_artist_cards(ModelRc::default());
    now.set_similar(ModelRc::default());
    now.set_queue(ModelRc::default());
    now.set_devices(ModelRc::default());
    now.set_playlists(ModelRc::default());
    for pic in [Pic::Cover, Pic::CoverBig, Pic::Avatar, Pic::Cutout] {
        set_pic(&now, pic, Image::default());
    }
}

pub fn start(ui: &App, api: Arc<Api>, images: Images) {
    NOW.with(|n| {
        *n.borrow_mut() = Some(State {
            ui: ui.as_weak(),
            api,
            images,
            uid: String::new(),
            track: None,
            synced: Default::default(),
            details: Default::default(),
            artists: Vec::new(),
            liked_artists: HashSet::new(),
            disliked_artists: HashSet::new(),
            similar: Vec::new(),
            playlists: Arc::default(),
            playlist_art: RowArt::default(),
            devices: Vec::new(),
            devices_seq: 0,
        })
    });
}

/// Плеер узнал аккаунт: подтянуть плейлисты и понравившихся исполнителей.
pub fn set_uid(uid: &str) {
    with(|s| {
        if s.uid == uid || uid.is_empty() {
            return;
        }
        s.uid = uid.to_string();
        load_playlists(s);
        let (api, uid) = (s.api.clone(), uid.to_string());
        crate::Session::spawn(move |session| {
            let liked = api.liked_artists(&uid);
            let disliked = api.disliked_artists(&uid);
            session.post(move || {
                with(|s| {
                    match liked {
                        Ok(a) => {
                            s.liked_artists = a.into_iter().map(|a| a.id).collect();
                            refresh_liked(s);
                        }
                        Err(e) => log(format!("исполнители в коллекции: {e}")),
                    }
                    match disliked {
                        Ok(a) => s.disliked_artists = a.into_iter().map(|a| a.id).collect(),
                        Err(e) => log(format!("дизлайки исполнителей: {e}")),
                    }
                });
            });
        });
    });
}

fn load_playlists(s: &State) {
    let (api, uid) = (s.api.clone(), s.uid.clone());
    crate::Session::spawn(move |session| {
        let res = api.playlists(&uid);
        session.post(move || {
            with(|s| match res {
                Ok(list) => s.set_playlists(list),
                Err(e) => log(format!("плейлисты: {e}")),
            });
        });
    });
}

pub fn refresh_art() {
    with(|s| {
        s.details.reset_art();
        let Some(ui) = s.ui.upgrade() else { return };
        let now = ui.global::<Now>();
        if !now.get_artwork() {
            // Отдельные ссылки у Slint могут пережить сброс общего кэша.
            ART_GENERATION.set(ART_GENERATION.get().wrapping_add(1));
            for pic in [Pic::Cover, Pic::CoverBig, Pic::Avatar, Pic::Cutout] {
                set_pic(&now, pic, Image::default());
            }
            let cards = now.get_artist_cards();
            for (i, mut card) in cards.iter().enumerate() {
                card.photo = Image::default();
                cards.set_row_data(i, card);
            }
            let similar = now.get_similar();
            for (i, mut row) in similar.iter().enumerate() {
                row.cover = Image::default();
                similar.set_row_data(i, row);
            }
        } else if let Some(t) = s.track.as_ref() {
            load_art(s, &ui, t, Art::Preview);
        }
    });
    sync_details();
}

enum Art {
    Preview,
    Portrait,
    Player,
}

fn load_art(s: &State, ui: &App, t: &Track, part: Art) {
    if matches!(part, Art::Preview) {
        ART_GENERATION.set(ART_GENERATION.get().wrapping_add(1));
    }
    if !ui.global::<Now>().get_artwork() { return; }
    let generation = ART_GENERATION.get();
    let px = |dp: f32| (dp * ui.window().scale_factor()).round() as u32;
    let image = |s: &State, uri: Option<&String>, size: u32, pic: Pic| {
        let Some(uri) = uri else { return };
        let weak = s.ui.clone();
        let deliver = move |img: &Image| {
            if ART_GENERATION.get() != generation { return; }
            let Some(ui) = weak.upgrade() else { return };
            set_pic(&ui.global::<Now>(), pic, img.clone());
        };
        let url = api::pic(uri, size);
        if matches!(pic, Pic::Cutout) {
            s.images.get_portrait(&url, size, deliver);
        } else {
            s.images.get(&url, size, deliver);
        }
    };
    let first = t.artist_list.first();
    match part {
        Art::Player => {
            image(s, t.cover.as_ref(), px(355.0), Pic::CoverBig);
            image(s, first.and_then(|a| a.cover.as_ref()), px(52.0), Pic::Avatar);
            return;
        }
        Art::Portrait => {
            image(s, first.and_then(|a| a.cutout.as_ref()), px(355.0), Pic::Cutout);
            return;
        }
        Art::Preview => {}
    }
    if let Some(uri) = &t.cover {
        let size = px(52.0).clamp(1, 192);
        let now = ui.global::<Now>();
        if now.get_cover().size().width == 0 {
            if let Some(row) = s.images.cached(&api::pic(uri, size), size) {
                set_pic(&now, Pic::Cover, row);
            }
        }
    }
    image(s, t.cover.as_ref(), px(96.0), Pic::Cover);
}

/// При смене трека нужны только данные плашки и волны. Остальное зависит
/// от открытого экрана, в том числе когда трек сменился в самом плеере.
pub fn track_changed(track: Option<&Track>) {
    with(|s| {
        let same = s.track.as_ref().zip(track).filter(|(old, t)| old.id == t.id && old.from_device() == t.from_device());
        let keep_art = same.is_some_and(|(old, t)| old.cover == t.cover);
        let keep_artist = same.is_some_and(|(old, t)| old.artist_list.first() == t.artist_list.first());
        if (s.track.is_none() && track.is_none()) || same.is_some_and(|(old, t)| {
            keep_art && keep_artist && old.artist_list == t.artist_list && old.album_id == t.album_id && old.color == t.color && old.artists == t.artists && old.title == t.title
                && old.version == t.version && old.lyrics == t.lyrics && old.explicit == t.explicit
        }) { return; }
        s.details = details::Details::default();
        s.track = track.cloned();
        if track.is_none() { ART_GENERATION.set(ART_GENERATION.get().wrapping_add(1)); }
        s.synced = Default::default();
        s.artists.clear();
        s.similar.clear();
        let Some(ui) = s.ui.upgrade() else { return };
        let now = ui.global::<Now>();
        now.set_device_file(track.is_some_and(Track::from_device));
        now.set_album_link(track.is_some_and(|t| t.album_id.is_some()));
        now.set_artist_link(track.is_some_and(|t| !t.artist_list.is_empty()));
        let Some(t) = track else {
            now.set_has_track(false);
            return;
        };
        now.set_local_key(crate::download::local_key(t).into());
        now.set_title(t.title.clone().into());
        now.set_sleeve(t.sleeve());
        now.set_version(t.version.clone().into());
        now.set_artists(t.artists.clone().into());
        now.set_artist(t.artist_list.first().map_or_else(|| t.artists.clone(), |a| a.name.clone()).into());
        now.set_explicit(t.explicit);
        now.set_bg(t.color.map_or(slint::Color::from_rgb_u8(0x1f, 0x1f, 0x1f), |[r, g, b]| slint::Color::from_rgb_u8(r, g, b)));
        now.set_duration_text(time(t.duration_ms as f32 / 1000.0).into());
        now.set_has_lyrics(t.lyrics);
        now.set_lyrics_failed(false);
        now.set_lyrics(ModelRc::default());
        now.set_lyric(-1);
        now.set_artist_cards(ModelRc::default());
        now.set_similar(ModelRc::default());
        if !keep_art {
            set_pic(&now, Pic::Cover, Image::default());
            set_pic(&now, Pic::CoverBig, Image::default());
        }
        if !keep_artist {
            set_pic(&now, Pic::Avatar, Image::default());
            set_pic(&now, Pic::Cutout, Image::default());
        }
        load_art(s, &ui, t, Art::Preview);
        now.set_has_track(true);
    });
}

/// Не тратим трафик на текст и нижнюю часть плеера, пока слушатель
/// листает коллекцию, остаётся на волне или погасил экран.
pub fn sync_details() {
    with(|s| {
        let Some(ui) = s.ui.upgrade() else { return };
        s.load_card_art(&ui);
        let Some(t) = s.track.as_ref() else { return };
        let now = ui.global::<Now>();
        if ui.get_portrait_visible() && s.details.take_portrait() {
            load_art(s, &ui, t, Art::Portrait);
        }
        let requests = s.details.take(ui.get_details_visible(), ui.get_lyrics_visible() && t.lyrics, now.get_artwork());
        if requests.artwork {
            load_art(s, &ui, t, Art::Player);
        }
        if t.from_device() { return; }
        if requests.lyrics {
            let (api, id, ticket) = (s.api.clone(), t.id.clone(), s.details.ticket());
            crate::Session::spawn(move |session| {
                if ticket.strong_count() == 0 { return; }
                let res = api.lyrics(&id);
                deliver(session, ticket, res, "текст песни", |s, ui, lyrics| {
                    let now = ui.global::<Now>();
                    let Some(l) = lyrics else {
                        now.set_lyrics_failed(true);
                        return;
                    };
                    let lines: Vec<slint::SharedString> = if l.synced.is_empty() {
                        l.text.iter().map(|x| x.as_str().into()).collect()
                    } else {
                        l.synced.iter().map(|x| x.text.as_str().into()).collect()
                    };
                    s.synced = crate::progress::Lyrics::new(l.synced.into_iter().map(|line| line.from));
                    now.set_has_lyrics(!lines.is_empty());
                    now.set_lyrics(ModelRc::new(VecModel::from(lines)));
                    // На паузе таймер не работает. Подсветить текущую строку сразу.
                    crate::request_refresh();
                });
            });
        }
        if !requests.related { return; }
        let artists: Vec<_> = t.artist_list.iter().filter(|a| !a.id.is_empty()).take(4).map(|a| a.id.clone()).collect();
        if !artists.is_empty() {
            let (api, ticket) = (s.api.clone(), s.details.ticket());
            crate::Session::spawn(move |session| {
                let mut list = Vec::new();
                for id in artists {
                    if !session.active() || ticket.strong_count() == 0 { return; }
                    if let Ok(artist) = api.artist_brief(&id) { list.push(artist); }
                }
                deliver(session, ticket, Ok(list), "исполнители трека", |s, ui, list| {
                    if let Some(list) = list { s.set_artists(ui, list); }
                });
            });
        }
        let (api, id, ticket) = (s.api.clone(), t.id.clone(), s.details.ticket());
        crate::Session::spawn(move |session| {
            if ticket.strong_count() == 0 { return; }
            let res = api.similar_tracks(&id);
            deliver(session, ticket, res, "похожие треки", |s, ui, list| {
                if let Some(list) = list { s.set_similar(ui, list); }
            });
        });
    });
}

pub fn retry_lyrics() {
    with(|s| {
        let Some(ui) = s.ui.upgrade() else { return };
        let now = ui.global::<Now>();
        if now.get_lyrics_failed() {
            now.set_lyrics_failed(false);
            s.details.retry_lyrics();
        }
    });
    sync_details();
}

/// Номер строки, которая поётся на секунде `pos`; -1 — текст без времени.
pub fn lyric_at(pos: f32) -> i32 {
    with(|s| s.synced.line(pos)).unwrap_or(-1)
}

pub fn api() -> Option<Arc<Api>> {
    with(|s| s.api.clone())
}

pub fn similar() -> Vec<Track> {
    with(|s| s.similar.clone()).unwrap_or_default()
}

pub fn playlist_window(first: i32, end: i32) {
    with(|s| {
        if s.playlist_art.set_window(first, end) {
            if let Some(ui) = s.ui.upgrade() { s.load_playlist_art(&ui); }
        }
    });
}

pub fn playlist(i: usize) -> Option<(String, Playlist)> {
    with(|s| s.playlists.get(i).cloned().map(|p| (s.uid.clone(), p))).flatten()
}

/// Добавили трек в плейлист: число треков в строке поменялось.
pub fn reload_playlists() {
    with(|s| load_playlists(s));
}

/// Запросить актуальный список устройств Ynison для шторки плеера.
pub fn load_devices() {
    with(|s| {
        s.devices_seq += 1;
        let seq = s.devices_seq;
        if let Some(ui) = s.ui.upgrade() {
            let now = ui.global::<Now>();
            now.set_devices_loading(true);
            now.set_devices_hint("".into());
        }
        let token = s.api.token().to_string();
        crate::Session::spawn(move |session| {
            let res = api::ynison::devices(&token, &api::ynison::device_id());
            session.post(move || {
                with(|s| {
                    if s.devices_seq != seq {
                        return;
                    }
                    let Some(ui) = s.ui.upgrade() else { return };
                    let now = ui.global::<Now>();
                    now.set_devices_loading(false);
                    match res {
                        Ok(list) => {
                            let empty = list.is_empty();
                            s.set_devices(&ui, list);
                            now.set_devices_hint(
                                if empty { "Другие устройства не найдены. Откройте Яндекс Музыку на другом устройстве с тем же аккаунтом" } else { "" }.into(),
                            );
                        }
                        Err(e) => {
                            log(format!("устройства ynison: {e}"));
                            s.set_devices(&ui, Vec::new());
                            now.set_devices_hint(format!("Не удалось загрузить устройства: {e}").into());
                        }
                    }
                });
            });
        });
    });
}

pub fn device(i: usize) -> Option<api::ynison::Device> {
    with(|s| s.devices.get(i).cloned()).flatten()
}

pub fn mark_active_device(active_id: Option<&str>) {
    with(|s| {
        for d in &mut s.devices {
            d.active = active_id == Some(d.id.as_str());
        }
        if let Some(ui) = s.ui.upgrade() {
            let list = s.devices.clone();
            s.set_devices(&ui, list);
        }
    });
}

/// Лайк исполнителя с карточки: сразу перекрасить сердце, запрос — в фоне.
/// Исполнитель карточки под плеером; -1 — первый исполнитель трека.
pub fn artist_id(i: i32) -> Option<String> {
    with(|s| s.artists.get(i.max(0) as usize).map(|a| a.id.clone())).flatten()
}

pub fn uid() -> String {
    with(|s| s.uid.clone()).unwrap_or_default()
}

pub fn artist_liked(id: &str) -> bool {
    with(|s| s.liked_artists.contains(id)).unwrap_or(false)
}

pub fn toggle_artist_like(i: usize) {
    if let Some(id) = with(|s| s.artists.get(i).map(|a| a.id.clone())).flatten() {
        toggle_artist(&id);
    }
}

/// Лайк исполнителя по id; возвращает, лайкнут ли он теперь.
pub fn toggle_artist(id: &str) -> bool {
    with(|s| {
        let id = id.to_string();
        let remove = !s.liked_artists.insert(id.clone());
        if remove {
            s.liked_artists.remove(&id);
        } else {
            s.disliked_artists.remove(&id);
        }
        refresh_liked(s);
        let (api, uid) = (s.api.clone(), s.uid.clone());
        std::thread::spawn(move || {
            if let Err(e) = api.like_entity(&uid, "artists", &id, remove) {
                log(format!("лайк исполнителя: {e}"));
            }
        });
        !remove
    })
    .unwrap_or(false)
}

pub fn artist_disliked(id: &str) -> bool {
    with(|s| s.disliked_artists.contains(id)).unwrap_or(false)
}

/// Дизлайк исполнителя по id; возвращает, стоит ли он теперь. Дизлайк снимает лайк.
pub fn toggle_artist_dislike(id: &str) -> bool {
    with(|s| {
        let id = id.to_string();
        let remove = !s.disliked_artists.insert(id.clone());
        if remove {
            s.disliked_artists.remove(&id);
        } else if s.liked_artists.remove(&id) {
            refresh_liked(s);
        }
        let (api, uid) = (s.api.clone(), s.uid.clone());
        std::thread::spawn(move || {
            if let Err(e) = api.dislike_artist(&uid, &id, remove) {
                log(format!("дизлайк исполнителя: {e}"));
            }
        });
        !remove
    })
    .unwrap_or(false)
}

fn refresh_liked(s: &State) {
    let Some(ui) = s.ui.upgrade() else { return };
    let model = ui.global::<Now>().get_artist_cards();
    for (i, artist) in s.artists.iter().enumerate() {
        if let Some(mut card) = model.row_data(i) {
            card.liked = s.liked_artists.contains(&artist.id);
            model.set_row_data(i, card);
        }
    }
}

impl State {
    fn set_artists(&mut self, ui: &App, list: Vec<(api::Artist, Option<u64>)>) {
        let cards: Vec<ArtistCard> = list
            .iter()
            .map(|(a, listeners)| ArtistCard {
                name: a.name.clone().into(),
                listeners: listeners.map(|n| format!("{} за месяц", group_digits(n))).unwrap_or_default().into(),
                photo: Image::default(),
                color: a.color.map_or(slint::Color::from_argb_u8(0x26, 0xff, 0xff, 0xff), |[r, g, b]| slint::Color::from_rgb_u8(r, g, b)),
                liked: self.liked_artists.contains(&a.id),
            })
            .collect();
        self.artists = list.into_iter().map(|(a, _)| ArtistLink { id: a.id, cover: a.cover }).collect();
        ui.global::<Now>().set_artist_cards(ModelRc::new(VecModel::from(cards)));
        self.details.cards.artists = true;
        self.load_card_art(ui);
    }

    fn set_similar(&mut self, ui: &App, mut list: Vec<Track>) {
        list.truncate(3);
        let model = VecModel::from(list.iter().map(track_row).collect::<Vec<_>>());
        ui.global::<Now>().set_similar(ModelRc::new(model));
        self.similar = list;
        self.details.cards.similar = true;
        self.load_card_art(ui);
    }

    fn load_card_art(&mut self, ui: &App) {
        let now = ui.global::<Now>();
        let cards = self.details.take_cards(ui.get_details_visible() && now.get_artwork());
        if cards.artists {
            let px = (355.0 * ui.window().scale_factor()).round() as u32;
            self.row_images(now.get_artist_cards(), px, self.artists.iter().map(|a| a.cover.as_ref()), |r, img| r.photo = img);
        }
        if cards.similar {
            let px = (52.0 * ui.window().scale_factor()).round() as u32;
            self.row_images(now.get_similar(), px, self.similar.iter().map(|t| t.cover.as_ref()), |r, img| r.cover = img);
        }
    }

    fn set_playlists(&mut self, list: Vec<Playlist>) {
        let Some(ui) = self.ui.upgrade() else { return };
        self.playlists = list.into();
        let source = self.playlists.clone();
        let rows = self.playlist_art.new_model(&self.images, source.len(), move |i| {
            let p = &source[i];
            Row { title: p.title.as_str().into(), subtitle: tracks_word(p.track_count).into(), ..Default::default() }
        });
        ui.global::<Now>().set_playlists(rows);
        self.load_playlist_art(&ui);
    }

    fn load_playlist_art(&mut self, ui: &App) {
        let px = (80.0 * ui.window().scale_factor()).round() as u32;
        let playlists = &self.playlists;
        self.playlist_art.load(&self.images, px, |i| playlists.get(i)?.covers.first().map(String::as_str));
    }

    fn set_devices(&mut self, ui: &App, list: Vec<api::ynison::Device>) {
        let rows: Vec<DeviceRow> = list
            .iter()
            .map(|d| DeviceRow { title: d.title.clone().into(), subtitle: d.kind.clone().into(), active: d.active })
            .collect();
        let now = ui.global::<Now>();
        now.set_remote_device_active(list.iter().any(|d| d.active));
        now.set_devices(ModelRc::new(VecModel::from(rows)));
        self.devices = list;
    }

    fn row_images<'a, T: Clone + 'static>(
        &self, rows: ModelRc<T>, px: u32,
        covers: impl Iterator<Item = Option<&'a String>>,
        set: fn(&mut T, Image),
    ) {
        let Ok(model): Result<Rc<dyn Model<Data = T>>, _> = rows.try_into() else { return };
        for (i, uri) in covers.enumerate() {
            let Some(uri) = uri else { continue };
            let weak = Rc::downgrade(&model);
            self.images.get(&api::pic(uri, px), px, move |img| {
                let Some(model) = weak.upgrade() else { return };
                if let Some(mut row) = model.row_data(i) {
                    set(&mut row, img.clone());
                    model.set_row_data(i, row);
                }
            });
        }
    }
}

/// Строка трека для списков; обложку дозагружает тот, кто строит модель.
pub fn track_row(t: &Track) -> Row {
    Row {
        title: t.title.as_str().into(),
        subtitle: t.artists.as_str().into(),
        local_key: crate::download::local_key(t).into(),
        cover: Image::default(),
        explicit: t.explicit,
        duration: if t.duration_ms > 0 { time(t.duration_ms as f32 / 1000.0).into() } else { Default::default() },
    }
}

pub fn time(sec: f32) -> String {
    let s = sec.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// «280 650»: разряды через неразрывный пробел, как у оригинала.
fn group_digits(n: u64) -> String {
    let d = n.to_string();
    let mut out = String::new();
    for (i, ch) in d.chars().enumerate() {
        if i > 0 && (d.len() - i).is_multiple_of(3) {
            out.push('\u{a0}');
        }
        out.push(ch);
    }
    out
}

fn tracks_word(n: u64) -> String {
    if n == 0 {
        return "Нет треков".into();
    }
    let (m10, m100) = (n % 10, n % 100);
    let w = if m10 == 1 && m100 != 11 {
        "трек"
    } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
        "трека"
    } else {
        "треков"
    };
    format!("{} {w}", group_digits(n))
}

#[test]
fn signal_reports_the_decoded_file_without_inventing_missing_values() {
    let source = SignalInfo {
        codec: "FLAC",
        sample_rate: 44100,
        bits: Some(24),
        estimated_kbps: Some(998),
        channels: 2,
    };
    let flac = track_signal((AudioOrigin::Cache, source));
    assert_eq!(flac.codec, "FLAC");
    assert_eq!(flac.rate, "44,1 кГц");
    assert_eq!(flac.depth, "24 бит");
    assert_eq!(flac.origin, "Из кэша");
    assert_eq!(flac.bitrate, "≈998 кбит/с");
    assert_eq!(flac.channels, "Стерео");
    let mp3 = track_signal((AudioOrigin::Network, SignalInfo {
        codec: "MP3", sample_rate: 48000, bits: None, estimated_kbps: None, channels: 1,
    }));
    assert_eq!(mp3.rate, "48 кГц");
    assert!(mp3.depth.is_empty() && mp3.bitrate.is_empty());
    assert_eq!(mp3.channels, "Моно");
    assert_eq!(mp3.origin, "Из сети");
    assert_eq!(track_signal((AudioOrigin::Download, source)).origin, "Из загрузок");
}
