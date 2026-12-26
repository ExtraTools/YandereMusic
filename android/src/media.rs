//! Плеер в шторке уведомлений и на экране блокировки. Саму шторку ведёт MediaService.java.

use yamusic_core::config::log;
use yamusic_core::player::{Cmd, Player, Shared};
use jni::objects::JClass;
use jni::refs::Global;
use jni::sys::{jint, jlong};
use jni::{jni_sig, jni_str, EnvUnowned, JValue, NativeMethod};
use std::ffi::c_void;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const CLASS_NAME: &str = "app.local.yamusicrs.likes.MediaService";

use crate::PLAYER;
static WAKE: OnceLock<SyncSender<()>> = OnceLock::new();
static CLASS: OnceLock<Global<JClass<'static>>> = OnceLock::new();

/// Что сейчас показано в шторке.
struct Shown {
    /// Пока волна подбирает следующий трек, в шторке доступна только пауза.
    id: Option<String>,
    artwork: bool,
    track_generation: u64,
    playing: bool,
    buffering: bool,
    liked: bool,
    duration: f32,
    position: f32,
    at: Instant,
}

impl Shown {
    fn same_track(&self, s: &Shared) -> bool {
        self.track_generation == s.track_generation
            && self.id.as_deref() == s.track.as_ref().map(|t| t.id.as_str())
    }

    fn position_now(&self) -> f32 {
        if self.playing {
            self.position + self.at.elapsed().as_secs_f32()
        } else {
            self.position
        }
    }
}

/// Плеер что-то поменял.
pub fn changed() {
    if let Some(tx) = WAKE.get() {
        let _ = tx.try_send(());
    }
}

pub fn start(player: Player) {
    if !register() {
        log("шторка: MediaService не загрузился");
        return;
    }
    let (tx, rx) = sync_channel(1);
    let _ = WAKE.set(tx);
    let (ask, work) = sync_channel(1);
    let latest = Arc::new(Mutex::new(None::<(i64, String)>));
    let covers = latest.clone();
    std::thread::spawn(move || {
        let mut http = None;
        while work.recv().is_ok() {
            let job = covers.lock().unwrap().take();
            if let Some((generation, url)) = job {
                let art = yamusic_core::data::images::fetch_with(&url, || {
                    if http.is_none() {
                        http = yamusic_core::http_builder().connect_timeout(Duration::from_secs(4))
                            .timeout(Duration::from_secs(10)).build().ok();
                    }
                    http.clone()
                });
                if let Some(bytes) = art {
                    if yamusic_core::data::images::artwork() {
                        set_art(generation, &bytes);
                    }
                }
            }
        }
    });
    std::thread::spawn(move || {
        let mut shown: Option<Shown> = None;
        let mut generation = 0i64;
        while rx.recv().is_ok() {
            let s = player.state();
            let track = s.track.as_ref();
            // Не останавливаем foreground-сервис между списком и ответом волны.
            // При заблокированном экране Android может запретить повторный запуск.
            if track.is_none() && (!s.loading || s.paused) {
                if shown.take().is_some() {
                    latest.lock().unwrap().take();
                    yamusic_core::diagnostics::event("Медиасессия", "Закрыта");
                    hide();
                }
                continue;
            }
            let buffering = (s.loading || s.buffering) && !s.paused;
            let playing = s.playing && !buffering;
            if shown.is_none() && !s.playing && !buffering { continue; }
            let liked = track.is_some_and(|t| player.is_liked(&t.id));
            let artwork = track.is_some() && yamusic_core::data::images::artwork();
            let same_track = shown.as_ref().is_some_and(|w| w.artwork == artwork && w.same_track(&s));
            let (title, artists, duration, position) = match track {
                Some(t) => (t.title.as_str(), t.artists.as_str(), s.duration, s.position),
                None => ("Моя волна", "", 0.0, 0.0),
            };
            if same_track && shown.as_ref().is_some_and(|w| {
                w.playing == playing && w.buffering == buffering && w.liked == liked
                    && w.duration == duration && (w.position_now() - position).abs() < 2.0
            }) {
                continue;
            }
            if !same_track {
                yamusic_core::diagnostics::event("Медиасессия", if track.is_some() { "Новый трек" } else { "Ожидание волны" });
                generation = generation.wrapping_add(1);
            }
            if shown.as_ref().is_none_or(|old| !same_track || old.buffering != buffering || old.playing != playing) {
                yamusic_core::diagnostics::event("Звук", if buffering { "Буферизация" } else if playing { "Играет" } else { "Пауза" });
            }
            let state = Shown {
                id: track.map(|t| t.id.clone()), artwork, track_generation: s.track_generation, playing,
                buffering, liked, duration, position, at: Instant::now(),
            };
            // Уведомление и запуск foreground-сервиса не ждут HTTP и декодирования обложки.
            if !update(title, artists, generation, &state) {
                if (playing || buffering) && state.same_track(&player.state()) {
                    player.send(Cmd::Pause);
                }
                continue;
            }
            if !same_track {
                let job = track.filter(|_| artwork).and_then(|t| t.cover_url(400)).map(|url| (generation, url));
                let fetch = job.is_some();
                *latest.lock().unwrap() = job;
                if fetch { let _ = ask.try_send(()); }
            }
            shown = Some(state);
        }
    });
}

