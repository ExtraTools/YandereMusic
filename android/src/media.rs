//! Плеер в шторке уведомлений и на экране блокировки. Саму шторку ведёт MediaService.java.

use yamusic_core::config::log;
use yamusic_core::player::{Cmd, Player};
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
    id: String,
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
        let Ok(http) = yamusic_core::http_builder()
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(10))
            .build() else { return };
        while work.recv().is_ok() {
            let job = covers.lock().unwrap().take();
            if let Some((generation, url)) = job {
                if let Some(bytes) = yamusic_core::data::images::fetch(&http, &url) {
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
            let Some(t) = s.track else {
                if shown.take().is_some() {
                    latest.lock().unwrap().take();
                    hide();
                }
                continue;
            };
            let buffering = (s.loading || s.buffering) && !s.paused;
            let playing = s.playing && !buffering;
            if shown.is_none() && !s.playing && !buffering { continue; }
            let liked = player.is_liked(&t.id);
            let artwork = yamusic_core::data::images::artwork();
            let same_track = shown.as_ref().is_some_and(|w| {
                w.id == t.id && w.artwork == artwork && w.track_generation == s.track_generation
            });
            if same_track && shown.as_ref().is_some_and(|w| {
                w.playing == playing && w.buffering == buffering && w.liked == liked
                    && w.duration == s.duration && (w.position_now() - s.position).abs() < 2.0
            }) {
                continue;
            }
            if !same_track {
                generation = generation.wrapping_add(1);
            }
            let state = Shown {
                id: t.id.clone(), artwork, track_generation: s.track_generation, playing, buffering, liked,
                duration: s.duration, position: s.position, at: Instant::now(),
            };
            // Уведомление и запуск foreground-сервиса не ждут HTTP и декодирования обложки.
            if !update(&t.title, &t.artists, generation, &state) {
                if s.playing || buffering { player.send(Cmd::Pause); }
                continue;
            }
            if !same_track {
                *latest.lock().unwrap() = t.cover_url(400).filter(|_| artwork).map(|url| (generation, url));
                let _ = ask.try_send(());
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
            jni_sig!("(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;JJJZZZ)V"),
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
