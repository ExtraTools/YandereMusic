//! Стерео 44,1 → 48 кГц на Android. Общие коэффициенты для двух каналов.
//! Те же таблицы, кубические веса и скалярные произведения, что у Rubato 5.1.
//! Все вычисления и память принадлежат одному потоку декодирования.

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod neon;

use super::{INPUT_CHUNK, TAPS};
use rubato::interpolation::{get_nearest_times_4, interp_cubic_weights};
use rubato::sinc_interpolator::{make_interpolator, AnyInterpolator, SincInterpolator};
use rubato::SincInterpolationParameters;

const HISTORY: usize = TAPS * 2;
const PERIOD: usize = 160; // 48 000 / 44 100 = 160 / 147.
const INITIAL: f64 = -((TAPS - 1) as f64);

// Последний коэффициент нужен, когда четыре соседние фазы пересекают границу
// кадра. Выравнивание сохраняет быстрый доступ для SIMD внутри Rubato.
#[derive(Clone)]
#[repr(C, align(32))]
struct Kernel {
    taps: [f32; TAPS + 1],
    phase: isize,
    fraction: u32,
}

pub(super) struct Stereo {
    filter: AnyInterpolator<f32>,
    kernels: Box<[Kernel]>,
    channels: [[f32; HISTORY + INPUT_CHUNK]; 2],
    position: f64,
    slot: usize,
    step: f64,
}

impl Stereo {
    pub(super) fn new(ratio: f64, params: &SincInterpolationParameters) -> Self {
        let filter = make_interpolator(
            TAPS,
            ratio,
            params.f_cutoff,
            params.oversampling_factor,
            params.window,
        );
        let empty = Kernel {
            taps: [0.0; TAPS + 1],
            phase: -1,
            fraction: 0,
        };
        Self {
            filter,
            kernels: vec![empty; PERIOD].into_boxed_slice(),
            channels: [[0.0; HISTORY + INPUT_CHUNK]; 2],
            position: INITIAL,
            slot: 0,
            step: 1.0 / ratio,
        }
    }

    pub(super) fn reset(&mut self) {
        self.position = INITIAL;
        self.slot = 0;
        // Коэффициенты не зависят от музыки. Сбрасываем только историю сэмплов.
        for channel in &mut self.channels {
            channel.fill(0.0);
        }
    }

    pub(super) fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        let (stereo, tail) = input.as_chunks::<2>();
        debug_assert!(tail.is_empty() && stereo.len() <= INPUT_CHUNK);
        let [left, right] = &mut self.channels;
        left.copy_within(INPUT_CHUNK.., 0);
        right.copy_within(INPUT_CHUNK.., 0);
        let end = HISTORY + stereo.len();
        for ((l, r), &[a, b]) in left[HISTORY..end]
            .iter_mut()
            .zip(&mut right[HISTORY..end])
            .zip(stereo)
        {
            *l = a;
            *r = b;
        }
        left[end..].fill(0.0);
        right[end..].fill(0.0);

        // Шаг, порядок сложения и границы блока повторяют Async с FixedAsync::Input.
        // Округление позиции до рациональной сетки меняло бы младшие биты звука.
        let space = INPUT_CHUNK as f64 - (TAPS + 1) as f64 - self.position;
        let frames = (space / self.step).floor() as usize;
        output.resize(frames * 2, 0.0);
        let factor = self.filter.nbr_sincs();
        for frame in output.as_chunks_mut::<2>().0 {
            self.position += self.step;
            // Соседние точки нужны только при построении коэффициентов. Для
            // проверки кэша достаточно целого кадра и центральной фазы Rubato.
            let index = self.position.floor();
            let phase = ((self.position - index) * factor as f64) as isize;
            let offset = self.position * factor as f64;
            let fraction = (offset - offset.floor()) as f32;
            let kernel = &mut self.kernels[self.slot];
            self.slot = (self.slot + 1) % PERIOD;

            // Через 160 кадров фаза повторяется математически, но дробная часть
            // в f32 иногда отличается. При любом расхождении пересчитываем фильтр.
            if kernel.phase != phase || kernel.fraction != fraction.to_bits() {
                let mut nearest = [(0, 0); 4];
                get_nearest_times_4(self.position, factor as isize, &mut nearest);
                let weights = interp_cubic_weights(fraction);
                self.filter
                    .make_combined_sinc(&nearest, &weights, &mut kernel.taps);
                kernel.phase = phase;
                kernel.fraction = fraction.to_bits();
            }
            // Первая из четырёх точек на одну фазу левее центральной.
            let start = (HISTORY as isize + index as isize - isize::from(phase == 0)) as usize;
            #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
            if matches!(self.filter, AnyInterpolator::Neon(_)) {
                let [l, r] = &self.channels;
                let left = l[start..=start + TAPS].try_into().unwrap();
                let right = r[start..=start + TAPS].try_into().unwrap();
                // NEON включён в целевой архитектуре. Путь применяется только
                // при выборе того же набора инструкций самой библиотекой.
                *frame = unsafe { neon::dot_stereo(left, right, &kernel.taps) };
                continue;
            }
            for (dst, channel) in frame.iter_mut().zip(&self.channels) {
                let wave = &channel[start..=start + TAPS];
                *dst = self
                    .filter
                    .get_sinc_dot_product(wave, 0, &kernel.taps[..TAPS])
                    + kernel.taps[TAPS] * wave[TAPS];
            }
        }
        self.position -= INPUT_CHUNK as f64;
    }
}
