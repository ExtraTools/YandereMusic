//! Slint-обёртка шрифтов и SVG-спрайта поверх `yamusic_core::data::assets`.

use yamusic_core::data::assets::{woff_to_sfnt, Source, FONTS};
use yamusic_core::config::log;
use std::cell::OnceCell;
use std::collections::HashMap;

/// Зарегистрировать шрифты YS Text в общей коллекции fontique.
pub fn register_fonts(src: &mut Source) -> bool {
    use slint::fontique_012::fontique;
    let mut collection = slint::fontique_012::shared_collection();
    let mut ok = false;
    for name in FONTS {
        let Some(sfnt) = src.read(&format!("app/fonts/{name}.woff")).and_then(|w| woff_to_sfnt(&w)) else {
            log(format!("шрифт {name} не найден"));
            continue;
        };
        collection.register_fonts(fontique::Blob::new(std::sync::Arc::new(sfnt)), None);
        ok = true;
    }
    ok
}

/// Спрайт с рендерингом символов в `slint::Image`.
pub struct Sprite {
    main: yamusic_core::data::assets::Sprite,
    /// Спрайт веб-версии для иконок, которых нет в установленной версии приложения (#273).
    web: OnceCell<Option<yamusic_core::data::assets::Sprite>>,
}

impl Sprite {
    pub fn load(src: &mut Source) -> Option<Sprite> {
        let web = OnceCell::new();
        if matches!(src, Source::Web(_)) {
            let _ = web.set(None);
        }
        Some(Sprite { main: yamusic_core::data::assets::Sprite::load(src)?, web })
    }

    pub fn image(&self, id: &str, vars: &HashMap<&str, &str>) -> slint::Image {
        self.main
            .svg(id, vars)
            .or_else(|| {
                let web = self.web.get_or_init(|| yamusic_core::data::assets::Sprite::load(&mut Source::web()));
                web.as_ref()?.svg(id, vars)
            })
            .and_then(|s| slint::Image::load_from_svg_data(s.as_bytes()).ok())
            .unwrap_or_else(|| {
                log(format!("иконка {id} не найдена"));
                slint::Image::default()
            })
    }
}