fn set_art(generation: i64, data: &[u8]) {
    let Some(class) = CLASS.get() else { return };
    crate::sys::with_env(|env, _| {
        let bytes = env.byte_array_from_slice(data)?;
        let class: &JClass = class;
        env.call_static_method(class, jni_str!("setArt"), jni_sig!("(J[B)V"), &[generation.into(), (&bytes).into()])?;
        Ok(())
    });
}

fn register() -> bool {
    crate::sys::with_env(|env, activity| {
        let class = crate::sys::app_class(env, activity, CLASS_NAME)?;
        // SAFETY: Сигнатуры статических методов MediaService совпадают с extern "system" ниже.
        unsafe {
            env.register_native_methods(
                &class,
                &[
                    NativeMethod::from_raw_parts(jni_str!("action"), jni_str!("(I)V"), on_action as *mut c_void),
                    NativeMethod::from_raw_parts(jni_str!("seek"), jni_str!("(J)V"), on_seek as *mut c_void),
                    NativeMethod::from_raw_parts(jni_str!("volume"), jni_str!("(II)V"), on_volume as *mut c_void),
                ],
            )?;
        }
        env.call_static_method(&class, jni_str!("readVolume"), jni_sig!("(Landroid/content/Context;)V"), &[JValue::Object(activity)])?;
        let global = env.new_global_ref(&class)?;
        let _ = CLASS.set(global);
        Ok(())
    })
    .is_some()
}

fn update(title: &str, artists: &str, generation: i64, state: &Shown) -> bool {
    let Some(class) = CLASS.get() else { return false };
    let ok = crate::sys::with_env(|env, activity| {
        let title = env.new_string(title)?;
        let artists = env.new_string(artists)?;
        let class: &JClass = class;
        env.call_static_method(
            class,
            jni_str!("update"),
            jni_sig!("(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;JJJZZZZ)V"),
            &[
                JValue::Object(activity),
                JValue::Object(&title),
                JValue::Object(&artists),
                JValue::Long(generation),
                JValue::Long((state.duration * 1000.0) as i64),
                JValue::Long((state.position * 1000.0) as i64),
                JValue::Bool(state.playing),
                JValue::Bool(state.buffering),
                JValue::Bool(state.liked),
                JValue::Bool(state.id.is_some()),
            ],
        )?;
        Ok(())
    });
    if ok.is_none() { log("шторка: update не прошёл"); }
    ok.is_some()
}

fn hide() {
    let Some(class) = CLASS.get() else { return };
    crate::sys::with_env(|env, _| {
        let class: &JClass = class;
        env.call_static_method(class, jni_str!("hide"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

extern "system" fn on_action(_env: EnvUnowned, _class: JClass, code: jint) {
    let Some(p) = PLAYER.get() else { return };
    yamusic_core::diagnostics::event("Медиасессия", "Команда Android");
    match code {
        0 => p.send(Cmd::Resume),
        1 => p.send(Cmd::Pause),
        2 => p.send(Cmd::Next),
        3 => p.send(Cmd::Prev),
        4 => {
            if let Some(t) = p.state().track {
                p.send(Cmd::LikeTrack(t, crate::download::on_like()));
            }
        }
        5 => p.send(Cmd::Dislike(None)),
        _ => {}
    }
}

extern "system" fn on_seek(_env: EnvUnowned, _class: JClass, ms: jlong) {
    if let Some(p) = PLAYER.get() {
        p.seek(ms as f32 / 1000.0);
    }
}

extern "system" fn on_volume(_env: EnvUnowned, _class: JClass, level: jint, max: jint) {
    if let Some(p) = PLAYER.get() {
        p.send(Cmd::SystemVolume(level, max));
    }
}
