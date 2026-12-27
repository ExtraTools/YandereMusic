//! Минимальный набор векторных значков для первого кадра и запуска без сети.
//! Штатные значки заменяют его, когда готовы локальные или веб-ресурсы.

/// Одинаковые кнопки используются во многих строках и в обоих мини-плеерах.
/// Готовим один буфер на значок на потоке ресурсов. При показе плеера, лайке
/// и смене паузы Skia больше не растеризует SVG в каждом новом элементе Slint.
/// Восемь значков занимают до 200 КиБ при xxhdpi и до 310 КиБ при xxxhdpi.
pub type Buttons = std::collections::HashMap<&'static str, slint::SharedPixelBuffer<slint::Rgba8Pixel>>;

pub fn buttons(scale: f32, mut icon: impl FnMut(&str) -> Option<slint::Image>) -> Buttons {
    // Здесь используется уже подключённый рендерер Slint 1.19 из vendor.
    use slint::private_unstable_api::re_exports::image_to_rgba8_with_target_size;
    let mut result = Buttons::new();
    // На экранах меньшей плотности не держим текстуры для xxxhdpi.
    // Play также нужен для большой кнопки на главной.
    let scale = scale.clamp(2.0, 4.0);
    for (name, dp) in [
        ("ic_play_32", 36), ("ic_pause_32", 36), ("ic_like_unactive_24", 24), ("ic_like_active_24", 24),
        ("ic_more_24", 24), ("ui_kit_ic_done_24", 18), ("ui_kit_ic_explicit_16", 16), ("ic_android_my_wibe", 24),
    ] {
        let px = (dp as f32 * scale).ceil() as u32;
        let px = if dp == 36 { px.clamp(96, 128) } else { px };
        let Some(image) = icon(name) else { continue };
        if let Some(buf) = image_to_rgba8_with_target_size(&image, [px, px].into()) {
            result.insert(name, buf);
        }
    }
    result
}

#[path = "../../shared/glyphs.rs"]
mod glyphs;
pub use glyphs::fallback;

#[cfg(test)]
#[test]
fn playback_buttons_render_offline_without_a_window() {
    for (scale, budget_kib) in [(2.0, 120), (3.0, 200), (4.0, 310), (5.0, 310)] {
        let icons = buttons(scale, fallback);
        assert_eq!(icons.len(), 8);
        let mut bytes = 0;
        let mut playback_bytes = 0;
        for (name, buffer) in icons {
            assert!(buffer.as_slice().iter().any(|pixel| pixel.a != 0), "{name}");
            let size = buffer.as_bytes().len();
            bytes += size;
            if matches!(name, "ic_play_32" | "ic_pause_32" | "ic_like_unactive_24" | "ic_like_active_24") {
                playback_bytes += size;
            }
        }
        assert!(playback_bytes <= 200 * 1024);
        assert!(bytes <= budget_kib * 1024, "{scale}x: {bytes}");
    }
}
