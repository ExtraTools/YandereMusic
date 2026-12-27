//! Эквалайзер из «Настроек звука»: предусиление и 10 пиковых фильтров ±12 дБ.

use rodio::source::SeekError;
use rodio::Source;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

const CHECK_INTERVAL: u32 = 2048;

pub const FREQS: [f32; 10] = [60.0, 170.0, 310.0, 600.0, 1000.0, 3000.0, 6000.0, 12000.0, 14000.0, 16000.0];

/// Пресеты в порядке выпадающего списка. Первый — «Своя настройка».
pub const PRESETS: [(&str, [f32; 10]); 19] = [
    ("Своя настройка", [0.0; 10]),
    ("По умолчанию", [0.0; 10]),
    ("Классическая музыка", [-0.5, -0.5, -0.5, -0.5, -0.5, -0.5, -3.5, -3.5, -3.5, -4.5]),
    ("Клубная музыка", [-0.5, -0.5, 4.0, 2.5, 2.5, 2.5, 1.5, -0.5, -0.5, -0.5]),
    ("Танцевальная музыка", [4.5, 3.5, 1.0, -0.5, -0.5, -2.5, -3.5, -3.5, -0.5, -0.5]),
    ("Усиление НЧ", [4.0, 4.5, 4.5, 2.5, 0.5, -2.0, -4.0, -5.0, -5.5, -5.5]),
    ("Усиление НЧ и ВЧ", [3.5, 2.5, -0.5, -3.5, -2.0, 0.5, 4.0, 5.5, 6.0, 6.0]),
    ("Усиление ВЧ", [-4.5, -4.5, -4.5, -2.0, 1.0, 5.5, 8.0, 8.0, 8.0, 8.0]),
    ("Колонки ноутбука", [2.0, 5.5, 2.5, -1.5, -1.0, 0.5, 2.0, 4.5, 6.0, 7.0]),
    ("Большой зал", [5.0, 5.0, 2.5, 2.5, -0.5, -2.0, -2.0, -2.0, -0.5, -0.5]),
    ("Концерт", [-2.0, -0.5, 2.0, 2.5, 2.5, 2.5, 2.0, 1.0, 1.0, 1.0]),
    ("Вечеринка", [3.5, 3.5, -0.5, -0.5, -0.5, -0.5, -0.5, -0.5, 3.5, 3.5]),
    ("Поп", [-0.5, 2.0, 3.5, 4.0, 2.5, -0.5, -1.0, -1.0, -0.5, -0.5]),
    ("Регги", [-0.5, -0.5, -0.5, -2.5, -0.5, 3.0, 3.0, -0.5, -0.5, -0.5]),
    ("Рок", [4.0, 2.0, -2.5, -4.0, -1.5, 2.0, 4.0, 5.5, 5.5, 5.5]),
    ("Ска", [-1.0, -2.0, -2.0, -0.5, 2.0, 2.5, 4.0, 4.5, 5.5, 4.5]),
    ("Мягкое звучание", [2.0, 0.5, -0.5, -1.0, -0.5, 2.0, 4.0, 4.5, 5.5, 6.0]),
    ("Софт-рок", [2.0, 2.0, 1.0, -0.5, -2.0, -2.5, -1.5, -0.5, 1.0, 4.0]),
    ("Техно", [4.0, 2.5, -0.5, -2.5, -2.0, -0.5, 4.0, 4.5, 4.5, 4.0]),
];

/// Настройки, общие для UI и аудиопотока.
pub struct EqParams {
    on: AtomicBool,
    preamp: AtomicU32,
    gains: [AtomicU32; 10],
    version: AtomicU64,
}

impl Default for EqParams {
    fn default() -> Self {
        EqParams {
            on: AtomicBool::new(false),
            preamp: AtomicU32::new(1.0f32.to_bits()),
            gains: Default::default(),
            version: AtomicU64::new(1),
        }
    }
}

impl EqParams {
    /// `preamp` — множитель громкости 0,5…1,5, `gains` — дБ по полосам.
    pub fn set(&self, on: bool, preamp: f32, gains: &[f32; 10]) {
        self.on.store(on, Ordering::Relaxed);
        self.preamp.store(preamp.to_bits(), Ordering::Relaxed);
        for (a, g) in self.gains.iter().zip(gains) {
            a.store(g.to_bits(), Ordering::Relaxed);
        }
        self.version.fetch_add(1, Ordering::Release);
    }
}

