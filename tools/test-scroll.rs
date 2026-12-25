//! Регрессия для быстрых свайпов, когда несколько событий уже ждут в очереди.
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, VecModel};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

slint::include_modules!();

fn gesture(window: &slint::Window, from: (f32, f32), to: (f32, f32)) {
    let point =
        |t: f32| LogicalPosition::new(from.0 + t * (to.0 - from.0), from.1 + t * (to.1 - from.1));
    let button = PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerMoved {
        position: point(0.0),
    });
    window.dispatch_event(WindowEvent::PointerPressed {
        position: point(0.0),
        button,
    });
    if from != to {
        for step in 1..=12 {
            window.dispatch_event(WindowEvent::PointerMoved {
                position: point(step as f32 / 12.0),
            });
        }
    }
    window.dispatch_event(WindowEvent::PointerReleased {
        position: point(1.0),
        button,
    });
}

fn main() {
    let size: Vec<u32> = std::env::args()
        .skip(1)
        .map(|s| s.parse().unwrap())
        .collect();
    let (w, h) = (size[0], size[1]);
    let ui = App::new().unwrap();
    ui.window().set_size(slint::PhysicalSize::new(w, h));
    ui.set_logged_in(true);
    ui.set_tab(3);
    let pages = ui.global::<Pages>();
    pages.set_shown(true);
    let blocks = (0..100)
        .map(|k| PBlock {
            kind: 3, // K.tracks в pages.slint
            rows: ModelRc::new(VecModel::from(
                (0..8)
                    .map(|i| PRow {
                        id: format!("{}", k * 8 + i).into(),
                        title: format!("Трек {}", k * 8 + i).into(),
                        subtitle: "Исполнитель".into(),
                        ..Default::default()
                    })
                    .collect::<Vec<_>>(),
            )),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    pages.set_page(PPage {
        title: "Мне нравится".into(),
        blocks: ModelRc::new(VecModel::from(blocks)),
        ..Default::default()
    });
    let taps = Rc::new(Cell::new(0));
    pages.on_track({
        let taps = taps.clone();
        move |_, _| taps.set(taps.get() + 1)
    });
    let weak = ui.as_weak();
    ui.show().unwrap();
    slint::Timer::single_shot(Duration::from_millis(250), move || {
        let ui = weak.unwrap();
        let pages = ui.global::<Pages>();
        let win = ui.window();
        let _ = win.take_snapshot().unwrap();
        let x = w as f32 * 0.42;
        let y = h as f32 * 0.52;
        gesture(win, (x, y), (x, y));
        assert_eq!(taps.get(), 1, "касание должно запустить выбранный трек");
        gesture(win, (8., y), (x, y));
        gesture(win, (w as f32 - 8., y), (x, y));
        gesture(win, (x, h as f32 - 5.), (x, y));
        assert_eq!(taps.get(), 1, "системный свайп не должен выбирать трек");
        assert_eq!(pages.get_scroll(), 0., "краевые жесты не двигают список");
        gesture(win, (x, h as f32 * 0.7), (x, h as f32 * 0.29));
        let offset = -pages.get_scroll();
        assert!(
            offset > h as f32 * 0.3,
            "потерян быстрый свайп, смещение {offset}"
        );
        assert_eq!(taps.get(), 1, "прокрутка не должна выбирать трек");
        println!(
            "{w}×{h} · 800 треков · касание, 3 краевых жеста и прокрутка на {offset:.0} px прошли"
        );
        slint::quit_event_loop().unwrap();
    });
    slint::run_event_loop().unwrap();
}
