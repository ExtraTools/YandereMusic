//! Звук декодируется заранее в своём потоке, а аудиопоток только забирает готовые сэмплы:
//! когда процессор занят, декодер и эквалайзер не успевали внутри колбэка, и звук хрипел (#47).

use rodio::source::SeekError;
use rodio::Source;
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::Resampler as _;
use rubato::{Async, FixedAsync, Indexing, SincInterpolationParameters, WindowFunction};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, Thread};
use std::time::Duration;

/// Сэмплов в одной порции.
const CHUNK: usize = 1024;
type ReadSamples<S> = fn(&mut S, &mut Vec<f32>, usize);

fn read_samples<S: Source<Item = f32>>(source: &mut S, out: &mut Vec<f32>, count: usize) {
    out.extend(source.take(count));
}

/// Сколько звука держать готовым. Больше — дольше доходят правки эквалайзера.
const AHEAD: Duration = Duration::from_millis(250);

#[derive(Default)]
struct Shared {
    /// Растёт при каждой перемотке. Порции со старым номером выбрасываются.
    gen: AtomicU64,
    closed: AtomicBool,
    seek_us: AtomicU64,
    applied: AtomicU64,
    position_us: AtomicU64,
    played_frames: AtomicU64,
    buffering: AtomicBool,
    failed: AtomicBool,
}

/// Плеер передаёт перемотку декодеру напрямую. Аудиоколбэк никогда не ждёт
/// ответа на неё и сообщает только длительность реально отданного звука.
pub(crate) struct PlaybackClock {
    shared: Arc<Shared>,
    worker: Thread,
    rate: u32,
}

/// Счётчик выданных микшеру PCM-кадров. Не включает тишину при подгрузке и
/// не меняется скачком при перемотке. Не держит живыми декодер и звуковой выход.
pub(crate) struct Rendered {
    shared: Arc<Shared>,
    rate: u32,
}

impl Rendered {
    pub(crate) fn seconds(&self) -> f64 {
        self.shared.played_frames.load(Ordering::Relaxed) as f64 / f64::from(self.rate.max(1))
    }
}

impl PlaybackClock {
    pub(crate) fn rendered(&self) -> Rendered {
        Rendered { shared: self.shared.clone(), rate: self.rate }
    }

    pub(crate) fn seek(&self, pos: Duration) {
        self.shared.seek_us.store(pos.as_micros().min(u64::MAX as u128) as u64, Ordering::Relaxed);
        self.shared.gen.fetch_add(1, Ordering::Release);
        self.worker.unpark();
    }

    pub(crate) fn position(&self) -> Duration {
        let sh = &self.shared;
        if sh.applied.load(Ordering::Acquire) != sh.gen.load(Ordering::Acquire) {
            Duration::from_micros(sh.seek_us.load(Ordering::Relaxed))
        } else {
            self.last_played()
        }
    }

    pub(crate) fn last_played(&self) -> Duration {
        Duration::from_micros(self.shared.position_us.load(Ordering::Relaxed))
    }

    pub(crate) fn failed(&self) -> bool {
        self.shared.failed.load(Ordering::Acquire)
    }

    pub(crate) fn buffering(&self) -> bool {
        self.shared.buffering.load(Ordering::Relaxed)
    }
}

pub struct Ahead<S> {
    resampler: Arc<Mutex<Resampler<S>>>,
    shared: Arc<Shared>,
    rx: Receiver<(u64, Vec<f32>)>,
    recycle: SyncSender<Vec<f32>>,
    worker: Thread,
    chunk: Vec<f32>,
    at: usize,
    ended: bool,
    channels: u16,
    rate: u32,
    total: Option<Duration>,
    realtime: bool,
    generation: u64,
    start_us: u64,
    frames: u64,
    padding: usize,
    silence_frames: usize,
    refill_chunks: usize,
    batch: usize,
    staged: VecDeque<(u64, Vec<f32>)>,
}

