//! У заголовков и основных кнопок есть встроенные ресурсы. Дополнительный
//! спрайт и шрифты сервиса подготавливаются без блокировки первого кадра.

#[path = "../shared/glyphs.rs"]
mod glyphs;
use std::collections::HashMap;
use yamusic_core::data::assets::{woff_to_sfnt, Source, FONTS};

pub fn register_defaults() {
    use slint::fontique_012::fontique;
    let face = fontique::Blob::new(std::sync::Arc::new(include_bytes!("../ui/fonts/Manrope.ttf")));
    slint::fontique_012::shared_collection().register_fonts(face, None);
}

pub fn fonts(src: &mut Source) -> Vec<Vec<u8>> {
    FONTS.iter().filter_map(|name| src.read(&format!("app/fonts/{name}.woff"))
        .and_then(|w| woff_to_sfnt(&w))).collect()
}

pub fn register_fonts(fonts: Vec<Vec<u8>>) {
    use slint::fontique_012::fontique;
    let mut collection = slint::fontique_012::shared_collection();
    for sfnt in fonts {
        collection.register_fonts(fontique::Blob::new(std::sync::Arc::new(sfnt)), None);
    }
}

#[derive(Default)]
pub struct Sprite(Option<yamusic_core::data::assets::Sprite>);

impl Sprite {
    pub fn load(src: &mut Source) -> Self {
        Self(yamusic_core::data::assets::Sprite::load(src))
    }

    pub fn image(&self, id: &str, vars: &HashMap<&str, &str>) -> slint::Image {
        let key = id.split('_').next().unwrap_or(id);
        // Лайки и навигация те же, что на телефоне. Они не меняются при загрузке спрайта.
        let local = matches!(key, "like" | "liked" | "disliked" | "dislike" | "navigationMyVibe" | "navigationCollection");
        if !local {
            if let Some(image) = self.0.as_ref().and_then(|s| s.svg(id, vars))
                .and_then(|s| slint::Image::load_from_svg_data(s.as_bytes()).ok()) {
                return image;
            }
        }
        let name = match key {
            "musicLogo" | "musicLogoLeftRu" | "vibe" | "navigationMyVibe" => "ic_android_my_wibe",
            "navigationSearch" | "search" => "ic_search_24",
            "navigationCollection" => "ic_android_my_music_test_default",
            "navigationForYouAndTrends" => "ic_landing_default",
            "navigationConcerts" => "ic_android_concerts_light_theme_default",
            "navigationNonMusic" => "ic_book_24",
            "like" | "likeVariant" => "ic_like_unactive_24",
            "liked" => "ic_like_active_24",
            "dislike" | "disliked" => "ic_dislike_24",
            "syncLyrics" | "lyrics" => "ic_lyrics_default_40",
            "playQueue" | "playNext" | "playLast" => "ui_kit_ic_list_24",
            "shuffle" => "ic_shuffle_default_40",
            "repeat" if id.starts_with("repeat_one") => "ic_repeat_active_1_40",
            "repeat" => "ic_repeat_default_40",
            "play" if !id.contains("filled") => "ic_play_32",
            "pause" if !id.contains("filled") => "ic_pause_32",
            "settings" => "ui_kit_ic_filter_24",
            "users" | "artist" => "ui_kit_ic_profile_24",
            "album" => "ic_album_24",
            "more" => "ic_more_24",
            "add" | "plus" | "addToPlaylist" => "ui_kit_ic_add_24",
            "arrowRight" => "ic_arrow_right_small",
            "arrowDown" => "ic_arrow_mid_down_24",
            "lightning" => "ic_lightning_16",
            "trailer" => "ic_clip_24",
            "explicit" => "ui_kit_ic_explicit_16",
            "download" => "ui_kit_ic_download_24",
            "downloaded" | "check" => "ui_kit_ic_done_24",
            "history" => "ic_timer_24",
            "share" => "ic_share_new_24",
            "fullscreen" => "ui_kit_ic_full_screen_24",
            "crown" => "ic_chart_crown_20",
            "info" | "exclamation" | "complain" => "ui_kit_ic_circle_attention_outline_16",
            _ => return extra(key),
        };
        glyphs::fallback(name).unwrap_or_default()
    }
}

fn extra(key: &str) -> slint::Image {
    let path = match key {
        "play" => "M22 12a10 10 0 1 1-20 0a10 10 0 1 1 20 0M10 8L16 12L10 16Z",
        "pause" => "M22 12a10 10 0 1 1-20 0a10 10 0 1 1 20 0M9 8V16M15 8V16",
        "close" => "M5 5L19 19M5 19L19 5",
        "arrowLeft" => "M15 4L7 12L15 20",
        "volume" => "M3 9H7L12 5V19L7 15H3ZM16 9Q19 12 16 15M19 6Q25 12 19 18",
        "volumeOff" => "M3 9H7L12 5V19L7 15H3ZM16 9L22 15M22 9L16 15",
        "previous" | "rewindBackwards" => "M5 5V19M19 5L8 12L19 19Z",
        "next" | "rewindForward" => "M19 5V19M5 5L16 12L5 19Z",
        "note" => "M8 17V6L19 3V14M8 17C8 21 2 22 2 18C2 15 8 14 8 17M19 14C19 18 13 19 13 15C13 12 19 11 19 14",
        "pin" | "unpin" => "M9 5L18 14M8 6L12 2L22 12L18 16L15 13L10 18L6 14L11 9ZM8 16L3 21",
        "link" => "M7 10L4 13A5 5 0 0 0 11 20L14 17M10 7L13 4A5 5 0 0 1 20 11L17 14M9 15L15 9",
        "code" => "M7 8L3 12L7 16M17 8L21 12L17 16M10 19L14 5",
        "edit" | "pencil" => "M4 20L5 15L17 3L21 7L9 19Z",
        "bucket" => "M3 6H21M9 3H15M6 6L7 21H17L18 6",
        "upload" => "M12 16V4M6 10L12 4L18 10M4 17V20H20V17",
        "eye" => "M3 3L21 21M3 12Q12 -1 21 12Q12 25 3 12",
        "chartUp" => "M6 15L12 9L18 15",
        "chartDown" => "M6 9L12 15L18 9",
        "chartSame" => "M6 12H18",
        "chartNew" => "M12 4V20M4 12H20",
        "ruble" => "M6 13H14A5 5 0 0 0 14 3H9V21M6 17H16",
        _ => return slint::Image::default(),
    };
    let svg = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="{path}" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##);
    slint::Image::load_from_svg_data(svg.as_bytes()).unwrap_or_default()
}
