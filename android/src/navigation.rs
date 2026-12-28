//! Кнопки сохраняют свой идентификатор при перестановке, включая переходы из «Ещё».
use crate::{settings, App, Nav};
use slint::{ComponentHandle, ModelRc, VecModel};

const COUNT: u8 = 10;
const MORE: i32 = -1;

fn normalized(saved: &[u8]) -> Vec<u8> {
    let mut ids = Vec::new();
    for &id in saved {
        if id < COUNT && !ids.contains(&id) {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        return yamusic_core::config::Config::default().android_tabs;
    }
    ids
}

fn toggle(ids: &mut Vec<u8>, id: i32) -> bool {
    if !(0..i32::from(COUNT)).contains(&id) {
        return false;
    }
    let id = id as u8;
    if ids.contains(&id) {
        if ids.len() == 1 {
            return false;
        }
        ids.retain(|&item| item != id);
    } else {
        ids.push(id);
    }
    true
}

fn split(ids: &[u8]) -> (Vec<i32>, Vec<i32>) {
    let mut bar: Vec<_> = ids.iter().copied().map(i32::from).collect();
    let extra = if bar.len() > 5 {
        let extra = bar.split_off(4);
        bar.push(MORE);
        extra
    } else {
        Vec::new()
    };
    (bar, extra)
}

fn show(ui: &App, ids: &[u8]) {
    let nav = ui.global::<Nav>();
    let (bar, extra) = split(ids);
    let enabled: Vec<_> = (0..COUNT).map(|id| ids.contains(&id)).collect();
    nav.set_enabled(ModelRc::new(VecModel::from(enabled)));
    nav.set_bar(ModelRc::new(VecModel::from(bar)));
    nav.set_extra(ModelRc::new(VecModel::from(extra)));
}

pub fn bind(ui: &App, saved: &[u8]) {
    show(ui, &normalized(saved));
    let weak = ui.as_weak();
    ui.global::<Nav>().on_toggle(move |id| {
        let Some(ui) = weak.upgrade() else { return };
        let mut config = settings::load();
        let mut ids = normalized(&config.android_tabs);
        if !toggle(&mut ids, id) {
            crate::toast("Оставь на панели хотя бы одну кнопку");
            return;
        }
        show(&ui, &ids);
        yamusic_core::diagnostics::event("Панель", "Изменён набор кнопок");
        config.android_tabs = ids;
        settings::save(config);
    });
    let weak = ui.as_weak();
    ui.global::<Nav>().on_reset(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut config = settings::load();
        yamusic_core::diagnostics::event("Панель", "Стандартные кнопки");
        config.android_tabs = yamusic_core::config::Config::default().android_tabs;
        show(&ui, &config.android_tabs);
        settings::save(config);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_or_invalid_config_keeps_a_working_bar() {
        assert_eq!(normalized(&[]), [0, 1, 2, 3]);
        assert_eq!(normalized(&[255, 11]), [0, 1, 2, 3]);
        let mut ids = normalized(&[4, 4, 10]);
        assert!(!toggle(&mut ids, 4));
        assert!(!toggle(&mut ids, MORE));
        assert_eq!(ids, [4]);
    }

    #[test]
    fn every_nonempty_selection_remains_accessible() {
        for mask in 1..1_u16 << COUNT {
            let ids: Vec<_> = (0..COUNT).filter(|i| mask & (1 << i) != 0).collect();
            let (mut bar, extra) = split(&normalized(&ids));
            assert_eq!(bar.len(), ids.len().min(5));
            if ids.len() > 5 {
                assert_eq!(bar.pop(), Some(MORE));
            } else {
                assert!(extra.is_empty());
            }
            assert!(bar.into_iter().chain(extra).eq(ids.iter().copied().map(i32::from)));
        }
    }

    #[test]
    fn saved_order_and_automatic_overflow() {
        let mut ids = normalized(&[]);
        for id in [2, 4, 7] {
            assert!(toggle(&mut ids, id));
        }
        assert_eq!(split(&ids), (vec![0, 1, 3, 4, 7], vec![]));
        assert!(toggle(&mut ids, 2));
        assert_eq!(split(&ids), (vec![0, 1, 3, 4, MORE], vec![7, 2]));
        assert!(toggle(&mut ids, 1));
        assert_eq!(split(&ids), (vec![0, 3, 4, 7, 2], vec![]));
    }
}