#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Biquad {
    #[inline]
    fn process(self, y: f32, s: &mut [f32; 4]) -> f32 {
        let out = self.b0 * y + self.b1 * s[0] + self.b2 * s[1] - self.a1 * s[2] - self.a2 * s[3];
        s[1] = s[0];
        s[0] = y;
        s[3] = s[2];
        s[2] = out;
        out
    }

    /// Пиковый фильтр по RBJ Audio EQ Cookbook, добротность 1,4 — примерно октава.
    fn peaking(freq: f32, gain_db: f32, rate: f32) -> Biquad {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = 2.0 * std::f32::consts::PI * (freq.min(rate * 0.45)) / rate;
        let alpha = w0.sin() / (2.0 * 1.4);
        let cos = w0.cos();
        let a0 = 1.0 + alpha / a;
        Biquad {
            b0: (1.0 + alpha * a) / a0,
            b1: -2.0 * cos / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha / a) / a0,
        }
    }
}

/// До этого уровня сэмпл не трогаем. Выше мягкая кривая сходится к ±1.
const LIMIT_KNEE: f32 = 0.9;

/// Мягкий порог вместо жёсткого среза. До колена сигнал тот же, дальше производная
/// в колене равна единице и кривая подходит к ±1, без плоской площадки на пике.
fn soft_limit(sample: f32) -> f32 {
    let magnitude = sample.abs();
    if magnitude <= LIMIT_KNEE {
        return sample;
    }
    let rise = (1.0 - LIMIT_KNEE) * ((magnitude - LIMIT_KNEE) / (1.0 - LIMIT_KNEE)).tanh();
    (LIMIT_KNEE + rise).copysign(sample)
}

/// Предусиление меняется, как у оригинала: каждое применение настроек эквалайзера —
/// `preamp.gain.linearRampToValueAtTime(e, currentTime + .3)`. Такая рампа Web Audio идёт не от
/// текущего момента, а от предыдущего события: после паузы в правках громкость почти сразу
/// оказывается у нового значения, а частые правки (ползунок тянут) догоняет с отставанием 0,3 с.
struct Ramp {
    /// Предыдущее событие: кадр и значение. Без кадра — событие было до этого трека, давно.
    from: (Option<u64>, f32),
    /// Запланированные события: кадр, к которому значение должно дойти, и само значение.
    to: VecDeque<(u64, f32)>,
}

impl Ramp {
    fn new(value: f32) -> Ramp {
        Ramp { from: (None, value), to: VecDeque::new() }
    }

    fn at(&mut self, frame: u64) -> f32 {
        while let Some(&(t, v)) = self.to.front() {
            if t > frame {
                break;
            }
            self.from = (Some(t), v);
            self.to.pop_front();
        }
        match (self.from, self.to.front()) {
            (_, None) => self.from.1,
            // Предыдущее событие было давно: значение сразу новое.
            ((None, _), Some(&(_, v1))) => v1,
            ((Some(t0), v0), Some(&(t1, v1))) => v0 + (v1 - v0) * (frame - t0) as f32 / (t1 - t0) as f32,
        }
    }
}

/// Одна полоса: усиление в децибелах едет той же рампой 0,3 с, что и предусиление.
/// Коэффициенты считаются заново от текущего значения рампы, а не подменяются скачком.
struct Band {
    gain: Ramp,
    filter: Biquad,
    built: f32,
}

impl Band {
    fn new() -> Band {
        Band {
            gain: Ramp::new(0.0),
            filter: Biquad { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 },
            built: 0.0,
        }
    }
}

pub struct Eq<S> {
    inner: S,
    params: Arc<EqParams>,
    version: u64,
    on: bool,
    preamp: Ramp,
    /// Кадров с начала трека: часы для рамп, перемотка их не двигает.
    frame: u64,
    bands: [Band; 10],
    /// Состояние фильтров: [канал][полоса] = (x1, x2, y1, y2).
    state: Vec<[[f32; 4]; 10]>,
    channels: usize,
    ch: usize,
    count: u32,
}

