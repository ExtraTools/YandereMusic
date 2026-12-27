//! Фоновый свет «Моей волны». Один маленький растр на всё окно,
//! без покадрового пересчёта и загрузки графики по сети.

use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

pub(super) fn glow() -> Image {
    const W: u32 = 456;
    const H: u32 = 364;
    let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(W, H);
    for (i, p) in buffer.make_mut_slice().iter_mut().enumerate() {
        let x = 2.0 * ((i as u32 % W) as f32 + 0.5) / W as f32 - 1.0;
        let y = 2.0 * ((i as u32 / W) as f32 + 0.5) / H as f32 - 1.0;
        let fade = ((1.0 - x.abs().max(y.abs())) * 5.0).clamp(0.0, 1.0);
        let fade = fade * fade * (3.0 - 2.0 * fade);
        let u = 1.14 * x + 0.08 * (6.0 * y + 3.0 * x).sin() + 0.028 * (14.0 * y - 5.0 * x).cos();
        let v = y + 0.16 * x + 0.06 * (8.0 * x - 4.0 * y).sin();
        let blob = |dx: f32, dy: f32, width: f32, height: f32| {
            (-((u - dx) * width).powi(2) - ((v - dy) * height).powi(2)).exp()
        };

        // Внешний пурпурный ореол и горячая сердцевина.
        let rose = blob(-0.15, 0.15, 1.8, 2.0) + blob(0.18, -0.3, 2.35, 2.7);
        let purple = blob(-0.49, -0.18, 3.6, 2.55) + blob(0.33, 0.34, 3.0, 3.2);
        let gold = blob(0.15, -0.04, 2.25, 2.85) + blob(-0.16, -0.18, 3.9, 3.5);
        let sun = blob(-0.08, 0.04, 4.3, 5.0);
        let angle = v.atan2(u);
        let r = (u * u + v * v).sqrt();
        let curl = r + 0.045 * (angle * 5.0 + r * 5.2).sin() + 0.14 * (2.0 * angle - r * 3.6).cos();
        let edge = (-(5.8 * (curl - 0.46)).powi(2)).exp();
        let flare = (-(15.0 * (curl - 0.5)).powi(2)).exp() * (1.0 + (3.0 * angle).cos());
        let light = |val: f32| (fade * val.clamp(0.0, 255.0)) as u8;
        *p = Rgb8Pixel::new(
            light(142.0 * rose + 88.0 * purple + 188.0 * gold + 46.0 * edge + 33.0 * flare),
            light(152.0 * gold + 72.0 * sun + 12.0 * edge + 9.0 * flare),
            light(37.0 * rose + 149.0 * purple + 37.0 * edge + 32.0 * sun - 62.0 * gold + 9.0 * flare),
        );
    }
    Image::from_rgb8(buffer)
}
