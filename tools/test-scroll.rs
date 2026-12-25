//! Быстрый свайп при накопившихся событиях и возврат к треку в длинном списке.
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
        .take(2)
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
    if std::env::args().nth(3).as_deref() == Some("return") {
        return check_return(&ui, w, h, blocks);
    }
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

// Сравниваем строку под пальцем и смещение после возврата. У ListView координата
// content-y меняется вместе с оценкой средней высоты строки, даже без свайпа.
fn check_return(ui: &App, w: u32, h: u32, mut blocks: Vec<PBlock>) {
    blocks.insert(
        0,
        PBlock {
            kind: 18, // K.play перед лайками высотой 100 px, дальше блоки по 608 px.
            text: "likes".into(),
            ..Default::default()
        },
    );
    let page = PPage {
        title: "Мне нравится".into(),
        blocks: ModelRc::new(VecModel::from(blocks)),
        ..Default::default()
    };
    let pages = ui.global::<Pages>();
    pages.set_page(page.clone());
    let tapped = Rc::new(Cell::new(None));
    pages.on_track({
        let tapped = tapped.clone();
        move |i, j| tapped.set(Some((i, j)))
    });
    let timer = slint::Timer::default();
    let weak = ui.as_weak();
    ui.show().unwrap();
    let mut tick = 0;
    let mut settling = 0;
    let mut before = None;
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(40),
        move || {
            let ui = weak.unwrap();
            let pages = ui.global::<Pages>();
            let win = ui.window();
            let _ = win.take_snapshot().unwrap();
            // Первый кадр создаёт блок. Перед контрольным касанием ждём, пока
            // ListView применит смещение, и ограничиваем число таких кадров.
            if pages.get_pending_scroll().block >= 0 {
                settling += 1;
                assert!(settling < 10, "список не завершил восстановление позиции");
                return;
            }
            settling = 0;
            let tap = || {
                let at = (w as f32 * 0.42, h as f32 * 0.52);
                gesture(win, at, at);
                tapped.take().expect("нажатие должно попадать на трек")
            };
            let check = |block: i32, offset: f32| {
                let pos = pages.invoke_remember_scroll();
                assert_eq!(pos.block, block, "потерян видимый блок");
                assert!(
                    (pos.offset - offset).abs() < 0.5,
                    "сдвиг строки в блоке {block}, ожидали {offset}, получили {}",
                    pos.offset
                );
                pos
            };
            // Отдельно проверяем новое окно и возврат из дочерней страницы.
            let cases = [(1, -185.0), (52, -323.), (99, -103.), (0, -85.)];
            let (block, offset) = cases[tick / 5];
            match tick % 5 {
                0 => {
                    if tick == 0 {
                        pages.set_scroll(-285.);
                    } else if block == 0 {
                        pages.invoke_restore_scroll(ScrollPosition { block, offset });
                    } else {
                        pages.set_scroll(-(block as f32) * 608. + offset);
                    }
                }
                1 => {
                    before = Some((check(block, offset), tap()));
                    if tick / 5 % 2 == 0 {
                        pages.set_shown(false);
                    }
                    pages.set_page(PPage::default());
                    pages.invoke_restore_scroll(Default::default());
                }
                2 => {
                    pages.set_page(page.clone());
                    pages.invoke_restore_scroll(before.as_ref().unwrap().0.clone());
                    pages.set_shown(true);
                }
                4 => {
                    check(block, offset);
                    assert_eq!(
                        tap(),
                        before.take().unwrap().1,
                        "после возврата выбрался другой трек"
                    );
                    if tick / 5 + 1 == cases.len() {
                        println!("{w}×{h} · четыре позиции списка с короткой шапкой сохранились");
                        slint::quit_event_loop().unwrap();
                    }
                }
                _ => {}
            }
            tick += 1;
        },
    );
    slint::run_event_loop().unwrap();
}
