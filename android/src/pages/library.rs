//! Одна сверка каждого раздела на аккаунт. Уход со страницы не прерывает
//! заполнение кэша и повторное открытие не создаёт ещё одну сетевую очередь.
use super::{
    collection, likes_page, now, snapshot, tracks_word, with, Block, Key, PageData, Shared, St, Track, ARTISTS,
    LIKES_HEAD, PLAY, TILES, TRACKS,
};
use crate::Session;
use std::sync::Arc;
use std::time::{Duration, Instant};
use yamusic_core::api::collection::CollectionPreview;
use yamusic_core::api::Collection;
use yamusic_core::player::Status;

const FRESH: Duration = Duration::from_secs(60);
const FULL_REFRESH: Duration = Duration::from_secs(30 * 60);

#[derive(Default)]
pub(super) struct Slot {
    pub(super) data: Option<PageData>,
    checked: Option<Instant>,
    metadata: Option<Instant>,
    pending: bool,
    waiting_for_uid: bool,
    dirty: bool,
}

impl Slot {
    fn fresh(&self) -> bool {
        self.data.is_some() && self.checked.is_some_and(|t| t.elapsed() < FRESH)
    }

    pub(super) fn visible(&self, key: &Key) -> Option<PageData> {
        let mut data = self.data.clone()?;
        if *key == Key::Likes && !self.fresh() {
            set_action(&mut data, "likes-refresh");
        }
        Some(data)
    }

    fn invalidate(&mut self) {
        self.checked = None;
        self.dirty = self.pending;
    }
}

#[derive(Default)]
pub(super) struct Library {
    collection: Slot,
    likes: Slot,
    revision: Option<i32>,
    count: Option<usize>,
    warmed: bool,
}

impl Library {
    pub(super) fn get(&self, key: &Key) -> Option<&Slot> {
        match key {
            Key::Collection => Some(&self.collection),
            Key::Likes => Some(&self.likes),
            _ => None,
        }
    }

    pub(super) fn get_mut(&mut self, key: &Key) -> Option<&mut Slot> {
        match key {
            Key::Collection => Some(&mut self.collection),
            Key::Likes => Some(&mut self.likes),
            _ => None,
        }
    }

    pub(super) fn trim(&mut self) {
        self.collection.data = None;
        self.likes.data = None;
        self.warmed = false;
    }

    fn invalidate(&mut self) {
        self.likes.invalidate();
        self.collection.invalidate();
    }
}

fn set_action(page: &mut PageData, action: &str) {
    if let Some(header) = page.head.first_mut().filter(|h| h.kind == PLAY) {
        header.text = action.to_owned();
    }
}

fn tracks(data: &PageData) -> Arc<Vec<Track>> {
    data.head.iter().find(|b| b.kind == TRACKS).map(|b| b.tracks.clone()).unwrap_or_default()
}

// Пустой ответ сервиса убирает старые карточки. Только ошибки сети допускают
// сохранение прежних исполнителей, плейлистов или альбомов.
fn merge_preview(preview: CollectionPreview, cached: Option<&PageData>) -> PageData {
    let mut page = collection(preview.data);
    let Some(cached) = cached else { return page };
    if !preview.artists_loaded {
        if let Some(artists) = cached.head.iter().find(|b| b.kind == ARTISTS) {
            let at = page.head.iter().position(|b| b.kind == TILES).unwrap_or(page.head.len());
            page.head.insert(at, artists.clone());
        }
    }
    let old_tiles = cached.head.iter().find(|b| b.kind == TILES);
    let new_tiles = page.head.iter_mut().find(|b| b.kind == TILES);
    if let (Some(old), Some(new)) = (old_tiles, new_tiles) {
        for (i, loaded) in [preview.playlists_loaded, preview.albums_loaded].into_iter().enumerate() {
            if !loaded {
                if let (Some(from), Some(to)) = (old.cards.get(i), new.cards.get_mut(i)) {
                    to.clone_from(from);
                }
            }
        }
    }
    page
}

fn set_count(page: &mut PageData, n: usize) -> bool {
    let Some(header) = page.head.first_mut().filter(|h| h.kind == LIKES_HEAD) else { return false };
    let text = tracks_word(n as u64);
    if header.subtitle == text {
        return false;
    }
    header.subtitle = text;
    true
}

// У сводки сервиса и библиотеки разные сроки обновления. Если есть подтверждённый
// список, считаем только доступные треки, в том же порядке, что и на странице.
fn align_collection(page: &mut PageData, liked: &[Track]) -> bool {
    let changed = set_count(page, liked.len());
    let preview = &liked[..liked.len().min(3)];
    if page.tracks() == preview {
        return changed;
    }
    if page.head.get(1).is_some_and(|b| b.kind == TRACKS) {
        page.head.remove(1);
    }
    if !preview.is_empty() {
        page.head.insert(1, Block::tracks("", preview.to_vec()));
    }
    true
}

