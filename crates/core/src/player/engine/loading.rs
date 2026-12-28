//! Загрузка треков: скачивание, префетч следующего и запуск загруженного.

use std::thread;
use std::time::Instant;

use crate::api::{Api, Res, StreamUrl, Track};
use crate::audio::cache::Scope;
use crate::audio::decode::Decoded;
use crate::audio::stream::Buf;
use crate::diagnostics as diag;
use crate::player::{Audio, AudioOrigin, Msg, PrefetchKey};

use super::Engine;

pub(super) fn local_audio(files: impl Iterator<Item = (std::fs::File, String)>) -> Option<Audio> {
    for (file, format) in files {
        if let Ok(buf) = Buf::local(file) {
            if let Ok(dec) = Decoded::open(buf.reader()) {
                return Some((buf, dec, format, AudioOrigin::Download));
            }
        }
        diag::warn("Файл", "Копия не читается, проверяем следующую", &[]);
    }
    None
}

pub(super) fn load_track(api: Option<&Api>, t: &Track, quality: u8, cache: Scope) -> Res<Audio> {
    let started = Instant::now();
    let result = resolve_track(api, t, quality, cache);
    let elapsed = started.elapsed().as_millis() as u64;
    match &result {
        Ok((_, _, _, origin)) => diag::detail("Источник", match origin {
            AudioOrigin::Download => "Скачанный файл",
            AudioOrigin::Cache => "Кэш",
            AudioOrigin::Network => "Сеть",
        }, &[("Открытие мс", elapsed), ("Профиль", quality as u64)]),
        Err(e) => diag::error("Открытие трека", diag::reason(e), &[
            ("Время мс", elapsed), ("Офлайн", t.from_device() as u64), ("Профиль", quality as u64),
        ]),
    }
    result
}

fn resolve_track(api: Option<&Api>, t: &Track, quality: u8, cache: Scope) -> Res<Audio> {
    if let Some(audio) = crate::player::LOCAL_AUDIO.get().and_then(|open| local_audio(open(t))) {
        return Ok(audio);
    }
    if t.from_device() || t.file_only() {
        return Err("Файл недоступен. Обнови список скачанных треков".into());
    }
    let api = api.ok_or("Локальная копия недоступна. Войди в аккаунт для прослушивания онлайн")?;
    let link = api.stream_url(&t.id, quality)?;
    if !link.expects_flac() {
        return open_track(api, t, link, quality, &cache);
    }
    open_track(api, t, link, quality, &cache).or_else(|e| {
        diag::warn("FLAC недоступен, пробуем MP3", diag::reason(&e), &[]);
        open_track(api, t, api.mp3_url(&t.id, quality)?, quality, &cache)
    })
}

fn open_track(api: &Api, t: &Track, link: StreamUrl, quality: u8, cache: &Scope) -> Res<Audio> {
    let expect_flac = link.expects_flac();
    let format = link.format.clone();
    let mp3 = format.to_ascii_lowercase().contains("mp3");
    // Сначала сервис подтверждает доступ к конкретному варианту. В кэше нет URL и токенов.
    let entry = link.cache_variant().and_then(|variant| cache.entry(&t.id, quality, &variant));
    if let Some(hit) = entry.as_ref() {
        if let Some(file) = hit.read() {
            if let Ok(buf) = Buf::local(file) {
                if let Ok(dec) = Decoded::open_buffer(&buf, expect_flac, mp3) {
                    return Ok((buf, dec, format!("Кэш · {format}"), AudioOrigin::Cache));
                }
            }
            diag::warn("Кэш", "Не удалось открыть сохранённую копию", &[]);
            hit.discard();
        }
    }
    let first = api.open_from(&link.url, 0)?;
    let (again, id) = (api.clone(), t.id.clone());
    let (buf, ready) = Buf::download_cached(first, move |from| {
        again.open_from(&link.url, from)
            .or_else(|_| again.open_from(&again.stream_again(&id, &link)?, from))
    }, entry)?;
    let dec = Decoded::open_buffer(&buf, expect_flac, mp3)
        .map_err(|e| buf.error().unwrap_or_else(|| format!("не удалось декодировать: {e}")))?;
    if let Some(tx) = ready { let _ = tx.send(()); }
    Ok((buf, dec, format, AudioOrigin::Network))
}