impl<S: Source<Item = f32> + Send + 'static> Ahead<S> {
    pub fn new(inner: S, output_rate: u32) -> Self {
        Self::create(inner, output_rate, false, read_samples)
    }

    pub(crate) fn playback(inner: S, output_rate: u32, read: ReadSamples<S>) -> (Self, PlaybackClock) {
        let source = Self::create(inner, output_rate, true, read);
        let clock = source.clock();
        (source, clock)
    }

    fn create(inner: S, output_rate: u32, realtime: bool, read: ReadSamples<S>) -> Self {
        let output_rate = if output_rate == 0 { inner.sample_rate().get() } else { output_rate };
        let (channels, total) = (inner.channels().get(), inner.total_duration());
        let width = usize::from(channels.max(1));
        let chunk_size = (CHUNK / width).max(1) * width;
        let capacity = (output_rate as usize * width * AHEAD.as_millis() as usize / 1000 / chunk_size).max(2);
        let refill_chunks = if realtime { (capacity / 4).clamp(2, 16) } else { 0 };
        // Освобождаем декодеру несколько мест за раз. Места в локальном
        // запасе вычитаем из очереди, чтобы не увеличивать задержку эквалайзера.
        let batch = if realtime { (capacity / 4).clamp(1, 4) } else { 1 };
        let (tx, rx) = sync_channel(capacity - (batch - 1));
        let (recycle, free) = sync_channel::<Vec<f32>>(capacity + refill_chunks + 2);
        // Пересчитываем частоту до очереди, чтобы микшер не сбрасывал фазу на каждой границе.
        let resampler = Arc::new(Mutex::new(Resampler::new(inner, output_rate)));
        let shared = Arc::new(Shared::default());
        let (src, sh) = (resampler.clone(), shared.clone());
        let worker = thread::Builder::new()
            .name("decode".into())
            .spawn(move || {
                let mut active = 0;
                while !sh.closed.load(Ordering::Acquire) {
                    let mut chunk = free.try_recv().unwrap_or_else(|_| Vec::with_capacity(chunk_size));
                    chunk.clear();
                    let gen = {
                        let mut resampler = src.lock().unwrap();
                        let gen = sh.gen.load(Ordering::Acquire);
                        if realtime && gen != active {
                            let pos = Duration::from_micros(sh.seek_us.load(Ordering::Relaxed));
                            if resampler.seek(pos).is_err() {
                                if gen != sh.gen.load(Ordering::Acquire) { continue; }
                                sh.failed.store(true, Ordering::Release);
                                return;
                            }
                            active = gen;
                        }
                        resampler.read_into(&mut chunk, chunk_size, read);
                        gen
                    };
                    if gen != sh.gen.load(Ordering::Acquire) { continue; }
                    // На оборванном потоке не отдаём половину стереокадра.
                    chunk.truncate(chunk.len() / width * width);
                    let end = chunk.is_empty();
                    if tx.send((gen, chunk)).is_err() { return; }
                    while end && sh.gen.load(Ordering::Acquire) == gen && !sh.closed.load(Ordering::Acquire) {
                        thread::park();
                    }
                }
            })
            .expect("decode thread")
            .thread()
            .clone();
        Ahead {
            resampler, shared, rx, recycle, worker, chunk: Vec::new(), at: 0, ended: false, channels,
            rate: output_rate, total, realtime, generation: 0, start_us: 0, frames: 0,
            padding: 0, silence_frames: 0, refill_chunks, batch, staged: VecDeque::with_capacity(refill_chunks),
        }
    }
}

impl<S> Ahead<S> {
    fn clock(&self) -> PlaybackClock {
        PlaybackClock { shared: self.shared.clone(), worker: self.worker.clone(), rate: self.rate }
    }

    /// После длительного обрыва не выдаём одиночные порции по 10 мс вперемешку с тишиной.
    /// При 48 кГц стерео собираем примерно 53 мс. Перемотка и короткий хвост не ждут запаса.
    fn ready_chunk(&mut self) -> Result<(u64, Vec<f32>), TryRecvError> {
        if !self.shared.buffering.load(Ordering::Relaxed) {
            if let Some(next) = self.staged.pop_front() {
                return Ok(next);
            }
            // Берём только уже готовые порции. Первый звук не ждёт набора
            // группы, а время и номер перемотки сверяются на каждой порции.
            let first = self.rx.try_recv()?;
            if !first.1.is_empty() {
                for _ in 1..self.batch {
                    let Ok(next) = self.rx.try_recv() else { break };
                    let end = next.1.is_empty();
                    self.staged.push_back(next);
                    if end { break; }
                }
            }
            return Ok(first);
        }
        let generation = self.shared.gen.load(Ordering::Acquire);
        if self.generation == generation {
            while self.staged.len() < self.refill_chunks {
                let (gen, chunk) = self.rx.try_recv()?;
                if gen != generation {
                    if gen == self.shared.gen.load(Ordering::Acquire) {
                        while let Some((_, stale)) = self.staged.pop_front() {
                            let _ = self.recycle.try_send(stale);
                        }
                        return Ok((gen, chunk));
                    }
                    let _ = self.recycle.try_send(chunk);
                    continue;
                }
                let end = chunk.is_empty();
                self.staged.push_back((gen, chunk));
                if end { break; }
            }
        }
        self.staged.pop_front().map_or_else(|| self.rx.try_recv(), Ok)
    }