fn same_layout(a: &PageData, b: &PageData) -> bool {
    a.head.len() == b.head.len()
        && a.head.iter().zip(&b.head).all(|(l, r)| {
            l.kind == r.kind
                && l.title == r.title
                && l.subtitle == r.subtitle
                && l.cards == r.cards
                && (Arc::ptr_eq(&l.tracks, &r.tracks) || (l.tracks.len() <= 3 && l.tracks == r.tracks))
        })
}

impl St {
    /// Маленькую сводку читаем при получении uid, лайки — только при входе
    /// в коллекцию. Никаких запросов к сервису или разбора большого JSON в UI.
    fn warm(&self, key: Key, uid: String) {
        if uid.is_empty() || self.library.get(&key).is_none_or(|s| s.pending || s.data.is_some()) {
            return;
        }
        Session::spawn(move |session| {
            let Some((mut page, age)) = snapshot::load(&key, &uid) else { return };
            session.post(move || {
                if now::uid() != uid {
                    return;
                }
                with(|s| {
                    let count = s.library.count;
                    let slot = s.library.get_mut(&key).unwrap();
                    if slot.pending || slot.data.is_some() {
                        return;
                    }
                    if key == Key::Collection {
                        if let Some(n) = count {
                            set_count(&mut page, n);
                        }
                    }
                    slot.metadata = Instant::now().checked_sub(age);
                    slot.data = Some(page);
                });
            });
        });
    }

    pub(super) fn library_changed(&mut self, now: &Shared) {
        if !self.library.warmed && !now.uid.is_empty() && now.status == Status::Ready {
            self.library.warmed = true;
            self.warm(Key::Collection, now.uid.clone());
        }
        let old_count = self.library.count;
        self.library.count = now.likes_count;
        if old_count != now.likes_count && self.library.likes.data.is_none() {
            if let Some(n) = now.likes_count {
                if let Some(page) = &mut self.library.collection.data {
                    set_count(page, n);
                }
                let mut changed = false;
                for e in self.stack.iter_mut().filter(|e| e.key == Key::Collection) {
                    if let Some(page) = &mut e.data {
                        changed |= set_count(page, n);
                    }
                }
                if changed && self.top().is_some_and(|e| e.key == Key::Collection) {
                    self.rebuild_block(0);
                }
            }
        }
        // Первичное заполнение плеера уже идёт параллельно с первым запросом окна.
        if self.library.revision.replace(now.likes_revision).is_some_and(|r| r != now.likes_revision)
            && old_count.is_some()
        {
            self.library.invalidate();
        }
        for key in [Key::Likes, Key::Collection] {
            if !self.library.get(&key).is_some_and(|slot| slot.waiting_for_uid) {
                continue;
            }
            if !now.uid.is_empty() {
                self.fetch_library(key);
            } else if matches!(now.status, Status::Failed(_)) {
                self.library_result(key, Err("Не удалось получить данные аккаунта".into()), true, None);
            }
        }
    }

    pub(super) fn refresh_library_top(&mut self) {
        if let Some(key @ (Key::Likes | Key::Collection)) = self.top().map(|e| e.key.clone()) {
            self.fetch_library(key);
        }
    }

    pub(super) fn retry_likes(&mut self) {
        if self.library.likes.pending {
            return;
        }
        self.library.likes.checked = None;
        if let Some(page) = self.stack.last_mut().and_then(|e| e.data.as_mut()) {
            set_action(page, "likes-refresh");
            self.rebuild_block(0);
        }
        self.fetch_library(Key::Likes);
    }

    pub(super) fn fetch_library(&mut self, key: Key) {
        let uid = now::uid();
        if key == Key::Collection {
            if self.library.likes.data.is_none() {
                self.warm(Key::Likes, uid.clone());
            } else if self.library.likes.checked.is_some() && !self.library.likes.fresh() {
                self.fetch_library(Key::Likes);
            }
        }
        let slot = self.library.get_mut(&key).unwrap();
        if slot.pending || slot.fresh() {
            return;
        }
        slot.waiting_for_uid = uid.is_empty();
        if slot.waiting_for_uid {
            if matches!(self.player.state().status, Status::Failed(_)) {
                self.library_result(key, Err("Не удалось получить данные аккаунта".into()), true, None);
            }
            return;
        }
        slot.pending = true;
        slot.dirty = false;
        let api = self.api.clone();
        let mut previous = slot.data.clone();
        let mut metadata = slot.metadata;
        let count = self.library.count;
        let ticket = snapshot::reserve(&key);
        Session::spawn(move |session| {
            let post = |result, complete, metadata| {
                let key = key.clone();
                session.post(move || {
                    with(|s| s.library_result(key, result, complete, metadata));
                });
            };
            if previous.is_none() {
                if let Some((saved, age)) = snapshot::load(&key, &uid) {
                    metadata = Instant::now().checked_sub(age);
                    post(Ok(saved.clone()), false, metadata);
                    previous = Some(saved);
                }
            }
            if !session.active() {
                return;
            }
            let refresh_all = metadata.is_none_or(|t| t.elapsed() >= FULL_REFRESH);
            let result = if key == Key::Likes {
                let old = previous.as_ref().map(tracks).unwrap_or_default();
                api.sync_liked_tracks(&uid, &old, refresh_all, || session.active()).map(likes_page)
            } else {
                api.mobile_collection(|total, preview| {
                    if previous.is_none() {
                        post(
                            Ok(collection(Collection {
                                likes_count: total,
                                likes_preview: preview.to_vec(),
                                ..Default::default()
                            })),
                            false,
                            None,
                        );
                    }
                })
                .map(|preview| {
                    let mut data = merge_preview(preview, previous.as_ref());
                    if let Some(n) = count {
                        set_count(&mut data, n);
                    }
                    data
                })
            };
            if result.is_ok() && refresh_all {
                metadata = Some(Instant::now());
            }
            // Показываем результат до сериализации. В PageData длинный список разделяется через Arc.
            post(result.clone(), true, metadata);
            if let Ok(data) = result {
                let changed = previous.as_ref().is_none_or(|prev| !same_layout(prev, &data));
                if refresh_all || changed {
                    snapshot::save(ticket, session, &key, &uid, &data);
                }
            }
        });
    }