impl Engine {
    pub(super) fn start_current(&mut self) {
        self.prepare_current(crate::player::PREFETCH.load(std::sync::atomic::Ordering::Acquire));
    }

    pub(super) fn prepare_current(&mut self, preload: bool) {
        self.gen += 1;
        self.retry_audio = None;
        self.failed_prefetch = None;
        self.loaded = false;
        self.ynison.seek_due = None;
        self.wave.listen = None;
        self.current_buf = None;
        let Some(t) = self.q.current.clone() else { return };
        if self.resume_at.as_ref().is_some_and(|(id, _)| *id != t.id) {
            self.resume_at = None;
        }
        // При запуске волна отдаёт первый трек даже на паузе. Если пользователь
        // отключил предзагрузку, до нажатия Play достаточно метаданных.
        let deferred = self.paused && !preload;
        if !deferred {
            self.wave.begin_listen(&self.q.source, &self.uid, &t);
            self.feedback("trackStarted", Some(&t), None);
        }
        {
            let mut s = self.sh();
            s.track_generation = self.gen;
            s.error = None;
            s.disliked = self.dislikes.lock().unwrap().contains(&t.id);
            s.track = Some(t.clone());
            s.position = self.resume_at.as_ref().map_or(0.0, |(_, pos)| *pos);
            s.format.clear();
            s.signal = None;
            s.duration = t.duration_ms as f32 / 1000.0;
            s.loading = !deferred;
        }
        if !preload {
            self.prefetch = None;
            self.prefetching = None;
            if deferred { return; }
        }
        if self.prefetch.as_ref().is_some_and(|(key, _)| key.accepts(&t)) {
            let (_, b) = self.prefetch.take().unwrap();
            self.play_loaded(b);
            return;
        }
        if self.prefetching.as_ref().is_some_and(|key| key.accepts(&t)) {
            return;
        }
        self.prefetching = None;
        self.prefetch = None;
        self.start_download();
    }

    pub(super) fn start_download(&mut self) {
        let Some(t) = self.q.current.clone() else { return };
        // После ошибки входа API может исчезнуть, но файлы на устройстве всё ещё доступны.
        let api = self.api.clone();
        let gen = self.gen;
        let tx = self.tx.clone();
        let quality = crate::api::QUALITY.load(std::sync::atomic::Ordering::Relaxed);
        let cache = Scope::new(&self.uid, self.sh().has_plus);
        thread::spawn(move || {
            let res = load_track(api.as_ref(), &t, quality, cache);
            let _ = tx.send(Msg::Audio { gen, res });
        });
    }

    pub(super) fn prefetch_next(&mut self) {
        if !crate::player::PREFETCH.load(std::sync::atomic::Ordering::Acquire) {
            self.prefetch = None;
            self.prefetching = None;
            return;
        }
        if self.paused || matches!(self.sh().sleep_timer, Some(crate::player::SleepTimer::AfterTrack(_))) {
            return;
        }
        let near_end = {
            let s = self.shared.lock().unwrap();
            s.duration > 0.0 && s.duration - s.position <= 45.0
        };
        if !near_end {
            return;
        }
        let Some(next) = self.q.queue.front() else { return };
        // Неудавшееся опережающее чтение повторим уже при переходе к треку.
        if self.failed_prefetch.as_ref().is_some_and(|key| key.accepts(next)) {
            return;
        }
        let have = self.prefetch.as_ref().is_some_and(|(key, _)| key.accepts(next));
        if have || self.prefetching.as_ref().is_some_and(|key| key.accepts(next)) {
            return;
        }
        let api = self.api.clone();
        let next = next.clone();
        let key = PrefetchKey::for_track(&next);
        self.prefetch_request = self.prefetch_request.wrapping_add(1);
        let request = self.prefetch_request;
        self.prefetching = Some(key.clone());
        let tx = self.tx.clone();
        let cache = Scope::new(&self.uid, self.sh().has_plus);
        thread::spawn(move || {
            let res = load_track(api.as_ref(), &next, key.quality, cache);
            let _ = tx.send(Msg::Prefetch { request, key, res });
        });
    }

