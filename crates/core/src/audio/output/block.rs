//! Звуковой поток получает целые буферы PCM. Принимаем новые дорожки на границе
//! кадра и не проверяем очередь на каждом отсчёте. Управление, громкость,
//! пауза и приведение формата по-прежнему выполняет Rodio.

use rodio::queue::SourcesQueueOutput;
use rodio::source::UniformSourceIterator;
use rodio::{ChannelCount, Player, SampleRate};
use std::sync::mpsc::{channel, Receiver, Sender};

type Track = UniformSourceIterator<SourcesQueueOutput>;

pub(super) struct Mixer {
    pending: Sender<Track>,
    channels: ChannelCount,
    rate: SampleRate,
}

pub(super) struct MixerSource {
    incoming: Receiver<Track>,
    active: Vec<Track>,
    width: usize,
    partial: usize,
}

pub(super) fn mixer(channels: ChannelCount, rate: SampleRate) -> (Mixer, MixerSource) {
    let (pending, incoming) = channel();
    let input = Mixer {
        pending,
        channels,
        rate,
    };
    let output = MixerSource {
        incoming,
        // Два источника одновременно нужны во время кроссфейда.
        active: Vec::with_capacity(2),
        width: usize::from(channels.get()),
        partial: 0,
    };
    (input, output)
}

impl Mixer {
    pub(super) fn sink(&self) -> Player {
        let (player, queue) = Player::new();
        let track = UniformSourceIterator::new(queue, self.channels, self.rate);
        let _ = self.pending.send(track);
        player
    }
}

impl MixerSource {
    pub(super) fn fill<T: Copy>(&mut self, data: &mut [T], convert: impl Fn(f32) -> T) {
        // Если драйвер разделил кадр, сначала закончим его прежним составом.
        let n = self.partial.min(data.len());
        let (tail, frames) = data.split_at_mut(n);
        if n != 0 {
            self.render(tail, &convert);
            self.partial -= n;
        }
        if frames.is_empty() {
            return;
        }
        self.partial = (self.width - frames.len() % self.width) % self.width;
        self.active.extend(self.incoming.try_iter());
        self.render(frames, &convert);
    }

    fn render<T: Copy>(&mut self, data: &mut [T], convert: &impl Fn(f32) -> T) {
        match self.active.as_mut_slice() {
            [] => data.fill(convert(0.0)),
            [only] => {
                for (i, dst) in data.iter_mut().enumerate() {
                    let Some(x) = only.next() else {
                        self.active.clear();
                        data[i..].fill(convert(0.0));
                        return;
                    };
                    // Как в Rodio, начинаем сумму с +0, включая случай -0.
                    *dst = convert(0.0 + x);
                }
            }
            _ => {
                // Складываем дорожки в исходном порядке. Ограничитель пиков
                // и преобразование в формат устройства применяются к сумме.
                for part in data.chunks_mut(256) {
                    let mut mix = [0.0; 256];
                    let mix = &mut mix[..part.len()];
                    self.active.retain_mut(|source| {
                        for sum in mix.iter_mut() {
                            let Some(x) = source.next() else { return false };
                            *sum += x;
                        }
                        true
                    });
                    for (dst, &x) in part.iter_mut().zip(mix.iter()) {
                        *dst = convert(x);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::{buffer::SamplesBuffer, mixer as reference};

    struct Pair {
        input: Mixer,
        stream: MixerSource,
        old_input: reference::Mixer,
        old_stream: reference::MixerSource,
    }

    impl Pair {
        fn new(width: u16) -> Self {
            let channels = ChannelCount::new(width).unwrap();
            let rate = SampleRate::new(48_000).unwrap();
            let (input, stream) = mixer(channels, rate);
            let (old_input, old_stream) = reference::mixer(channels, rate);
            Self {
                input,
                stream,
                old_input,
                old_stream,
            }
        }

        fn track(&self, width: u16, rate: u32, length: usize, seed: u32) -> [Player; 2] {
            let samples: Vec<_> = (0..length)
                .map(|n| {
                    if n % 43 == 0 {
                        -0.0
                    } else {
                        ((n as u32 + seed) % 211) as f32 * 0.01 - 1.0
                    }
                })
                .collect();
            let source = SamplesBuffer::new(
                ChannelCount::new(width).unwrap(),
                SampleRate::new(rate).unwrap(),
                samples,
            );
            let pair = [self.input.sink(), Player::connect_new(&self.old_input)];
            for p in &pair {
                p.set_volume(0.82);
                p.append(source.clone());
            }
            pair
        }

        fn compare(&mut self, length: usize) {
            let mut output = vec![f32::NAN; length];
            self.stream.fill(&mut output, |v| v);
            for (i, &got) in output.iter().enumerate() {
                let reference = self.old_stream.next().unwrap_or(0.0);
                assert_eq!(got.to_bits(), reference.to_bits(), "отсчёт {i} из {length}");
            }
        }
    }

    #[test]
    fn same_samples_with_pause_volume_and_stop() {
        for channels in [1, 2, 6] {
            let mut pair = Pair::new(channels);
            pair.compare(11);
            let track = pair.track(2, 48_000, 28_000, 7);
            for size in [0, 7, 192, 384, 512, 2047, 1545] {
                pair.compare(size);
            }
            for p in &track {
                p.pause();
            }
            pair.compare(1937);
            for p in &track {
                p.set_volume(0.27);
                p.play();
            }
            pair.compare(5801);
            for p in &track {
                p.stop();
            }
            pair.compare(2048);
            drop(track);
            pair.compare(2800);
            assert!(pair.stream.active.is_empty());
        }
    }

    #[test]
    fn same_samples_with_multiple_rates_and_crossfade() {
        let mut pair = Pair::new(2);
        let first = pair.track(1, 44_100, 19_101, 3);
        pair.compare(1639);
        let next = pair.track(2, 48_000, 5000, 52);
        for size in [1, 7, 256, 357, 4096] {
            pair.compare(size);
        }
        let last = pair.track(2, 32_000, 12_000, 17);
        pair.compare(914);
        drop(first);
        drop(next);
        pair.compare(8888);
        drop(last);
        pair.compare(6000);
        assert!(pair.stream.active.is_empty());
    }

    #[test]
    fn new_track_starts_on_a_frame_boundary() {
        let mut pair = Pair::new(2);
        pair.compare(1);
        let _track = pair.track(2, 48_000, 16384, 55);
        pair.compare(0);
        pair.compare(1);
        assert!(pair.stream.active.is_empty());
        pair.compare(3581);
        assert_eq!(pair.stream.active.len(), 1);
    }
}
