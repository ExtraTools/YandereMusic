//! Полноэкранный плеер и караоке-текст песни.

use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};
use yamusic_core::api::Track;
use yamusic_core::data::net_store::Data;
use yamusic_core::player::Cmd;

use super::{with_ctx, App, Ctx, LyricLine};

impl Ctx {
    // ---------- полноэкранный плеер ----------

    pub(super) fn open_fullscreen(self: &Rc<Self>, mode: i32) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let Some(track) = self.player.state().track else { return };
        let opening = !app.get_fullscreen();
        app.set_fs_mode(mode);
        app.set_fullscreen(true);
        app.set_menu_open(false);
        app.set_eq_open(false);
        if opening {
            self.load_cover_big(&track);
        }
        if mode != 2 || track.from_device() { return; }
        self.sync_lyrics(&track.id);
        if !app.get_lyrics_loading() {
            // За время, пока текст был закрыт, песня могла продолжить играть.
            self.update_lyric_current(self.player.progress().0);
        }
    }

    pub(super) fn card_active(&self, card: &Rc<super::state::PlayingCard>) -> bool {
        self.st.borrow().playing_card.as_ref().is_some_and(|active| Rc::ptr_eq(active, card))
    }

    pub(super) fn load_cover_big(&self, t: &Track) {
        let size = self.size_for(400.0);
        let Some(url) = t.cover_url(size) else { return };
        let w = self.ui.clone();
        let Some(id) = self.st.borrow().playing_card.clone().filter(|card| card.matches(t)) else { return };
        self.images.get(&url, size, move |img| {
            with_ctx(|c| {
                if c.card_active(&id) {
                    if let Some(ui) = w.upgrade() {
                        ui.global::<App>().set_cover_big(img.clone());
                    }
                }
            })
        });
    }

    /// Текст песни грузится, только когда его показывают.
    pub(super) fn sync_lyrics(&self, id: &str) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if !app.get_fullscreen() || app.get_fs_mode() != 2 {
            return;
        }
        // Если ответ уже показан, очистка сетевого кэша не должна
        // повторно запускать запрос и прятать текст под загрузчиком.
        let net = {
            let st = self.st.borrow();
            if st.lyrics.for_key.as_deref().and_then(|k| k.strip_prefix("lyrics:")) == Some(id) {
                return;
            }
            let Some(net) = st.net.clone() else { return };
            net
        };
        let key = format!("lyrics:{id}");
        match net.get(&key) {
            None => app.set_lyrics_loading(true),
            Some(res) => {
                app.set_lyrics_loading(false);
                app.set_lyrics_failed(res.is_err());
                self.st.borrow_mut().lyrics.for_key = Some(key);
                let lyrics = match res.as_deref() {
                    Ok(Data::Lyrics(l)) => Some(l),
                    _ => None,
                };
                let timed = lyrics.map_or(&[][..], |l| l.synced.as_slice());
                let synced = !timed.is_empty();
                let lines = if synced {
                    timed.iter().map(|l| LyricLine { text: l.text.as_str().into(), time: l.from }).collect::<Vec<_>>()
                } else {
                    lyrics.into_iter().flat_map(|l| &l.text)
                        .map(|s| LyricLine { text: s.as_str().into(), time: -1.0 }).collect()
                };
                app.set_lyrics_writers(lyrics.map_or("", |l| l.writers.as_str()).into());
                app.set_lyrics_source(lyrics.map_or("", |l| l.source.as_str()).into());
                app.set_lyrics(ModelRc::new(VecModel::from(lines)));
                {
                    let mut st = self.st.borrow_mut();
                    st.lyrics.timing = super::lyric_timing::Timing::new(timed.iter().map(|l| (l.from, l.to)));
                    st.lyrics.is_static = !synced;
                    st.lyrics.target = -1;
                }
                app.set_lyrics_scrolled(!synced);
                app.set_lyrics_epoch(app.get_lyrics_epoch() + 1);
            }
        }
    }

    fn retry_lyrics(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if !app.get_fullscreen() || app.get_fs_mode() != 2 || !app.get_lyrics_failed() {
            return;
        }
        let Some(track) = self.player.state().track else { return };
        {
            let mut st = self.st.borrow_mut();
            let Some(key) = st.lyrics.for_key.as_deref() else { return };
            if key.strip_prefix("lyrics:") != Some(track.id.as_str()) { return; }
            let Some(net) = &st.net else { return };
            net.forget(key);
            st.lyrics.for_key = None;
        }
        app.set_lyrics_failed(false);
        self.sync_lyrics(&track.id);
    }

    pub(super) fn reset_lyrics(&self) {
        {
            let mut st = self.st.borrow_mut();
            st.lyrics.for_key = None;
            st.lyrics.timing = Default::default();
            st.lyrics.is_static = false;
            st.lyrics.target = -1;
            st.lyrics.wheel_timer = None;
        }
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_lyrics_loading(false);
        app.set_lyrics_failed(false);
        app.set_lyrics(ModelRc::default());
        app.set_lyric_current(-1);
        app.set_lyric_target(-1);
        app.set_lyrics_scrolled(false);
        app.set_lyrics_epoch(app.get_lyrics_epoch() + 1);
    }

    /// Стадия и текущая строка, как у SyncLyricsScroller: до первой строки — точки,
    /// за 3 с до неё — отсчёт, после конца последней — финал.
    pub(super) fn update_lyric_current(&self, pos: f32) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let mut st = self.st.borrow_mut();
        if st.lyrics.is_static || st.lyrics.timing.is_empty() {
            app.set_lyric_state(2);
            app.set_lyric_current(-1);
            return;
        }
        let start = st.lyrics.timing.start(0).unwrap_or_default();
        let end = st.lyrics.timing.end();
        let state = if start >= 3.0 && start - pos > 0.0 && start - pos <= 3.0 {
            1
        } else if start > 0.0 && start > pos {
            0
        } else if end.is_some_and(|e| pos > e) {
            3
        } else {
            2
        };
        let active = if (start > 0.0 && pos < start) || end.is_some_and(|e| pos > e) {
            None
        } else {
            st.lyrics.timing.active(pos)
        };
        if let Some(i) = active {
            st.lyrics.target = i as i32;
        }
        if state != 2 {
            st.lyrics.target = -1;
        }
        app.set_lyric_state(state);
        app.set_lyric_counter(if state == 1 { (start - pos).ceil() as i32 } else { 0 });
        app.set_lyric_current(active.map(|i| i as i32).unwrap_or(-1));
        app.set_lyric_target(st.lyrics.target);
    }

    /// Колесо над текстом: все строки видны и кликабельны, через 3 с без прокрутки — обратно.
    pub(super) fn lyrics_wheel(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_lyrics_upper(false);
        app.set_lyrics_scrolled(true);
        if self.st.borrow().lyrics.is_static {
            return;
        }
        let w = self.ui.clone();
        let t = Timer::default();
        t.start(TimerMode::SingleShot, Duration::from_secs(3), move || {
            if let Some(ui) = w.upgrade() {
                ui.global::<App>().set_lyrics_scrolled(false);
            }
        });
        self.st.borrow_mut().lyrics.wheel_timer = Some(t);
    }

    /// Мышь двигалась: на 3 с видны строки выше текущей.
    pub(super) fn lyrics_mouse(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_lyrics_scrolled() {
            return;
        }
        app.set_lyrics_upper(true);
        if let Some(t) = &self.st.borrow().lyrics.mouse_timer {
            t.restart();
            return;
        }
        let w = self.ui.clone();
        let t = Timer::default();
        t.start(TimerMode::SingleShot, Duration::from_secs(3), move || {
            if let Some(ui) = w.upgrade() {
                ui.global::<App>().set_lyrics_upper(false);
            }
        });
        self.st.borrow_mut().lyrics.mouse_timer = Some(t);
    }
}

/// Привязать колбэки полноэкранного плеера и прокрутки текста.
pub(super) fn bind(app: &App) {
    app.on_open_fullscreen(|m| with_ctx(|c| c.open_fullscreen(m)));
    app.on_seek_lyric(|i| {
        with_ctx(|c| {
            let t = c.st.borrow().lyrics.timing.start(i.max(0) as usize);
            if let Some(t) = t.filter(|t| *t >= 0.0) {
                c.player.send(Cmd::Seek(t + 0.01));
                c.st.borrow_mut().lyrics.wheel_timer = None;
                c.ui().global::<App>().set_lyrics_scrolled(false);
                c.update_lyric_current(t + 0.01);
            }
        })
    });
    app.on_retry_lyrics(|| with_ctx(|c| c.retry_lyrics()));
    app.on_lyrics_wheel(|| with_ctx(|c| c.lyrics_wheel()));
    app.on_lyrics_mouse(|| with_ctx(|c| c.lyrics_mouse()));
}