impl<S: Source<Item = f32>> Eq<S> {
    pub fn new(inner: S, params: Arc<EqParams>) -> Self {
        let mut eq = Eq {
            channels: usize::from(inner.channels().get()),
            inner,
            version: params.version.load(Ordering::Acquire),
            on: params.on.load(Ordering::Relaxed),
            preamp: Ramp::new(f32::from_bits(params.preamp.load(Ordering::Relaxed))),
            params,
            frame: 0,
            bands: std::array::from_fn(|_| Band::new()),
            state: Vec::new(),
            ch: 0,
            count: 0,
        };
        // Запоминаем начальные уровни для плавного включения на любом кадре.
        // До первого включения не нужны ни коэффициенты, ни история фильтров.
        for (band, gain) in eq.bands.iter_mut().zip(&eq.params.gains) {
            band.built = f32::from_bits(gain.load(Ordering::Relaxed));
            band.gain.from = (Some(0), band.built);
        }
        if eq.on {
            eq.prepare_filters();
        }
        eq
    }

    fn rate(&self) -> f32 {
        self.inner.sample_rate().get().max(8000) as f32
    }

    fn refresh(&mut self) {
        let v = self.params.version.load(Ordering::Acquire);
        if v == self.version {
            return;
        }
        self.version = v;
        self.on = self.params.on.load(Ordering::Relaxed);
        self.channels = usize::from(self.inner.channels().get());
        // Оригинал применяет настройки, только пока эквалайзер включён.
        if !self.on {
            return;
        }
        self.prepare_filters();
        let rate = self.rate();
        let at = self.frame + (0.3 * rate) as u64;
        let preamp = f32::from_bits(self.params.preamp.load(Ordering::Relaxed));
        self.preamp.to.push_back((at, preamp));
        for (i, band) in self.bands.iter_mut().enumerate() {
            let gain = f32::from_bits(self.params.gains[i].load(Ordering::Relaxed));
            band.gain.to.push_back((at, gain));
        }
    }

    fn prepare_filters(&mut self) {
        if self.state.is_empty() {
            let rate = self.rate();
            for (band, freq) in self.bands.iter_mut().zip(FREQS) {
                band.filter = Biquad::peaking(freq, band.built, rate);
            }
        }
        if self.state.len() != self.channels {
            self.state = vec![[[0.0; 4]; 10]; self.channels];
        }
    }

    fn update_bands(&mut self) {
        let rate = self.rate();
        for (i, band) in self.bands.iter_mut().enumerate() {
            let gain = band.gain.at(self.frame);
            if (gain - band.built).abs() < 1e-3 {
                continue;
            }
            band.filter = Biquad::peaking(FREQS[i], gain, rate);
            band.built = gain;
        }
    }

    fn apply(&mut self, x: f32) -> f32 {
        self.count += 1;
        if self.count >= CHECK_INTERVAL && self.ch == 0 {
            self.count = 0;
            self.refresh();
        }
        let ch = self.ch;
        self.ch = if ch + 1 == self.channels { 0 } else { ch + 1 };
        if ch == 0 {
            self.frame += 1;
        }
        if !self.on {
            return x;
        }
        // Рампы всех полос и предусиления получают одну и ту же метку кадра.
        if ch == 0 && !self.preamp.to.is_empty() {
            self.update_bands();
        }
        let mut y = x * self.preamp.at(self.frame);
        let st = &mut self.state[ch];
        for (i, band) in self.bands.iter().enumerate() {
            y = band.filter.process(y, &mut st[i]);
        }
        soft_limit(y)
    }

    // Вне рампы у каналов общие коэффициенты и независимая история.
    // Считаем их рядом, сохраняя порядок умножений и сложений в каждом.
    fn stereo(&mut self, samples: &mut [f32]) {
        let [left, right] = self.state.as_mut_slice() else { unreachable!() };
        let gain = self.preamp.from.1;
        for frame in samples.as_chunks_mut::<2>().0 {
            let [mut l, mut r] = frame.map(|v| v * gain);
            for (i, band) in self.bands.iter().enumerate() {
                l = band.filter.process(l, &mut left[i]);
                r = band.filter.process(r, &mut right[i]);
            }
            *frame = [soft_limit(l), soft_limit(r)];
        }
    }

