//! Звуковой выход: поток cpal с микшером rodio, который замечает поломку потока.

use crate::config::log;
use rodio::cpal::traits::{DeviceTrait, StreamTrait};
use rodio::cpal::{self, FromSample, SampleFormat, SizedSample, StreamConfig, SupportedStreamConfig};
mod block;
use block::{mixer, Mixer, MixerSource};
use rodio::{ChannelCount, Player as Sink, SampleRate};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

/// Сколько последних сэмплов помнит [`Tap`]: окно анализатора пятна «Моей волны»
/// (`analyser.fftSize = 32` у оригинала).
pub const TAP_LEN: usize = 32;

/// Последние сэмплы, ушедшие в звуковую карту, сведённые в моно: по ним пятно «Моей волны»
/// откликается на музыку. У оригинала анализатор стоит в конце цепочки деки, после громкости
/// и кроссфейда (`gainNode → analyser → destination`), — здесь это выход микшера. Звуковой
/// поток пишет только атомики и только пока кто-то слушает.
pub struct Tap {
    on: AtomicBool,
    ring: [AtomicU32; TAP_LEN],
    pos: AtomicUsize,
    /// Сколько раз звуковой поток писал: не растёт — звук не идёт и в кольце старые сэмплы.
    writes: AtomicU32,
    rate: AtomicU32,
}

const fn new_tap() -> Tap {
    Tap {
        on: AtomicBool::new(false),
        ring: [const { AtomicU32::new(0) }; TAP_LEN],
        pos: AtomicUsize::new(0),
        writes: AtomicU32::new(0),
        rate: AtomicU32::new(44_100),
    }
}

pub static TAP: Tap = new_tap();

// Слушает только пятно на ПК, на Android его нет.
#[cfg_attr(target_os = "android", allow(dead_code))]
impl Tap {
    pub fn listen(&self, on: bool) {
        self.on.store(on, Ordering::Relaxed);
    }

    /// Счётчик записей, последние сэмплы от старых к новым и частота выхода.
    pub fn snapshot(&self) -> (u32, [f32; TAP_LEN], u32) {
        let pos = self.pos.load(Ordering::Relaxed);
        let samples = std::array::from_fn(|i| f32::from_bits(self.ring[(pos + i) % TAP_LEN].load(Ordering::Relaxed)));
        (self.writes.load(Ordering::Relaxed), samples, self.rate.load(Ordering::Relaxed))
    }
}

/// С этого модуля пик закругляется: −1 дБ. Ниже сэмпл идёт как есть, громкость записи не падает.
const PEAK_KNEE: f32 = 0.8912509;

/// Громкая запись уже сидит на полной шкале, а sinc на таких пиках даёт выброс выше 1.
/// Перевод в i16 (`s * 32768`) прижимает всё, что вышло за шкалу, к одному краю: на бочке
/// и шипящих это плоский срез. Здесь та же гладкая кривая, что у эквалайзера: в колене
/// производная равна единице, дальше кривая подходит к ±1 и до края не доходит.
fn hold_peak(sample: f32) -> f32 {
    let magnitude = sample.abs();
    if magnitude <= PEAK_KNEE {
        return sample;
    }
    let rise = (1.0 - PEAK_KNEE) * ((magnitude - PEAK_KNEE) / (1.0 - PEAK_KNEE)).tanh();
    (PEAK_KNEE + rise).copysign(sample)
}

#[cfg(not(target_os = "android"))]
/// Для пятна нужны только последние 32 кадра. Сводим их в моно после
/// ограничителя, до округления в формат устройства. Остальной звук сразу
/// пишем в буфер драйвера.
fn fill_tapped<T: SizedSample + FromSample<f32>>(
    data: &mut [T], mixer: &mut MixerSource, channels: usize, tail: &mut [f32], tap: &Tap,
) {
    let from = (data.len() / channels).saturating_sub(TAP_LEN) * channels;
    let (main, last) = data.split_at_mut(from);
    mixer.fill(main, |x| T::from_sample(hold_peak(x)));
    let tail = &mut tail[..last.len()];
    mixer.fill(tail, hold_peak);
    let mut pos = tap.pos.load(Ordering::Relaxed);
    for (dst, frame) in last.chunks_mut(channels).zip(tail.chunks(channels)) {
        let mut sum = 0.0;
        for (d, &s) in dst.iter_mut().zip(frame) {
            sum += s;
            *d = T::from_sample(s);
        }
        tap.ring[pos].store((sum / channels as f32).to_bits(), Ordering::Relaxed);
        pos = (pos + 1) % TAP_LEN;
    }
    tap.pos.store(pos, Ordering::Relaxed);
    tap.writes.fetch_add(1, Ordering::Relaxed);
}