    fn next_chunk(&mut self) -> Option<()> {
        let width = usize::from(self.channels.max(1));
        if !self.chunk.is_empty() {
            if self.realtime {
                let frames = (self.chunk.len() / width) as u64;
                self.frames += frames;
                self.shared.played_frames.fetch_add(frames, Ordering::Relaxed);
                let pos = self.start_us.saturating_add(self.frames * 1_000_000 / u64::from(self.rate.max(1)));
                self.shared.position_us.store(pos, Ordering::Relaxed);
            }
            let _ = self.recycle.try_send(std::mem::take(&mut self.chunk));
        }
        loop {
            let (gen, chunk) = if self.realtime {
                match self.ready_chunk() {
                    Ok(next) => next,
                    Err(TryRecvError::Disconnected) => {
                        self.shared.failed.store(true, Ordering::Release);
                        return None;
                    }
                    Err(TryRecvError::Empty) => {
                        // Тишина на 2 мс целыми кадрами. Счётчик трека при этом стоит.
                        let frames = (self.rate as usize / 500).max(1);
                        self.padding = frames * width;
                        self.silence_frames = self.silence_frames.saturating_add(frames);
                        if self.silence_frames >= self.rate as usize / 10 {
                            self.shared.buffering.store(true, Ordering::Relaxed);
                        }
                        return Some(());
                    }
                }
            } else {
                self.rx.recv().ok()?
            };
            if gen != self.shared.gen.load(Ordering::Acquire) {
                let _ = self.recycle.try_send(chunk);
                continue;
            }
            if self.realtime {
                self.silence_frames = 0;
                self.shared.buffering.store(false, Ordering::Relaxed);
                if self.generation != gen {
                    self.generation = gen;
                    self.frames = 0;
                    self.start_us = self.shared.seek_us.load(Ordering::Relaxed);
                    self.shared.position_us.store(self.start_us, Ordering::Relaxed);
                    self.shared.applied.store(gen, Ordering::Release);
                }
            }
            if chunk.is_empty() { return None; }
            self.chunk = chunk;
            self.at = 0;
            return Some(());
        }
    }
}

impl<S> Drop for Ahead<S> {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        self.worker.unpark();
    }
}

impl<S> Iterator for Ahead<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        loop {
            if let Some(&x) = self.chunk.get(self.at) {
                self.at += 1;
                return Some(x);
            }
            if self.padding > 0 {
                self.padding -= 1;
                return Some(0.0);
            }
            if self.ended || self.next_chunk().is_none() {
                self.ended = true;
                return None;
            }
        }
    }
}

impl<S: Source<Item = f32>> Source for Ahead<S> {
    fn current_span_len(&self) -> Option<usize> { None }

    fn channels(&self) -> rodio::ChannelCount { rodio::ChannelCount::new(self.channels).unwrap() }

    fn sample_rate(&self) -> rodio::SampleRate { rodio::SampleRate::new(self.rate).unwrap() }

    fn total_duration(&self) -> Option<Duration> { self.total }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.chunk.clear();
        self.padding = 0;
        self.at = 0;
        self.ended = false;
        if self.realtime {
            self.clock().seek(pos);
            return Ok(());
        }
        let res = {
            let mut resampler = self.resampler.lock().unwrap();
            let res = resampler.seek(pos);
            self.shared.gen.fetch_add(1, Ordering::Release);
            res
        };
        self.worker.unpark();
        res
    }
}

/// Сколько кадров входа отдавать sinc за один вызов. Выход короче или длиннее
/// в зависимости от отношения частот.
const INPUT_CHUNK: usize = 256;
const TAPS: usize = 128;

#[cfg(any(target_os = "android", test))]
mod stereo;

enum Sinc {
    Standard(Async<f32>),
    #[cfg(any(target_os = "android", test))]
    Stereo(Box<stereo::Stereo>),
}

impl Sinc {
    fn new(input_rate: u32, output_rate: u32, channels: usize) -> (Self, usize) {
        let ratio = f64::from(output_rate) / f64::from(input_rate);
        let params = SincInterpolationParameters::new(TAPS, WindowFunction::BlackmanHarris2);
        #[cfg(any(target_os = "android", test))]
        if (input_rate, output_rate, channels) == (44_100, 48_000, 2) {
            let delay = (TAPS as f64 * ratio / 2.0) as usize;
            return (Self::Stereo(Box::new(stereo::Stereo::new(ratio, &params))), delay);
        }
        let filter = Async::new_sinc(ratio, 1.0, &params, INPUT_CHUNK, channels, FixedAsync::Input)
            .expect("параметры ресемплера корректны");
        let delay = filter.output_delay();
        (Self::Standard(filter), delay)
    }

    fn reset(&mut self) {
        match self {
            Self::Standard(sinc) => sinc.reset(),
            #[cfg(any(target_os = "android", test))]
            Self::Stereo(sinc) => sinc.reset(),
        }
    }

    fn process(&mut self, input: &[f32], output: &mut Vec<f32>) -> rubato::ResampleResult<()> {
        match self {
            Self::Standard(sinc) => {
                let channels = sinc.nbr_channels();
                let frames = input.len() / channels;
                let out_frames = sinc.output_frames_next();
                let partial_len = (frames < INPUT_CHUNK).then_some(frames);
                let indexing = Indexing { partial_len, ..Indexing::default() };
                output.resize(out_frames * channels, 0.0);
                let input = InterleavedSlice::new(input, channels, frames).expect("вход ресемплера");
                let mut out = InterleavedSlice::new_mut(output, channels, out_frames).expect("выход ресемплера");
                sinc.process_into_buffer(&input, &mut out, Some(&indexing))?;
            }
            #[cfg(any(target_os = "android", test))]
            Self::Stereo(sinc) => sinc.process(input, output),
        }
        Ok(())
    }
}

