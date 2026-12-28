//! Потребности раскрытого плеера. Экземпляр живёт ровно одну смену трека.
//! Слабая ссылка отличает старый ответ даже после перехода A → B → A.

use std::sync::{Arc, Weak};

#[derive(Default)]
pub(super) struct Details {
    owner: Arc<()>,
    related: bool,
    lyrics: bool,
    artwork: bool,
    portrait: bool,
    pub cards: Cards,
}

#[derive(Default, Debug, PartialEq)]
pub(super) struct Cards {
    pub artists: bool,
    pub similar: bool,
}

#[derive(Default, Debug, PartialEq)]
pub(super) struct Requests {
    pub related: bool,
    pub lyrics: bool,
    pub artwork: bool,
}

impl Details {
    pub fn ticket(&self) -> Weak<()> {
        Arc::downgrade(&self.owner)
    }

    /// Отмечаем и уже готовые данные, и запросы в пути. Вызывается только
    /// из потока окна. Повторный показ не должен запускать второй запрос.
    pub fn take(&mut self, open: bool, lyrics: bool, artwork: bool) -> Requests {
        if !open {
            return Requests::default();
        }
        let requests = Requests {
            related: !self.related,
            lyrics: lyrics && !self.lyrics,
            artwork: artwork && !self.artwork,
        };
        self.related = true;
        self.lyrics |= lyrics;
        self.artwork |= artwork;
        requests
    }

    pub fn retry_lyrics(&mut self) {
        self.lyrics = false;
    }

    pub fn take_portrait(&mut self) -> bool {
        !std::mem::replace(&mut self.portrait, true)
    }

    /// Метаданные могли прийти уже после закрытия плеера. Тогда картинки
    /// запрашиваем при следующем показе, не повторяя запрос метаданных.
    pub fn take_cards(&mut self, visible: bool) -> Cards {
        if visible {
            std::mem::take(&mut self.cards)
        } else {
            Cards::default()
        }
    }

    pub fn reset_art(&mut self) {
        self.artwork = false;
        self.portrait = false;
        self.cards = Cards {
            artists: true,
            similar: true,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listening_outside_player_never_prefetches_details() {
        for _ in 0..500 {
            let mut state = Details::default();
            for text in [false, true] {
                assert_eq!(state.take(false, text, true), Requests::default());
            }
        }
    }

    #[test]
    fn reopening_and_retry_do_not_duplicate_requests() {
        let mut state = Details::default();
        let initial = state.take(true, false, true);
        assert!(initial.related && initial.artwork && !initial.lyrics);
        assert_eq!(state.take(true, false, true), Requests::default());
        let lyrics = Requests {
            lyrics: true,
            ..Default::default()
        };
        assert_eq!(state.take(true, true, true), lyrics);
        state.take(false, true, true);
        assert_eq!(state.take(true, true, true), Requests::default());
        state.retry_lyrics();
        assert_eq!(state.take(true, true, true), lyrics);
    }

    #[test]
    fn power_saving_can_toggle_art_without_refetching_metadata() {
        let mut state = Details::default();
        let ticket = state.ticket();
        assert!(state.take_portrait());
        assert!(!state.take_portrait());
        let request = state.take(true, true, false);
        assert!(request.related && request.lyrics && !request.artwork);
        let art = Requests {
            artwork: true,
            ..Default::default()
        };
        assert_eq!(state.take(true, true, true), art);
        state.reset_art();
        assert!(state.take_portrait());
        assert_eq!(state.take(true, false, false), Requests::default());
        assert_eq!(state.take(true, true, true), art);
        assert!(ticket.upgrade().is_some());
    }

    #[test]
    fn late_cards_wait_for_visible_player_and_survive_art_toggle() {
        let mut state = Details::default();
        state.cards.artists = true;
        assert_eq!(state.take_cards(false), Cards::default());
        assert_eq!(
            state.take_cards(true),
            Cards {
                artists: true,
                similar: false
            }
        );
        assert_eq!(state.take_cards(true), Cards::default());
        state.cards.similar = true;
        assert_eq!(
            state.take_cards(true),
            Cards {
                artists: false,
                similar: true
            }
        );
        state.reset_art();
        assert_eq!(state.take_cards(false), Cards::default());
        assert_eq!(
            state.take_cards(true),
            Cards {
                artists: true,
                similar: true
            }
        );
        assert_eq!(state.take_cards(true), Cards::default());
    }

    #[test]
    fn previous_request_cannot_write_into_reopened_track() {
        let mut current = Details::default();
        let first = current.ticket();
        current = Details::default();
        let second = current.ticket();
        current = Details::default();
        assert_eq!(first.strong_count(), 0);
        assert_eq!(second.strong_count(), 0);
        assert_eq!(current.ticket().strong_count(), 1);
    }
}