    fn library_result(
        &mut self,
        key: Key,
        result: Result<PageData, String>,
        complete: bool,
        metadata: Option<Instant>,
    ) {
        let is_likes = key == Key::Likes;
        let mut result = result;
        if let Ok(page) = &mut result {
            if !is_likes {
                if let Some(likes) = self.library.likes.data.as_ref().filter(|_| self.library.likes.checked.is_some()) {
                    align_collection(page, likes.tracks());
                } else if let Some(n) = self.library.count {
                    set_count(page, n);
                }
            } else if !complete {
                set_action(page, "likes-refresh");
            }
        }
        let slot = self.library.get_mut(&key).unwrap();
        if result.is_ok() {
            slot.metadata = metadata;
        }
        if complete {
            slot.pending = false;
            slot.waiting_for_uid = false;
            if result.is_ok() {
                slot.checked = (!slot.dirty).then(Instant::now);
            }
        }
        let retry = complete && slot.dirty;
        if let Ok(page) = &result {
            slot.data = Some(page.clone());
        }
        let mut redraw = false;
        let mut header = false;
        let mut first = false;
        let top = self.stack.last().map(|e| e.id);
        for entry in self.stack.iter_mut().filter(|entry| entry.key == key) {
            let visible = top == Some(entry.id);
            let old = entry.data.as_ref();
            match &result {
                Ok(data) => {
                    let same = old.is_some_and(|old| same_layout(old, data));
                    first |= visible && old.is_none();
                    redraw |= visible && !same;
                    header |= visible
                        && same
                        && is_likes
                        && old.and_then(|d| d.head.first()).map(|b| &b.text) != data.head.first().map(|b| &b.text);
                    entry.data = Some(data.clone());
                    entry.error.clear();
                }
                Err(_) if old.is_none() => {
                    entry.error = "Не удалось загрузить страницу".into();
                    redraw |= visible;
                }
                Err(_) if is_likes => {
                    set_action(entry.data.as_mut().unwrap(), "likes-retry");
                    header |= visible;
                }
                Err(_) => {}
            }
        }
        if is_likes && complete {
            if let Ok(data) = &result {
                if let Some(page) = &mut self.library.collection.data {
                    align_collection(page, data.tracks());
                }
                for entry in self.stack.iter_mut().filter(|entry| entry.key == Key::Collection) {
                    if let Some(page) = &mut entry.data {
                        redraw |= align_collection(page, data.tracks()) && top == Some(entry.id);
                    }
                }
            }
        }
        if redraw {
            self.render_page(first);
        } else if header {
            self.rebuild_block(0);
        }
        if retry && self.top().is_some_and(|entry| entry.key == key || (is_likes && entry.key == Key::Collection)) {
            self.fetch_library(key);
        }
    }
}

pub(super) fn confirmed() {
    with(|s| {
        s.library.invalidate();
        if let Some(key @ (Key::Likes | Key::Collection)) = s.top().map(|e| e.key.clone()) {
            if key == Key::Collection && s.library.likes.data.is_some() {
                s.fetch_library(Key::Likes);
            }
            s.fetch_library(key);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn synced_count_matches_all_playable_likes() {
        let list: Vec<_> = (1..=409)
            .map(|id| yamusic_core::api::parse_track(&serde_json::json!({"id":id,"title":"Музыка"})).unwrap())
            .collect();
        let mut page = collection(Collection { likes_count: 408, ..Default::default() });
        align_collection(&mut page, &list);
        assert_eq!(page.head[0].subtitle, "409 треков");
        assert_eq!(page.tracks(), &list[..3]);
        align_collection(&mut page, &[]);
        assert!(page.tracks().is_empty());
        assert_eq!(page.head[0].subtitle, "0 треков");
    }
}