/// Оконный sinc. При совпадении частот фильтр не строится и сэмплы идут как есть.
///
/// Задержка фильтра в начале отбрасывается, в конце добирается тишиной, чтобы
/// длина совпала с отношением частот. Перемотка сбрасывает состояние фильтра.
struct Resampler<S> {
    source: S,
    sinc: Option<Sinc>,
    input_rate: u32,
    output_rate: u32,
    channels: usize,
    /// Кадров выхода, которые sinc задерживает. Столько первых кадров выбрасываем.
    delay: usize,
    input: Vec<f32>,
    pending: Vec<f32>,
    pending_at: usize,
    skip: usize,
    frames_in: usize,
    emitted: usize,
    input_done: bool,
    finished: bool,
    silence_pumps: u8,
}

impl<S: Source<Item = f32>> Resampler<S> {
    fn new(source: S, output_rate: u32) -> Self {
        let channels = usize::from(source.channels().get());
        let input_rate = source.sample_rate().get();
        let same = input_rate == output_rate || input_rate == 0 || output_rate == 0 || channels == 0;
        let (sinc, delay) = if same {
            (None, 0)
        } else {
            let (filter, delay) = Sinc::new(input_rate, output_rate, channels);
            (Some(filter), delay)
        };
        Self {
            source,
            sinc,
            input_rate,
            output_rate,
            channels,
            delay,
            input: Vec::new(),
            pending: Vec::new(),
            pending_at: 0,
            skip: delay,
            frames_in: 0,
            emitted: 0,
            input_done: false,
            finished: false,
            silence_pumps: 0,
        }
    }

    fn seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.source.try_seek(pos)?;
        if let Some(sinc) = self.sinc.as_mut() {
            sinc.reset();
        }
        self.input.clear();
        self.pending.clear();
        self.pending_at = 0;
        self.skip = self.delay;
        self.frames_in = 0;
        self.emitted = 0;
        self.input_done = false;
        self.finished = false;
        self.silence_pumps = 0;
        Ok(())
    }

    fn expected_frames(&self) -> usize {
        if self.input_rate == 0 {
            return 0;
        }
        (self.frames_in as u128 * u128::from(self.output_rate)).div_ceil(u128::from(self.input_rate)) as usize
    }

    /// Очередь забирает готовые участки PCM целиком. Между порциями остаётся
    /// только смещение в последнем блоке фильтра.
    fn read_into(&mut self, out: &mut Vec<f32>, count: usize, read: ReadSamples<S>) {
        if self.sinc.is_none() {
            read(&mut self.source, out, count);
            return;
        }
        let end = out.len() + count;
        while out.len() < end {
            if self.pending_at == self.pending.len() && !self.pump(read) {
                break;
            }
            let n = (self.pending.len() - self.pending_at).min(end - out.len());
            out.extend_from_slice(&self.pending[self.pending_at..self.pending_at + n]);
            self.pending_at += n;
        }
    }

    fn pump(&mut self, read: ReadSamples<S>) -> bool {
        if self.finished {
            return false;
        }
        if !self.input_done {
            let count = INPUT_CHUNK * self.channels;
            read(&mut self.source, &mut self.input, count);
            self.input_done = self.input.len() < count;
            let frames = self.input.len() / self.channels;
            self.input.truncate(frames * self.channels);
            self.frames_in += frames;
        }
        if self.input.is_empty() {
            if self.frames_in == 0 || self.emitted >= self.expected_frames() || self.silence_pumps >= 32 {
                self.finished = true;
                return false;
            }
            self.silence_pumps += 1;
        }

        // Вход имеет фиксированный размер. Короткий последний блок и хвост
        // дополняются нулями в фильтре. Выход сразу доступен итератору без копий.
        let sinc = self.sinc.as_mut().expect("фильтр уже построен");
        if let Err(error) = sinc.process(&self.input, &mut self.pending) {
            crate::config::log(format!("ресемплер: {error}"));
            self.pending.clear();
            self.finished = true;
            return false;
        }
        self.input.clear();
        let frames = self.pending.len() / self.channels;
        let skipped = self.skip.min(frames);
        self.skip -= skipped;
        self.pending_at = skipped * self.channels;
        let mut ready = frames - skipped;
        if self.input_done {
            ready = ready.min(self.expected_frames().saturating_sub(self.emitted));
            self.pending.truncate(self.pending_at + ready * self.channels);
        }
        self.emitted += ready;
        true
    }
}