    fn apply_block(&mut self, mut samples: &mut [f32]) {
        while !samples.is_empty() {
            if !self.on && self.count < CHECK_INTERVAL - 1 {
                // До ближайшей проверки настроек данные уже готовы. Продвигаем
                // часы целым блоком, не читая и не перезаписывая сами сэмплы.
                let n = samples.len().min((CHECK_INTERVAL - 1 - self.count) as usize);
                let end = self.ch + n;
                self.frame += (end.div_ceil(self.channels) - usize::from(self.ch != 0)) as u64;
                self.ch = end % self.channels;
                self.count += n as u32;
                samples = &mut samples[n..];
            } else if self.on && self.channels == 2 && self.ch == 0 && self.preamp.to.is_empty()
                && self.count < CHECK_INTERVAL - 2 && samples.len() >= 2 {
                let n = samples.len().min((CHECK_INTERVAL - 1 - self.count) as usize) & !1;
                self.stereo(&mut samples[..n]);
                self.frame += (n / 2) as u64;
                self.count += n as u32;
                samples = &mut samples[n..];
            } else {
                // Настройки по-прежнему меняются только перед первым каналом кадра.
                samples[0] = self.apply(samples[0]);
                samples = &mut samples[1..];
            }
        }
    }
}

impl Eq<super::decode::Decoded> {
    pub(crate) fn read_into(&mut self, out: &mut Vec<f32>, count: usize) {
        let start = out.len();
        self.inner.read_into(out, count);
        self.apply_block(&mut out[start..]);
    }
}

impl<S: Source<Item = f32>> Iterator for Eq<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let x = self.inner.next()?;
        Some(self.apply(x))
    }
}