// Падение AAudio должно разбудить движок, даже когда экран погас.
// Сообщение и переоткрытие устройства оставляем потоку управления.
#[derive(Default)]
struct OutputFault {
    error: OnceLock<cpal::Error>,
    wake: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl OutputFault {
    fn report(&self, error: cpal::Error) {
        // AAudio переживает опустошение буфера. ALSA может непрерывно присылать POLLERR.
        if error.kind() != cpal::ErrorKind::Xrun && self.error.set(error).is_ok() {
            if let Some(wake) = self.wake.get() {
                wake();
            }
        }
    }
}

pub struct Output {
    #[cfg(not(test))]
    _stream: cpal::Stream,
    #[cfg(test)]
    _stream: Option<cpal::Stream>,
    mixer: Mixer,
    sample_rate: u32,
    broken: Arc<OutputFault>,
}

/// Частота, на которой микширует само устройство. 0 — открывать так, как выбрал cpal.
static DEVICE_RATE: AtomicU32 = AtomicU32::new(0);

/// На Android cpal выбирает 44,1 кГц, потому что эта частота есть в списке. Файл тоже
/// 44,1 кГц, оконный sinc видит равные частоты и не работает, а микшер телефона
/// (обычно 48 кГц) пересчитывает поток своим быстрым ресемплером. Сюда кладётся
/// `AudioManager.PROPERTY_OUTPUT_SAMPLE_RATE`, и выход открывается на ней.
pub fn set_device_rate(rate: u32) {
    DEVICE_RATE.store(rate, Ordering::Relaxed);
}

impl Output {
    /// Поток с настройками устройства по умолчанию, а если не открылся, с любыми поддерживаемыми.
    /// Если задана [`set_device_rate`], сначала пробуем именно её: стерео i16, затем f32.
    pub fn open(dev: &cpal::Device) -> Result<Output, cpal::Error> {
        let wanted = DEVICE_RATE.load(Ordering::Relaxed);
        if wanted > 0 {
            match dev.supported_output_configs() {
                Ok(configs) => {
                    if let Some(config) = pick_output_config(configs, wanted) {
                        let (channels, format) = (config.channels(), config.sample_format());
                        match Output::open_with(dev, config) {
                            Ok(out) => {
                                log(format!("аудиовыход: {wanted} Гц, {channels} каналов, {format:?}"));
                                return Ok(out);
                            }
                            Err(e) => log(format!("аудиовыход: {wanted} Гц не открылся: {e}")),
                        }
                    } else {
                        log(format!("аудиовыход: {wanted} Гц нет среди поддерживаемых"));
                    }
                }
                Err(e) => log(format!("аудиовыход: не прочитать форматы: {e}")),
            }
        }
        let default = dev.default_output_config()
            .and_then(|config| Output::open_with(dev, config));
        default.or_else(|e| {
            dev.supported_output_configs()?
                .flat_map(fallback_formats)
                .find_map(|config| Output::open_with(dev, config).ok())
                .ok_or(e)
        })
    }

    pub fn open_with(dev: &cpal::Device, config: SupportedStreamConfig) -> Result<Output, cpal::Error> {
        let cfg = config.config();
        let sample_rate = cfg.sample_rate;
        let channels = ChannelCount::new(cfg.channels).ok_or(cpal::ErrorKind::InvalidInput)?;
        let rate = SampleRate::new(sample_rate).ok_or(cpal::ErrorKind::InvalidInput)?;
        let (mixer, out) = mixer(channels, rate);
        let broken = Arc::new(OutputFault::default());
        let stream = match config.sample_format() {
            SampleFormat::F32 => build::<f32>(dev, &cfg, out, &broken),
            SampleFormat::F64 => build::<f64>(dev, &cfg, out, &broken),
            SampleFormat::I8 => build::<i8>(dev, &cfg, out, &broken),
            SampleFormat::I16 => build::<i16>(dev, &cfg, out, &broken),
            SampleFormat::I32 => build::<i32>(dev, &cfg, out, &broken),
            SampleFormat::I64 => build::<i64>(dev, &cfg, out, &broken),
            SampleFormat::U8 => build::<u8>(dev, &cfg, out, &broken),
            SampleFormat::U16 => build::<u16>(dev, &cfg, out, &broken),
            SampleFormat::U32 => build::<u32>(dev, &cfg, out, &broken),
            SampleFormat::U64 => build::<u64>(dev, &cfg, out, &broken),
            _ => Err(cpal::ErrorKind::UnsupportedConfig.into()),
        }?;
        stream.play()?;
        TAP.rate.store(sample_rate, Ordering::Relaxed);
        #[cfg(test)]
        let stream = Some(stream);
        Ok(Output { _stream: stream, mixer, sample_rate, broken })
    }