    pub(super) fn play_loaded(&mut self, (buf, src, format, origin): Audio) {
        let Some(t) = self.q.current.clone() else { return };
        // В индексе до 2.3 не хранилась длительность. Берём её из уже открытого файла.
        if t.from_device() && t.duration_ms == 0 {
            use rodio::Source;
            if let Some(duration) = src.total_duration() {
                let ms = duration.as_millis() as u64;
                if let Some(current) = &mut self.q.current { current.duration_ms = ms; }
                let mut s = self.sh();
                s.duration = duration.as_secs_f32();
                if let Some(track) = &mut s.track { track.duration_ms = ms; }
            }
        }
        let signal = src.signal_info(buf.length());
        diag::detail("Формат", if signal.codec.is_empty() { "Контейнер" } else { signal.codec }, &[
            ("Гц", signal.sample_rate.into()), ("Каналов", signal.channels.into()),
            ("Бит", signal.bits.unwrap_or(0).into()), ("Кбит в секунду", signal.estimated_kbps.unwrap_or(0).into()),
        ]);
        let format = if let Some(file_type) = format.strip_prefix("Локально · ") {
            format!("Локально · {}", signal.quality(file_type))
        } else if let Some(file_type) = format.strip_prefix("Кэш · ") {
            let quality = if matches!(file_type, "FLAC" | "MP3" | "AAC") {
                signal.quality(file_type)
            } else { file_type.to_owned() };
            format!("Кэш · {quality}")
        } else if matches!(format.as_str(), "FLAC" | "MP3" | "AAC") {
            signal.quality(&format)
        } else {
            format
        };
        let paused = self.paused;
        if !paused || self.audio.is_some() {
            if !self.ensure_audio() {
                self.paused = true;
                self.sh().loading = false;
                self.error(super::output::NO_OUTPUT);
                return;
            }
            let fade_in = std::mem::take(&mut self.fade_in);
            let src = self.source(src, fade_in);
            if let Some(sink) = self.track_sink() {
                sink.append(src);
                if !paused {
                    sink.play();
                }
            }
            self.held_pos = None;
        } else {
            self.fade_in = std::time::Duration::ZERO;
            self.held_pos = Some(0.0);
        }
        self.current_buf = Some(buf);
        {
            let mut s = self.sh();
            s.format = format;
            s.signal = Some((origin, signal));
            s.error = None;
            s.loading = false;
        }
        self.loaded = true;
        if let Some(l) = self.wave.listen.as_mut().filter(|_| !paused) {
            l.go(self.clock.as_ref());
        }
        self.wave.remember_wave(&self.q.source, &self.uid, &t, &self.bg);
        self.progress_at = Instant::now();
        let resume = self.resume_at.take().filter(|(id, _)| *id == t.id).map(|(_, pos)| pos);
        if let Some(pos) = resume.or_else(|| self.progress_of(&t)) {
            if pos > 0.0 {
                self.seek_to(pos);
            }
        }
        let remote = self.ynison.remote_load.take() == Some(self.gen);
        if !remote || self.ynison.session.is_none() {
            self.publish_start();
        }
        if !paused {
            self.prefetch_next();
        }
    }

    pub(super) fn on_load_error(&mut self, e: String) {
        self.errors_in_row += 1;
        let name = self.q.current.as_ref().map(|t| t.title.clone()).unwrap_or_default();
        self.error(format!("«{name}» не загрузился: {e}"));
        self.wave.listen = None;
        let network = e.contains("сеть") || e.contains("загрузка прервалась") || e.contains("трек перестал загружаться")
            || e.contains("HTTP 5") || e.contains("HTTP 429");
        if network && self.errors_in_row < 5 && !self.paused && self.api.is_some() {
            // Устройство иначе продолжало бы выводить тишину во время ожидания сети.
            self.release_output();
            self.sh().loading = true;
            diag::warn("Плеер", "Повтор после сбоя сети", &[("Попытка", self.errors_in_row as u64)]);
            self.retry_audio = Some(Instant::now() + std::time::Duration::from_secs(1 << (self.errors_in_row - 1)));
        } else if !network && self.errors_in_row < 5 && !self.paused
            && (self.api.is_some() || self.q.current.as_ref().is_some_and(Track::from_device)) {
            self.q.current = None;
            self.stop_audio();
            self.play_from_queue();
        } else {
            self.paused = true;
            self.sh().loading = false;
            self.release_output();
        }
    }
}
