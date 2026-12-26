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

pub fn fallback(name: &str) -> Option<slint::Image> {
    if let Some((_, svg)) = crate::OWN_ICONS.iter().find(|(android, _)| *android == name) {
        return slint::Image::load_from_svg_data(svg.as_bytes()).ok();
    }
    let path = match name {
        "ic_play_32" | "ui_kit_ic_play_24" => "M6 4L20 12 6 20Z",
        "ic_pause_32" => "M6 4H9V20H6ZM15 4H18V20H15Z",
        "ic_like_unactive_24" | "ic_like_active_24" => "M12 21C10 19.5 2 14.2 2 8.5C2 5.4 4.4 3.2 7.4 3.2C9.3 3.2 10.9 4.1 12 5.9C13.1 4.1 14.7 3.2 16.6 3.2C19.6 3.2 22 5.4 22 8.5C22 14.2 14 19.5 12 21Z",
        "ic_search_24" => "M17 10a7 7 0 1 1-14 0a7 7 0 1 1 14 0M15 15L21 21",
        "ic_android_my_wibe" => "M1 4L12 9L6 2L14 8L12 0.6L16 8L18 1L18 9L22 6L20 11L23 12L19 14L21 19L17 16L16 23L14 16L8 22L12 15L1 20L11 13L0.5 12L11 11Z",
        "ic_landing_default" => "M3 10L12 3 21 10V21H14V14H10V21H3Z",
        "ic_android_my_music_test_default" => "M12 16L4.6 9.3A4.55 4.55 0 0 1 11 2.9L12 4L13 2.9A4.55 4.55 0 0 1 19.4 9.3ZM4 15L2.8 18.3Q2 21.5 6 21.5H18Q22 21.5 21.2 18.3L20 15",
        "ic_android_concerts_light_theme_default" => "M3 5H21V9A3 3 0 0 0 21 15V19H3V15A3 3 0 0 0 3 9ZM14 6V8M14 11V13M14 16V18",
        "ic_arrow_mid_down_24" => "M4 8L12 16 20 8",
        "ic_arrow_right_small" => "M9 4L17 12 9 20",
        "ui_kit_ic_list_24" | "ic_playlist_24" => "M3 5H21M3 11H15M3 17H10M16 15L21 18 16 21Z",
        "ic_share_new_24" => "M8 11L16 6M8 13L16 18M8 12a2.5 2.5 0 1 1-5 0a2.5 2.5 0 1 1 5 0M21 5a2.5 2.5 0 1 1-5 0a2.5 2.5 0 1 1 5 0M21 19a2.5 2.5 0 1 1-5 0a2.5 2.5 0 1 1 5 0",
        "ic_more_24" => "M4 12H5M11.5 12H12.5M19 12H20",
        "ic_dislike_24" => "M4.2 4.2C2.8 5.2 2 6.7 2 8.5C2 14.2 10 19.5 12 21C13 20.3 15.1 18.8 17.3 16.8M9 3.4C10.2 3.8 11.2 4.6 12 5.9C13.1 4.1 14.7 3.2 16.6 3.2C19.6 3.2 22 5.4 22 8.5C22 10.4 21.1 12.3 19.8 14M2.3 2.3L21.7 21.7",
        "ic_repeat_default_40" => "M3 11V9Q3 6 6 6H19L16 3M21 13V15Q21 18 18 18H5L8 21",
        "ic_repeat_active_1_40" => "M3 11V9Q3 6 6 6H19L16 3M21 13V15Q21 18 18 18H5L8 21M10 11L12 9V15",
        "ic_shuffle_default_40" | "ic_shuffle_active_40" => "M3 6H6C10 6 14 18 18 18H21L18 15M3 18H6C10 18 14 6 18 6H21L18 3",
        "ic_lyrics_default_40" | "ic_tracklyrics_24" => "M3 4H21V17H11L6 21V17H3ZM7 9H17M7 13H14",
        "ui_kit_ic_download_24" => "M12 3V15M6 9L12 15 18 9M4 16V20H20V16",
        "ic_timer_24" => "M20 13a8 8 0 1 1-16 0a8 8 0 1 1 16 0M10 2H14M12 9V13L15 15",
        "ui_kit_ic_filter_24" | "ic_sort_24" => "M3 6H21M3 12H21M3 18H21M7 4V8M16 10V14M9 16V20",
        "ic_listeners_16" | "ui_kit_ic_kids_24" => "M16 8a4 4 0 1 1-8 0a4 4 0 1 1 8 0M4 20Q5 14 12 14T20 20",
        "ui_kit_ic_explicit_16" => "M5 3H19Q21 3 21 5V19Q21 21 19 21H5Q3 21 3 19V5Q3 3 5 3ZM15 8H9V16H15M9 12H14",
        "ui_kit_ic_circle_attention_outline_16" => "M21 12a9 9 0 1 1-18 0a9 9 0 1 1 18 0M12 7V8M12 12V17",
        "ui_kit_ic_add_24" => "M3 12H21M12 3V21",
        "ui_kit_ic_full_screen_24" => "M4 9V4H9M15 4H20V9M20 15V20H15M9 20H4V15",
        "ui_kit_ic_done_24" => "M4 12L9 17 20 6",
        "ic_trailer_24" | "ic_clip_24" => "M3 5H21V19H3ZM10 9L15 12 10 15Z",
        "ic_chart_crown_20" => "M3 6L8 11 12 4 16 11 21 6 19 18H5Z",
        "ic_book_24" => "M12 6Q8 3 3 5V19Q8 17 12 20Q16 17 21 19V5Q16 3 12 6V20",
        "ic_podcast_24" => "M9 6A3 3 0 0 1 15 6V11A3 3 0 0 1 9 11ZM5 11Q6 18 12 18T19 11M12 18V22",
        "ic_lightning_16" => "M14 2L5 14H11L10 22 19 10H13Z",
        "ic_album_24" => "M21 12a9 9 0 1 1-18 0a9 9 0 1 1 18 0M14 12a2 2 0 1 1-4 0a2 2 0 1 1 4 0",
        "ui_kit_ic_open_new_24" => "M13 4H20V11M20 4L10 14M9 4H4V20H20V15",
        _ => return None,
    };
    let fill = if matches!(name, "ic_android_my_wibe" | "ic_play_32" | "ui_kit_ic_play_24" | "ic_pause_32" | "ic_like_active_24") { "#fff" } else { "none" };
    // Лучи волны сходятся в одну точку. Общий контур кнопок их склеит.
    let stroke = if name == "ic_android_my_wibe" { 0 } else { 2 };
    let svg = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="{path}" fill="{fill}" stroke="#fff" stroke-width="{stroke}" stroke-linecap="round" stroke-linejoin="round"/></svg>"##);
    slint::Image::load_from_svg_data(svg.as_bytes()).ok()
}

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