    /// Микшер без звуковой карты. Тест сам решает, когда читать первые сэмплы.
    #[cfg(test)]
    pub(crate) fn for_test() -> (Self, impl Iterator<Item = f32>) {
        let sample_rate = 44100;
        let (mixer, mut stream) = mixer(ChannelCount::new(2).unwrap(), SampleRate::new(sample_rate).unwrap());
        let samples = std::iter::from_fn(move || {
            let mut sample = [0.0];
            stream.fill(&mut sample, |x| x);
            Some(sample[0])
        });
        (Self { _stream: None, mixer, sample_rate, broken: Arc::default() }, samples)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Новый Sink на этом выходе.
    pub fn sink(&self) -> Sink {
        self.mixer.sink()
    }

    pub(crate) fn on_broken(&self, wake: impl Fn() + Send + Sync + 'static) {
        let _ = self.broken.wake.set(Box::new(wake));
        // Поток стартует раньше подписки. Повторный сигнал безопасен, движок
        // проверяет только ошибку своего текущего устройства.
        if self.failure().is_some() {
            if let Some(wake) = self.broken.wake.get() {
                wake();
            }
        }
    }

    pub(crate) fn failure(&self) -> Option<&cpal::Error> {
        self.broken.error.get()
    }

    #[cfg(test)]
    pub(crate) fn fail_for_test(&self, error: cpal::ErrorKind) {
        self.broken.report(error.into());
    }
}

fn build<T: SizedSample + FromSample<f32>>(
    dev: &cpal::Device,
    cfg: &StreamConfig,
    mut mixer: MixerSource,
    broken: &Arc<OutputFault>,
) -> Result<cpal::Stream, cpal::Error> {
    let broken = broken.clone();
    #[cfg(not(target_os = "android"))]
    let channels = cfg.channels.max(1) as usize;
    // Запас на неполный последний кадр. Память выделяем до старта колбэка.
    #[cfg(not(target_os = "android"))]
    let mut tail = vec![0.0; (TAP_LEN + 1) * channels];
    dev.build_output_stream::<T, _, _>(
        *cfg,
        move |data, _| {
            #[cfg(not(target_os = "android"))]
            if TAP.on.load(Ordering::Relaxed) {
                return fill_tapped(data, &mut mixer, channels, &mut tail, &TAP);
            }
            mixer.fill(data, |x| T::from_sample(hold_peak(x)));
        },
        move |e| broken.report(e),
        None,
    )
}

/// Стерео важнее моно. На телефоне i16 важнее f32: дробный формат часть аппаратов
/// проводит через свой лимитер, и громкость скачет на пиках.
fn pick_output_config(
    configs: impl IntoIterator<Item = cpal::SupportedStreamConfigRange>,
    rate: u32,
) -> Option<SupportedStreamConfig> {
    let mut best: Option<(u8, SupportedStreamConfig)> = None;
    for config in configs {
        if config.min_sample_rate() > rate || rate > config.max_sample_rate() {
            continue;
        }
        let rank = match (config.channels() >= 2, config.sample_format()) {
            (true, SampleFormat::I16) => 0,
            (true, SampleFormat::F32) => 1,
            (false, SampleFormat::I16) => 2,
            (false, SampleFormat::F32) => 3,
            (true, _) => 4,
            (false, _) => 5,
        };
        if best.as_ref().is_none_or(|(best_rank, _)| rank < *best_rank) {
            best = Some((rank, config.with_sample_rate(rate)));
        }
    }
    best.map(|(_, config)| config)
}

/// Максимум, распространённые частоты и минимум, без повторов на границах.
fn fallback_formats(config: cpal::SupportedStreamConfigRange) -> impl Iterator<Item = SupportedStreamConfig> {
    let min = config.min_sample_rate();
    let max = config.max_sample_rate();
    let cd = 44_100;
    let studio = 48_000;
    [
        Some(max),
        (min < cd && cd < max).then_some(cd),
        (min < studio && studio < max).then_some(studio),
        (min != max).then_some(min),
    ].into_iter().flatten().map(move |rate| config.with_sample_rate(rate))
}

#[cfg(all(test, not(target_os = "android")))]
#[test]
fn tapped_output_matches_rodio_and_preserves_partial_frames() {
    use rodio::{buffer::SamplesBuffer, cpal::Sample, mixer as reference};

    for width in [1, 2, 6] {
        let channels = ChannelCount::new(width).unwrap();
        let rate = SampleRate::new(48_000).unwrap();
        let (input, mut stream) = mixer(channels, rate);
        let (old_input, mut old) = reference::mixer(channels, rate);
        let active = [input.sink(), Sink::connect_new(&old_input)];
        let data = (0..4096).map(|i| (i % 211) as f32 * 0.012 - 1.2).collect::<Vec<_>>();
        let source = SamplesBuffer::new(channels, rate, data);
        for sink in &active { sink.append(source.clone()); }

        let width = usize::from(width);
        let tap = new_tap();
        let mut tail = vec![0.0; (TAP_LEN + 1) * width];
        let mut history = [0.0_f32; TAP_LEN];
        for (i, n) in [0, 1, 11, 64, 193, 517, 4096, 384].into_iter().enumerate() {
            let mut out = vec![0_i16; n];
            fill_tapped(&mut out, &mut stream, width, &mut tail, &tap);
            let pcm = (0..n).map(|_| hold_peak(old.next().unwrap_or(0.0))).collect::<Vec<_>>();
            assert!(out.iter().copied().eq(pcm.iter().copied().map(i16::from_sample)));
            for frame in pcm.chunks(width) {
                history.rotate_left(1);
                history[TAP_LEN - 1] = frame.iter().fold(0.0, |sum, s| sum + s) / width as f32;
            }
            let (writes, samples, _) = tap.snapshot();
            assert_eq!(writes, i as u32 + 1);
            assert_eq!(samples.map(f32::to_bits), history.map(f32::to_bits));
        }
    }
}

#[cfg(test)]
#[test]
fn output_rate_fallback_keeps_cd_rate_and_lower_bound() {
    let rates = |min, max| {
        let range = cpal::SupportedStreamConfigRange::new(2, min, max,
            cpal::SupportedBufferSize::Unknown, SampleFormat::F32);
        fallback_formats(range).map(|cfg| cfg.sample_rate()).collect::<Vec<_>>()
    };
    assert_eq!(rates(32_000, 192_000), [192_000, 44_100, 48_000, 32_000]);
    assert_eq!(rates(44_100, 48_000), [48_000, 44_100]);
    assert_eq!(rates(48_000, 48_000), [48_000]);
}

#[cfg(test)]
#[test]
fn device_rate_is_stereo_i16_not_the_cd_rate_cpal_would_pick() {
    let rate = |channels, hz, format| {
        cpal::SupportedStreamConfigRange::new(
            channels,
            hz,
            hz,
            cpal::SupportedBufferSize::Unknown,
            format,
        )
    };
    // Так cpal на Android перечисляет выход: каждая частота отдельно, i16 и f32, моно и стерео.
    let configs = [44_100, 48_000].into_iter().flat_map(|hz| {
        [SampleFormat::I16, SampleFormat::F32].into_iter().flat_map(move |format| {
            [rate(1, hz, format), rate(2, hz, format)]
        })
    });
    let picked = pick_output_config(configs, 48_000).expect("48 кГц есть");
    assert_eq!(picked.sample_rate(), 48_000);
    assert_eq!(picked.channels(), 2);
    assert_eq!(picked.sample_format(), SampleFormat::I16);

    let only_cd = [rate(2, 44_100, SampleFormat::F32)];
    assert!(pick_output_config(only_cd, 48_000).is_none());
}

#[cfg(test)]
#[test]
fn peak_hold_rounds_overs_instead_of_sitting_on_the_i16_rail() {
    assert_eq!(hold_peak(0.5), 0.5);
    assert_eq!(hold_peak(-0.5), -0.5);
    assert_eq!(hold_peak(PEAK_KNEE), PEAK_KNEE);
    let full = hold_peak(1.0);
    let over = hold_peak(1.2);
    assert!(full < 1.0 && over < 1.0 && over > full, "{full} {over}");
    // Жёсткий срез дал бы 32767 и на 1,0, и на выбросе. Закругление оставляет разницу.
    let sample = |s: f32| (hold_peak(s) * 32768.0) as i16;
    assert!(sample(1.0) < sample(1.2));
    assert_eq!(sample(-1.2), -sample(1.2));
}

/// Сколько потоков воспроизведения PipeWire держит за этим процессом.
#[cfg(test)]
pub(crate) fn our_playback_streams() -> Option<usize> {
    let out = std::process::Command::new("pw-dump").output().ok()?;
    let nodes: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let pid = std::process::id().to_string();
    Some(nodes.as_array()?.iter().filter(|node| {
        let props = &node["info"]["props"];
        props["application.process.id"].as_str() == Some(pid.as_str())
            || props["application.process.id"].as_u64() == Some(std::process::id() as u64)
    }).count())
}

#[cfg(test)]
#[test]
fn dropping_the_output_releases_the_device() {
    use rodio::cpal::traits::HostTrait;
    let Some(dev) = cpal::default_host().default_output_device() else { return };
    let Some(before) = our_playback_streams() else { return };
    let Ok(out) = Output::open(&dev) else { return };
    std::thread::sleep(std::time::Duration::from_millis(400));
    let during = our_playback_streams().expect("pw-dump");
    drop(out);
    std::thread::sleep(std::time::Duration::from_millis(400));
    let after = our_playback_streams().expect("pw-dump");
    assert!(during > before, "выход не открылся: было {before}, стало {during}");
    assert_eq!(after, before, "после закрытия поток PipeWire остался: {after}");
}
