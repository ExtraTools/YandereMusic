//! Декодер трека на symphonia: MP3, AAC и FLAC, в том числе внутри MP4.
//!
//! Декодер rodio не открывает MP4 (паника «Seek errors should not occur during
//! initialization»): поток с перемоткой symphonia открывает, только зная длину файла, а rodio
//! её не передаёт. Lossless Яндекс отдаёт только как `flac-mp4`, поэтому свой декодер. Сэмплы
//! идут в f32 как есть: в 16 битах, как у rodio, lossless в 24 бита терял бы младшие биты ещё до
//! эквалайзера.

use rodio::source::SeekError;
use rodio::Source;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use symphonia::core::codecs::audio::well_known::{CODEC_ID_AAC, CODEC_ID_FLAC, CODEC_ID_MP3};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::units::{Time, Timestamp};

/// Сколько битых пакетов подряд пропустить, прежде чем считать трек оборвавшимся (как у rodio).
const MAX_DECODE_RETRIES: usize = 3;

// Для готового MP4 таблица фрагментов может находиться после звука.
// Сетевой поток до окончания загрузки не перематываем в конец при открытии.
// Исключение — быстрый поиск в MP3 с известной длиной.
#[derive(Clone, Copy)]
enum Probe {
    Complete,
    Streaming,
    Mp3,
}

struct Input<R> {
    inner: R,
    length: Option<u64>,
    seekable: Arc<AtomicBool>,
}

impl<R: Read> Read for Input<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl<R: Seek> Seek for Input<R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

impl<R: Read + Seek + Send + Sync> MediaSource for Input<R> {
    fn is_seekable(&self) -> bool {
        self.seekable.load(Ordering::Relaxed)
    }

    fn byte_len(&self) -> Option<u64> {
        self.length
    }
}

/// Параметры декодированной дорожки до эквалайзера и ресемплинга.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignalInfo {
    pub codec: &'static str,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: Option<u32>,
    /// Среднее по размеру всего файла, включая контейнер и метаданные.
    pub estimated_kbps: Option<u32>,
}

impl SignalInfo {
    /// Для локальных файлов расширение может обозначать контейнер, а не кодек.
    pub(crate) fn quality(&self, fallback: &str) -> String {
        match (self.codec, self.estimated_kbps) {
            ("", _) => fallback.to_owned(),
            ("FLAC", _) => format!("FLAC · {} кГц", self.sample_rate as f32 / 1000.),
            (codec, Some(kbps)) => format!("{codec} ≈{kbps} кбит/с"),
            (codec, _) => codec.to_owned(),
        }
    }
}

pub struct Decoded {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    channels: rodio::ChannelCount,
    rate: rodio::SampleRate,
    buffer: Vec<f32>,
    at: usize,
    total: Option<Duration>,
    seek_mode: SeekMode,
}

