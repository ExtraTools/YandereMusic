//! Обе дорожки используют одни коэффициенты. Читаем их один раз и
//! сохраняем порядок FMA и сложения четырёх сумм из Rubato 5.1.

use super::TAPS;

#[inline]
#[target_feature(enable = "neon")]
pub(super) fn dot_stereo(
    left: &[f32; TAPS + 1],
    right: &[f32; TAPS + 1],
    taps: &[f32; TAPS + 1],
) -> [f32; 2] {
    use core::arch::aarch64::*;

    #[inline]
    #[target_feature(enable = "neon")]
    fn load(block: &[f32; 16]) -> float32x4x4_t {
        // NEON включён для целевой архитектуры. Читаем ровно
        // 16 доступных f32, дополнительное выравнивание на ARM64 не требуется.
        unsafe { vld1q_f32_x4(block.as_ptr()) }
    }

    #[inline]
    #[target_feature(enable = "neon")]
    fn sum(v: [float32x4_t; 4]) -> f32 {
        let abcd = vaddq_f32(vaddq_f32(v[0], v[1]), vaddq_f32(v[2], v[3]));
        let pair = vadd_f32(vget_high_f32(abcd), vget_low_f32(abcd));
        vget_lane_f32::<0>(pair) + vget_lane_f32::<1>(pair)
    }

    const { assert!(TAPS.is_multiple_of(16)) };
    let mut l = [vmovq_n_f32(0.0); 4];
    let mut r = l;
    for i in 0..TAPS / 16 {
        let k = load(&taps.as_chunks::<16>().0[i]);
        let a = load(&left.as_chunks::<16>().0[i]);
        let b = load(&right.as_chunks::<16>().0[i]);
        l[0] = vfmaq_f32(l[0], a.0, k.0);
        r[0] = vfmaq_f32(r[0], b.0, k.0);
        l[1] = vfmaq_f32(l[1], a.1, k.1);
        r[1] = vfmaq_f32(r[1], b.1, k.1);
        l[2] = vfmaq_f32(l[2], a.2, k.2);
        r[2] = vfmaq_f32(r[2], b.2, k.2);
        l[3] = vfmaq_f32(l[3], a.3, k.3);
        r[3] = vfmaq_f32(r[3], b.3, k.3);
    }
    [
        sum(l) + taps[TAPS] * left[TAPS],
        sum(r) + taps[TAPS] * right[TAPS],
    ]
}