impl<S: Source<Item = f32>> Iterator for Resampler<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.sinc.is_none() {
            return self.source.next();
        }
        loop {
            if self.pending_at < self.pending.len() {
                let sample = self.pending[self.pending_at];
                self.pending_at += 1;
                if self.pending_at == self.pending.len() {
                    self.pending.clear();
                    self.pending_at = 0;
                }
                return Some(sample);
            }
            if !self.pump(read_samples) {
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// Первый вызов имитирует декодер, заблокированный чтением HTTP.
    struct Blocked {
        gate: Option<mpsc::Receiver<()>>,
        events: mpsc::Sender<&'static str>,
        offset: usize,
        seekable: bool,
    }

    impl Iterator for Blocked {
        type Item = f32;

        fn next(&mut self) -> Option<f32> {
            if let Some(gate) = self.gate.take() {
                self.events.send("ожидание").unwrap();
                gate.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            if self.offset == CHUNK {
                self.events.send("выдано").unwrap();
                return None;
            }
            self.offset += 1;
            Some(if self.offset % 2 == 1 { 0.25 } else { -0.5 })
        }
    }

    impl Source for Blocked {
        fn current_span_len(&self) -> Option<usize> { None }
        fn channels(&self) -> rodio::ChannelCount { rodio::ChannelCount::new(2).unwrap() }
        fn sample_rate(&self) -> rodio::SampleRate { rodio::SampleRate::new(48_000).unwrap() }
        fn total_duration(&self) -> Option<Duration> { None }
        fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
            if !self.seekable {
                return Err(SeekError::NotSupported { underlying_source: "тест" });
            }
            assert_eq!(pos, Duration::from_secs(3));
            self.offset = 0;
            self.events.send("перемотка").unwrap();
            Ok(())
        }
    }

    #[test]
    fn stalled_decode_does_not_block_realtime_or_advance_position() {
        let (resume, gate) = mpsc::channel();
        let (events, rx) = mpsc::channel();
        let blocked = Blocked { gate: Some(gate), events, offset: 0, seekable: true };
        let (mut output, clock) = Ahead::playback(blocked, 48_000, read_samples);
        let wait = || rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(wait(), "ожидание");
        let (done, check) = mpsc::channel();
        thread::spawn(move || {
            // За 100 мс подгрузки позиция стоит. Серия перемоток имеет один итог.
            assert!((0..9600).all(|_| output.next() == Some(0.0)));
            assert_eq!(clock.position(), Duration::ZERO);
            assert!(clock.buffering());
            assert_eq!(clock.rendered().seconds(), 0.0);
            clock.seek(Duration::from_secs(2));
            clock.seek(Duration::from_secs(3));
            assert_eq!(clock.position(), Duration::from_secs(3));
            done.send((output, clock)).ok().unwrap();
        });
        let (mut output, clock) = check.recv_timeout(Duration::from_secs(2)).expect("микшер ждал сеть");
        resume.send(()).unwrap();
        assert_eq!(wait(), "перемотка");
        assert_eq!(wait(), "выдано");
        for _ in 0..CHUNK / 2 {
            assert_eq!(output.next(), Some(0.25));
            assert_eq!(output.next(), Some(-0.5));
        }
        assert!(!clock.buffering());
        // Последнюю порцию учитываем при запросе следующей.
        let _ = output.next();
        assert_eq!(clock.position(), Duration::from_micros(3_010_666));
        assert_eq!(clock.rendered().seconds(), 512.0 / 48_000.0);
        assert!(!clock.failed());
    }

    #[test]
    fn batching_never_holds_the_first_sample_or_plays_stale_frames() {
        let src = rodio::buffer::SamplesBuffer::new(
            rodio::ChannelCount::new(2).unwrap(), rodio::SampleRate::new(48_000).unwrap(), vec![0.0; 8],
        );
        let (mut output, clock) = Ahead::playback(src, 48_000, read_samples);
        let (tx, rx) = sync_channel(16);
        output.rx = rx;
        tx.send((0, vec![0.125; CHUNK])).unwrap();
        assert!(output.by_ref().take(CHUNK).all(|x| x == 0.125));
        assert!(output.staged.is_empty());

        for _ in 0..6 {
            tx.send((0, vec![0.25; CHUNK])).unwrap();
        }
        assert_eq!(output.next(), Some(0.25));
        assert_eq!(output.staged.len(), 3);
        assert_eq!(clock.rendered().seconds(), 512.0 / 48_000.0);
        clock.seek(Duration::from_secs(2));
        tx.send((1, vec![0.75, -0.75])).unwrap();
        tx.send((1, Vec::new())).unwrap();
        assert_eq!(output.by_ref().take(CHUNK - 1).filter(|x| *x == 0.25).count(), CHUNK - 1);
        assert_eq!(output.by_ref().take(6).collect::<Vec<_>>(), vec![0.75, -0.75]);
        assert_eq!(clock.rendered().seconds(), 1025.0 / 48_000.0);
        assert_eq!(clock.position(), Duration::from_micros(2_000_020));
    }

    #[test]
    fn rebuffer_keeps_short_tail_and_drops_stale_chunks_after_seek() {
        for seek in [false, true] {
            let src = rodio::buffer::SamplesBuffer::new(rodio::ChannelCount::new(2).unwrap(), rodio::SampleRate::new(48_000).unwrap(), vec![0.0; CHUNK]);
            let (mut output, clock) = Ahead::playback(src, 48_000, read_samples);
            // Управляем доставкой порций независимо от планировщика потоков.
            let (tx, rx) = sync_channel(8);
            output.rx = rx;
            assert!(output.by_ref().take(9600).all(|s| s == 0.0));
            assert!(clock.buffering());
            tx.send((0, vec![0.25; CHUNK])).unwrap();
            assert!(output.by_ref().take(192).all(|s| s == 0.0));
            assert_eq!(clock.rendered().seconds(), 0.0);
            let generation = u64::from(seek);
            if seek {
                clock.seek(Duration::from_secs(2));
                tx.send((generation, vec![0.5; CHUNK])).unwrap();
            }
            tx.send((generation, Vec::new())).unwrap();
            let samples: Vec<_> = output.take(CHUNK + 1).collect();
            assert_eq!(samples, vec![if seek { 0.5 } else { 0.25 }; CHUNK]);
            assert_eq!(clock.rendered().seconds(), 512.0 / 48_000.0);
            assert!(!clock.failed() && !clock.buffering());
        }
    }

    #[test]
    fn realtime_seek_failure_reaches_the_player() {
        let (resume, gate) = mpsc::channel();
        let (events, rx) = mpsc::channel();
        let blocked = Blocked { gate: Some(gate), events, offset: 0, seekable: false };
        let (mut output, clock) = Ahead::playback(blocked, 48_000, read_samples);
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), "ожидание");
        output.try_seek(Duration::from_secs(3)).unwrap();
        resume.send(()).unwrap();
        // При ошибке поток декодера завершается. Событие закрытия канала исключает опрос в цикле.
        assert_eq!(output.rx.recv_timeout(Duration::from_secs(2)), Err(mpsc::RecvTimeoutError::Disconnected));
        assert!(clock.failed());
        assert_eq!(clock.last_played(), Duration::ZERO);
    }

    fn stereo_ramp() -> rodio::buffer::SamplesBuffer {
        let samples: Vec<_> = (0..4096).flat_map(|frame| {
            let value = frame as f32 / 4096.0;
            [value, -value]
        }).collect();
        rodio::buffer::SamplesBuffer::new(rodio::ChannelCount::new(2).unwrap(), rodio::SampleRate::new(44_100).unwrap(), samples)
    }

    #[test]
    fn resampling_preserves_duration_and_continuity_through_the_queue() {
        for rate in [192_000, 48_000, 44_100, 32_000] {
            let (input, mut queue) = rodio::queue::queue(false);
            input.append(Ahead::new(stereo_ramp(), rate));
            // Очередь забирает первый кадр, пока сообщаются параметры источника.
            let first = queue.next().unwrap();
            let second = queue.next().unwrap();
            assert!((first + second).abs() < 1e-4, "каналы разъехались при {rate} Гц");
            if rate == 44_100 {
                assert_eq!(first, 0.0);
                assert_eq!(second, 0.0);
            } else {
                // Рампа начинается с нуля, после среза задержки sinc первые сэмплы рядом с нулём.
                assert!(first.abs() < 1e-2 && second.abs() < 1e-2, "{first} {second} при {rate} Гц");
            }

            let mut output = rodio::source::UniformSourceIterator::new(
                queue, rodio::ChannelCount::new(2).unwrap(), rodio::SampleRate::new(rate).unwrap(),
            );
            // Читаем по одному сэмплу, как в микшере: size_hint в rodio 0.20
            // для пустого буфера посреди стереокадра возвращает неверную оценку.
            let played: Vec<_> = std::iter::from_fn(|| output.next()).collect();
            let expected = ((4096 * rate as usize).div_ceil(44_100) - 1) * 2;
            assert_eq!(played.len(), expected, "длительность при {rate} Гц");
            let (frames, rest) = played.as_chunks::<2>();
            assert!(rest.is_empty(), "оборванный кадр при {rate} Гц");
            let slope = 44_100.0 / rate as f32 / 4096.0;
            // У краёв sinc видит тишину за пределами рампы и слегка звенит. Середина должна идти ровно.
            let start = if rate == 44_100 { 0 } else { frames.len() / 10 };
            let end = if rate == 44_100 { frames.len() } else { frames.len() * 9 / 10 };
            for (previous, next) in frames[start..end].windows(2).map(|pair| (&pair[0], &pair[1])) {
                let step = slope * if rate == 44_100 { 1.0 } else { 3.0 } + 1e-4;
                assert!((next[0] - previous[0]).abs() < step, "разрыв при {rate} Гц");
                assert!((next[0] + next[1]).abs() < 1e-5, "каналы при {rate} Гц");
            }
            if rate == 44_100 {
                for (index, frame) in frames.iter().enumerate() {
                    let value = (index + 1) as f32 / 4096.0;
                    assert_eq!(frame[0], value);
                    assert_eq!(frame[1], -value);
                }
            }
        }
    }

    #[test]
    fn resampling_starts_at_the_new_position_after_seek() {
        // Та же частота: фильтр не строится, позиция попадает в тот же сэмпл.
        let mut source = Ahead::new(stereo_ramp(), 44_100);
        assert!(source.by_ref().nth(1257).is_some());
        source.try_seek(Duration::from_millis(20)).unwrap();
        let frame = 882.0 / 4096.0;
        assert_eq!(source.next(), Some(frame));
        assert_eq!(source.next(), Some(-frame));
        assert!((source.next().unwrap() - 883.0 / 4096.0).abs() < 1e-6);

        // Полсекунды тишины, потом полсекунды постоянного уровня.
        // Перемотка обязана сбросить фильтр: из «громкой» части назад в тишину.
        let mut samples = Vec::with_capacity(44_100 * 2);
        for frame in 0..44_100 {
            let value = if frame < 22_050 { 0.0 } else { 0.5 };
            samples.extend([value, value]);
        }
        let stepped = rodio::buffer::SamplesBuffer::new(rodio::ChannelCount::new(2).unwrap(), rodio::SampleRate::new(44_100).unwrap(), samples);
        let mut source = Ahead::new(stepped, 48_000);
        // Доигрываем до постоянного уровня, затем возвращаемся в тишину.
        assert!(source.by_ref().nth(48_000).is_some());
        source.try_seek(Duration::from_millis(100)).unwrap();
        // Длины фильтра хватает, чтобы хвост прежней позиции затух, а скачок впереди ещё далеко.
        let settled: Vec<f32> = source.by_ref().skip(400).take(2).collect();
        assert!(settled.iter().all(|sample| sample.abs() < 1e-3), "после перемотки в тишину: {settled:?}");
        source.try_seek(Duration::from_millis(600)).unwrap();
        let settled: Vec<f32> = source.by_ref().skip(400).take(2).collect();
        assert!(
            settled.iter().all(|sample| (sample - 0.5).abs() < 1e-2),
            "после перемотки в сигнал: {settled:?}"
        );
    }

    #[test]
    fn decoded_chunks_match_scalar_playback_and_seek() {
        use crate::audio::{decode::Decoded, eq::{Eq, EqParams, PRESETS}};
        use std::io::Cursor;

        for bytes in [
            &include_bytes!("../../tests/fixtures/native.flac")[..],
            &include_bytes!("../../tests/fixtures/flac24.m4a")[..],
            &include_bytes!("../../tests/fixtures/silence.mp3")[..],
        ] {
            for enabled in [false, true] {
                let params = Arc::new(EqParams::default());
                params.set(enabled, 0.8, &PRESETS[14].1);
                let source = || Eq::new(Decoded::open(Cursor::new(bytes)).unwrap(), params.clone());
                for rate in [source().sample_rate().get(), 48_000, 32_000] {
                    let mut scalar = Resampler::new(source(), rate);
                    let mut blocks = Resampler::new(source(), rate);
                    let mut chunk = Vec::new();
                    // Перемотка при непустом выходном блоке не оставляет старых сэмплов.
                    blocks.read_into(&mut chunk, 7, Eq::read_into);
                    assert_eq!(chunk.len(), 7);
                    blocks.seek(Duration::ZERO).unwrap();
                    scalar.seek(Duration::ZERO).unwrap();
                    let mut count = 0;
                    for n in [1, 255, 513, CHUNK].into_iter().cycle() {
                        chunk.clear();
                        blocks.read_into(&mut chunk, n, Eq::read_into);
                        assert!(chunk.len() <= n);
                        for sample in &chunk {
                            assert_eq!(Some(sample.to_bits()), scalar.next().map(f32::to_bits));
                        }
                        count += chunk.len();
                        if chunk.len() < n { break; }
                    }
                    assert!(count > 0);
                    assert_eq!(scalar.next(), None);
                }
            }
        }
    }

    #[test]
    fn android_stereo_matches_rubato_bit_for_bit_including_seek_and_tail() {
        let rate = 48_000;
        let ratio = f64::from(rate) / 44_100.0;
        let reference = || {
            Async::new_sinc(
                ratio, 1.0, &SincInterpolationParameters::new(128, WindowFunction::BlackmanHarris2),
                256, 2, FixedAsync::Input,
            ).unwrap()
        };
        let mut seed = 1057_u32;
        // Асимметричные каналы, неполные блоки, точные границы и накопление
        // погрешности шага фазы на протяжении тысяч периодов.
        for frames in [0, 1, 63, 128, 255, 256, 257, 512, 76_001, 441_071] {
            let samples: Vec<_> = (0..frames * 2).map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed as i32) as f32 / i32::MAX as f32
            }).collect();
            let input = rodio::buffer::SamplesBuffer::new(
                rodio::ChannelCount::new(2).unwrap(), rodio::SampleRate::new(44_100).unwrap(), samples,
            );
            let mut actual = Resampler::new(input.clone(), rate);
            let mut expected = Resampler::new(input, rate);
            assert!(matches!(actual.sinc, Some(Sinc::Stereo(_))));
            let standard = reference();
            assert_eq!(actual.delay, standard.output_delay());
            expected.sinc = Some(Sinc::Standard(standard));
            if frames > 44_100 {
                for ms in [0, 151, 14, 0] {
                    let pos = Duration::from_millis(ms);
                    actual.seek(pos).unwrap();
                    expected.seek(pos).unwrap();
                    assert!(actual.by_ref().take(1701).map(f32::to_bits)
                        .eq(expected.by_ref().take(1701).map(f32::to_bits)));
                }
                actual.seek(Duration::ZERO).unwrap();
                expected.seek(Duration::ZERO).unwrap();
            }
            let mut n = 0;
            for expected_sample in expected {
                assert_eq!(actual.next().map(f32::to_bits), Some(expected_sample.to_bits()),
                    "кадров {frames}, сэмпл {n}");
                n += 1;
            }
            assert_eq!(actual.next(), None);
            assert_eq!(n, (frames * 48_000_usize).div_ceil(44_100) * 2);
        }
    }

    #[test]
    fn android_stereo_does_not_change_other_formats() {
        for (rate, out, channels) in [(44_100, 48_000, 1), (48_000, 44_100, 2), (96_000, 48_000, 2), (32_000, 48_000, 6)] {
            let (sinc, _) = Sinc::new(rate, out, channels);
            assert!(matches!(sinc, Sinc::Standard(_)));
        }
        let input = stereo_ramp();
        let same = Resampler::new(input.clone(), 44_100);
        assert!(same.sinc.is_none());
        assert!(same.map(f32::to_bits).eq(input.map(f32::to_bits)));
    }

    #[test]
    fn sinc_keeps_a_low_tone_and_rejects_one_above_the_new_nyquist() {
        let kept = play_sine(44_100, 48_000, 1000.0, 8_192);
        let (frames, _) = kept.as_chunks::<2>();
        let middle = &frames[frames.len() / 4..frames.len() * 3 / 4];
        let peak = middle.iter().fold(0.0f32, |peak, frame| peak.max(frame[0].abs()));
        let power = middle.iter().map(|frame| frame[0] * frame[0]).sum::<f32>() / middle.len() as f32;
        assert!((peak - 1.0).abs() < 0.02, "амплитуда 1 кГц: {peak}");
        assert!((power - 0.5).abs() < 0.02, "мощность 1 кГц: {power}");

        // 20 кГц не проходит в 32 кГц (Найквист 16 кГц). Линейный пересчёт оставлял бы громкий алиас.
        let rejected = play_sine(44_100, 32_000, 20_000.0, 8_192);
        let (frames, _) = rejected.as_chunks::<2>();
        let middle = &frames[frames.len() / 4..frames.len() * 3 / 4];
        let peak = middle.iter().fold(0.0f32, |peak, frame| peak.max(frame[0].abs()));
        assert!(peak < 0.01, "алиас 20 кГц: {peak}");
    }

    fn play_sine(input_rate: u32, output_rate: u32, freq: f32, frames: usize) -> Vec<f32> {
        let samples: Vec<f32> = (0..frames)
            .flat_map(|frame| {
                let value = (std::f32::consts::TAU * freq * frame as f32 / input_rate as f32).sin();
                [value, -value]
            })
            .collect();
        let source = rodio::buffer::SamplesBuffer::new(rodio::ChannelCount::new(2).unwrap(), rodio::SampleRate::new(input_rate).unwrap(), samples);
        Resampler::new(source, output_rate).collect()
    }

    #[test]
    fn resampling_a_finished_track_returns_and_seek_can_replay_it() {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let samples = rodio::buffer::SamplesBuffer::new(rodio::ChannelCount::new(1).unwrap(), rodio::SampleRate::new(48_000).unwrap(), vec![0.5f32; 16]);
            let mut src = rodio::source::UniformSourceIterator::new(
                Ahead::new(samples, 48_000), rodio::ChannelCount::new(1).unwrap(), rodio::SampleRate::new(48_000).unwrap(),
            );
            assert_eq!(src.by_ref().count(), 16);
            assert_eq!(src.next(), None);
            src.try_seek(Duration::ZERO).unwrap();
            tx.send(src.next()).unwrap();
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), Some(0.5));
    }
}