impl Decoded {
    /// Готовая запись с доступом к концу файла. Для растущего файла нужен open_buffer.
    pub fn open<R: Read + Seek + Send + Sync + 'static>(inner: R) -> Result<Decoded, String> {
        Self::open_stream(inner, false)
    }

    pub(crate) fn open_stream<R: Read + Seek + Send + Sync + 'static>(inner: R, expect_flac: bool) -> Result<Decoded, String> {
        Self::open_sized(inner, expect_flac, None, Probe::Complete)
    }

    pub(crate) fn open_buffer(buf: &Arc<super::stream::Buf>, expect_flac: bool, mp3: bool) -> Result<Self, String> {
        let length = buf.length();
        let probe = if buf.done() {
            if buf.error().is_none() { Probe::Complete } else { Probe::Streaming }
        } else if mp3 && length.is_some() {
            Probe::Mp3
        } else {
            Probe::Streaming
        };
        Self::open_sized(buf.reader(), expect_flac, length, probe)
    }

    fn open_sized<R: Read + Seek + Send + Sync + 'static>(
        inner: R, expect_flac: bool, length: Option<u64>, probe: Probe,
    ) -> Result<Self, String> {
        let seekable = Arc::new(AtomicBool::new(!matches!(probe, Probe::Streaming)));
        let input = Input { inner, length, seekable: seekable.clone() };
        let mss = MediaSourceStream::new(Box::new(input), Default::default());
        let format = symphonia::default::get_probe()
            .probe(&Hint::new(), mss, FormatOptions::default(), MetadataOptions::default())
            .map_err(|e| format!("формат: {e}"))?;
        seekable.store(true, Ordering::Relaxed);
        let (track, params) = format.tracks().iter().find_map(|track| {
            Some((track, track.codec_params.as_ref()?.audio()?))
        }).ok_or("нет звуковой дорожки")?;
        if expect_flac && params.codec != CODEC_ID_FLAC {
            return Err("вместо FLAC получен другой кодек".into());
        }
        let total = track.time_base.zip(track.duration)
            .and_then(|(base, duration)| base.calc_duration(duration))
            .and_then(|time| Duration::try_from_secs_f64(time.as_secs_f64()).ok());
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(|e| format!("кодек: {e}"))?;
        // Для сетевого MP3 Accurate линейно перебирает пакеты с начала файла.
        let seek_mode = if matches!(probe, Probe::Mp3) && length.is_some() && total.is_some()
            && params.codec == CODEC_ID_MP3 {
            SeekMode::Coarse
        } else {
            SeekMode::Accurate
        };
        let track = track.id;
        // Действительные параметры появятся после первого непустого пакета.
        let mut d = Decoded {
            format, decoder, track, channels: rodio::ChannelCount::MIN, rate: rodio::SampleRate::MIN,
            buffer: Vec::new(), at: 0, total, seek_mode,
        };
        if !d.decode_next() {
            return Err("в треке нет звука".into());
        }
        Ok(d)
    }

    pub(crate) fn signal_info(&self, bytes: Option<u64>) -> SignalInfo {
        let params = self.decoder.codec_params();
        let codec = match params.codec {
            CODEC_ID_FLAC => "FLAC",
            CODEC_ID_MP3 => "MP3",
            CODEC_ID_AAC => "AAC",
            _ => "",
        };
        let estimated_kbps = bytes.zip(self.total)
            .filter(|&(size, duration)| size != 0 && !duration.is_zero())
            .map(|(size, duration)| (size as f64 * 8. / duration.as_secs_f64() / 1000.).round() as u32)
            .filter(|&kbps| kbps > 0);
        SignalInfo {
            codec,
            sample_rate: self.rate.get(),
            channels: self.channels.get(),
            bits: params.bits_per_sample.filter(|&b| params.codec == CODEC_ID_FLAC && b > 0),
            estimated_kbps,
        }
    }

    pub(crate) fn is_mp3(&self) -> bool {
        self.decoder.codec_params().codec == CODEC_ID_MP3
    }

    /// Копируем готовые PCM-данные прямо из пакета Symphonia. Возврат
    /// неполной порции означает конец потока, как и у посэмплового итератора.
    pub(super) fn read_into(&mut self, out: &mut Vec<f32>, mut count: usize) {
        while count > 0 {
            if self.at >= self.buffer.len() && !self.decode_next() {
                break;
            }
            let n = count.min(self.buffer.len() - self.at);
            out.extend_from_slice(&self.buffer[self.at..self.at + n]);
            self.at += n;
            count -= n;
        }
    }

    /// Следующий пакет своей дорожки в буфер. `false` — трек кончился или оборвался.
    fn decode_next(&mut self) -> bool {
        let mut errors = 0;
        loop {
            let Ok(Some(packet)) = self.format.next_packet() else { return false };
            if packet.track_id != self.track {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    if decoded.samples_interleaved() == 0 { continue; }
                    let spec = decoded.spec();
                    let Some(rate) = rodio::SampleRate::new(spec.rate()) else { return false };
                    let Ok(channels) = rodio::ChannelCount::try_from(spec.channels().count() as u16) else { return false };
                    self.rate = rate;
                    self.channels = channels;
                    self.buffer.resize(decoded.samples_interleaved(), 0.);
                    decoded.copy_to_slice_interleaved(&mut self.buffer);
                    self.at = 0;
                    return true;
                }
                Err(Error::DecodeError(_)) if errors < MAX_DECODE_RETRIES => errors += 1,
                Err(_) => return false,
            }
        }
    }
}

impl Iterator for Decoded {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.at >= self.buffer.len() && !self.decode_next() {
            return None;
        }
        let x = *self.buffer.get(self.at)?;
        self.at += 1;
        Some(x)
    }
}

impl Source for Decoded {
    fn current_span_len(&self) -> Option<usize> {
        Some(self.buffer.len().saturating_sub(self.at).max(1))
    }

    fn channels(&self) -> rodio::ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let time = Time::try_from_secs_f64(pos.as_secs_f64())
            .ok_or(SeekError::NotSupported { underlying_source: "decode::Decoded" })?;
        let seeked = self
            .format
            .seek(self.seek_mode, SeekTo::Time { time, track_id: Some(self.track) })
            .map_err(|_| SeekError::NotSupported { underlying_source: "decode::Decoded" })?;
        self.decoder.reset();
        // Symphonia уже отбрасывает кадры до нуля при декодировании с gapless.
        let first = seeked.actual_ts.max(Timestamp::ZERO);
        let mut skip = seeked.required_ts.duration_from(first).map_or(0, |d| d.get());
        loop {
            if !self.decode_next() {
                self.buffer.clear();
                self.at = 0;
                return Ok(());
            }
            let frames = (self.buffer.len() / usize::from(self.channels.get())) as u64;
            if frames > skip {
                self.at = skip as usize * usize::from(self.channels.get());
                return Ok(());
            }
            skip -= frames;
        }
    }
}