impl<S: Source<Item = f32>> Source for Eq<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.state.fill([[0.0; 4]; 10]);
        self.ch = 0;
        self.inner.try_seek(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Те же правки, что в OfflineAudioContext Chromium с `linearRampToValueAtTime(v, currentTime + .3)`
    /// (кадр — миллисекунда); ожидаемые значения сняты с него.
    #[test]
    fn preamp_ramp_matches_web_audio() {
        let mut r = Ramp { from: (Some(300), 0.5), to: VecDeque::new() };
        let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
        // Правка через 0,7 с после конца прошлой рампы: сразу 70% пути.
        r.to.push_back((1300, 1.5));
        for (t, v) in [(1000, 1.2), (1100, 1.3), (1300, 1.5), (1990, 1.5)] {
            assert!(close(r.at(t), v), "{t}");
        }
        r.to.push_back((2300, 1.0));
        for (t, v) in [(2000, 1.15), (2150, 1.075), (2300, 1.0)] {
            assert!(close(r.at(t), v), "{t}");
        }
        // Ползунок тянут: правка каждые 20 мс, значение идёт за ними с отставанием 0,3 с.
        for k in 0..10u64 {
            r.to.push_back((3300 + 20 * k, 0.5 + 0.05 * k as f32));
            if k == 0 {
                assert!(close(r.at(3000), 0.65));
            }
        }
        for (t, v) in [(3100, 0.6), (3200, 0.55), (3300, 0.5), (3400, 0.75), (3500, 0.95)] {
            assert!(close(r.at(t), v), "{t}");
        }
        assert!(r.to.is_empty());
    }

    #[test]
    fn new_track_starts_at_current_preamp() {
        let params = Arc::new(EqParams::default());
        params.set(true, 0.5, &[0.0; 10]);
        let src = rodio::source::SineWave::new(440.0).take_duration(Duration::from_millis(50));
        let mut eq = Eq::new(src, params);
        assert_eq!(eq.preamp.at(eq.frame), 0.5);
        assert!(eq.preamp.to.is_empty());
        let _ = eq.next();
    }

    #[test]
    fn soft_limit_leaves_the_knee_and_rounds_what_would_have_been_cut() {
        assert_eq!(soft_limit(0.25), 0.25);
        assert_eq!(soft_limit(-0.9), -0.9);
        let rounded = soft_limit(1.2);
        assert!(rounded > LIMIT_KNEE && rounded < 1.0, "{rounded}");
        assert!(soft_limit(-1.2) > -1.0 && soft_limit(-1.2) < -LIMIT_KNEE);
        assert!(soft_limit(6.0) <= 1.0);
        assert!(soft_limit(-6.0) >= -1.0);
    }

    #[test]
    fn disabled_eq_does_not_limit() {
        let params = Arc::new(EqParams::default());
        params.set(false, 1.5, &[12.0; 10]);
        let src = rodio::buffer::SamplesBuffer::new(rodio::ChannelCount::new(1).unwrap(), rodio::SampleRate::new(44_100).unwrap(), vec![1.2, -1.2]);
        let mut eq = Eq::new(src, params);
        assert_eq!(eq.next(), Some(1.2));
        assert_eq!(eq.next(), Some(-1.2));
        assert!(eq.state.is_empty());
    }

    #[test]
    fn blocks_match_sample_clock_and_switches_at_frame_boundaries() {
        for channels in [1, 2, 6] {
            let params = Arc::new(EqParams::default());
            params.set(false, 1.25, &PRESETS[14].1);
            let data: Vec<f32> = (0..196_608).map(|i| ((i * 73 % 997) as f32 - 498.0) / 400.0).collect();
            let input = rodio::buffer::SamplesBuffer::new(
                rodio::ChannelCount::new(channels).unwrap(), rodio::SampleRate::new(44_100).unwrap(), data.clone(),
            );
            let mut reference = Eq::new(input.clone(), params.clone());
            let mut blocks = Eq::new(input, params.clone());
            let mut at = 0;
            // Намеренно обрываем порции внутри кадра и на границе проверки настроек.
            for (end, enabled, preset) in [
                (2047, false, 14), (2048, true, 14), (4097, true, 4), (37_000, false, 4),
                (65_535, true, 9), (125_107, true, 5), (140_010, false, 5), (196_608, true, 14),
            ] {
                params.set(enabled, if enabled { 0.8 } else { 1.25 }, &PRESETS[preset].1);
                for block in data[at..end].chunks(517) {
                    let mut got = block.to_vec();
                    blocks.apply_block(&mut got);
                    for x in got {
                        assert_eq!(x.to_bits(), reference.next().unwrap().to_bits(), "каналов {channels}, отсчёт {at}");
                        at += 1;
                    }
                    assert_eq!((blocks.frame, blocks.ch, blocks.count), (reference.frame, reference.ch, reference.count));
                    assert_eq!(blocks.on, reference.on);
                }
                if end == 2047 {
                    assert!(blocks.state.is_empty());
                }
                assert_eq!(blocks.state, reference.state);
            }
            assert!(blocks.on);
            assert_eq!(blocks.state.len(), usize::from(channels));
            assert!(reference.next().is_none());
        }
    }

    #[test]
    fn enabled_eq_rounds_a_peak_instead_of_flattening_it() {
        let params = Arc::new(EqParams::default());
        params.set(true, 1.5, &[0.0; 10]);
        let rate = 44_100u32;
        let samples: Vec<f32> = (0..rate).map(|n| (std::f32::consts::TAU * 440.0 * n as f32 / rate as f32).sin()).collect();
        let src = rodio::buffer::SamplesBuffer::new(rodio::ChannelCount::new(1).unwrap(), rodio::SampleRate::new(rate).unwrap(), samples);
        let played: Vec<f32> = Eq::new(src, params).take(rate as usize).collect();
        let peak = played.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        // Жёсткий срез дал бы ровно 1. Мягкий порог остаётся ниже полной шкалы.
        assert!(peak > 0.99 && peak < 1.0, "{peak}");
    }

    #[test]
    fn band_gain_follows_the_preamp_ramp() {
        let params = Arc::new(EqParams::default());
        params.set(true, 1.0, &[0.0; 10]);
        let rate = 44_100u32;
        let samples: Vec<f32> = (0..rate * 2)
            .map(|n| 0.05 * (std::f32::consts::TAU * 1000.0 * n as f32 / rate as f32).sin())
            .collect();
        let mut eq = Eq::new(rodio::buffer::SamplesBuffer::new(rodio::ChannelCount::new(1).unwrap(), rodio::SampleRate::new(rate).unwrap(), samples), params.clone());
        for _ in 0..rate / 10 {
            eq.next();
        }
        let quiet = peak_of(&mut eq, 200);
        let mut gains = [0.0; 10];
        gains[4] = 12.0;
        params.set(true, 1.0, &gains);
        // Настройки подхватываются раз в 2048 сэмплов, затем полоса только начинает рампу.
        for _ in 0..2048 {
            eq.next();
        }
        let early = peak_of(&mut eq, 100);
        for _ in 0..rate * 4 / 10 {
            eq.next();
        }
        let late = peak_of(&mut eq, 200);
        assert!(early < quiet * 1.8, "рано {early}, было {quiet}");
        assert!(late > quiet * 3.0, "после рампы {late}, было {quiet}");
    }

    fn peak_of(eq: &mut impl Iterator<Item = f32>, n: usize) -> f32 {
        (0..n).filter_map(|_| eq.next()).fold(0.0, |peak, sample| peak.max(sample.abs()))
    }
}