#[cfg(test)]
#[test]
fn restarting_mp3_preserves_all_audible_frames() {
    let mp3 = include_bytes!("../../tests/fixtures/silence.mp3");
    let mut audio = Decoded::open(std::io::Cursor::new(&mp3[..])).unwrap();
    let samples = audio.by_ref().count();
    audio.try_seek(Duration::ZERO).unwrap();
    assert_eq!(audio.count(), samples);
}

#[cfg(test)]
#[test]
fn declared_flac_requires_a_flac_audio_track() {
    use std::io::Cursor;
    let mp3 = include_bytes!("../../tests/fixtures/silence.mp3");
    let flac = include_bytes!("../../tests/fixtures/native.flac");
    let mp4 = include_bytes!("../../tests/fixtures/flac24.m4a");
    assert!(Decoded::open_stream(Cursor::new(&mp4[..]), true).is_ok());
    assert!(Decoded::open_stream(Cursor::new(&mp3[..]), false).is_ok());
    assert!(Decoded::open_stream(Cursor::new(&flac[..]), true).is_ok());
    assert!(Decoded::open_stream(Cursor::new(&mp3[..]), true).is_err());
}

#[test]
fn signal_metadata_comes_from_the_first_decoded_packet() {
    use std::io::Cursor;
    let flac = include_bytes!("../../tests/fixtures/flac24.m4a");
    let audio = Decoded::open(Cursor::new(&flac[..])).unwrap();
    let info = audio.signal_info(Some(flac.len() as u64));
    assert_eq!((info.codec, info.sample_rate, info.channels), ("FLAC", 48000, 2));
    assert_eq!(info.bits, Some(24));
    assert!(info.estimated_kbps.is_some());
    assert_eq!(audio.signal_info(None).estimated_kbps, None);
    let mp3 = include_bytes!("../../tests/fixtures/silence.mp3");
    let audio = Decoded::open(Cursor::new(&mp3[..])).unwrap();
    let info = audio.signal_info(Some(0));
    assert_eq!((info.codec, info.bits, info.estimated_kbps), ("MP3", None, None));
}

#[test]
fn completed_mp4_can_read_index_after_media_without_changing_samples() {
    use std::io::Cursor;
    let original = include_bytes!("../../tests/fixtures/flac24.m4a");
    // У тестового файла один блок звука. Переносим moov за mdat и правим
    // единственный адрес stco. Сами данные FLAC оставляем без изменений.
    let mut bytes = original.to_vec();
    let atom = |name| original.windows(4).position(|w| w == name).unwrap();
    let moov = atom(b"moov") - 4;
    let len = u32::from_be_bytes(bytes[moov..moov + 4].try_into().unwrap()) as usize;
    let stco = atom(b"stco") + 12;
    let start = u32::from_be_bytes(bytes[stco..stco + 4].try_into().unwrap()) as usize;
    assert_eq!(start, atom(b"mdat") + 4);
    bytes[stco..stco + 4].copy_from_slice(&((start - len) as u32).to_be_bytes());
    bytes[moov..].rotate_left(len);
    let expected = Decoded::open(Cursor::new(&original[..])).unwrap().map(f32::to_bits).collect::<Vec<_>>();
    assert!(!expected.is_empty());
    let file = Decoded::open_stream(Cursor::new(bytes.clone()), true).unwrap();
    assert!(file.map(f32::to_bits).eq(expected.iter().copied()));
    let cached = super::stream::Buf::from_bytes(&bytes);
    let file = Decoded::open_buffer(&cached, true, false).unwrap();
    assert!(file.map(f32::to_bits).eq(expected));
}

#[test]
fn streaming_probe_never_seeks_to_the_end_of_mp4() {
    use std::io::{Cursor, SeekFrom};
    struct Growing(Cursor<&'static [u8]>);
    impl Read for Growing {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> { self.0.read(out) }
    }
    impl Seek for Growing {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            assert!(!matches!(pos, SeekFrom::End(_)));
            self.0.seek(pos)
        }
    }
    let bytes = include_bytes!("../../tests/fixtures/flac24.m4a");
    let stream = Growing(Cursor::new(&bytes[..]));
    let audio = Decoded::open_sized(stream, true, Some(bytes.len() as u64), Probe::Streaming).unwrap();
    let file = Decoded::open(Cursor::new(&bytes[..])).unwrap();
    assert!(audio.map(f32::to_bits).eq(file.map(f32::to_bits)));
}
