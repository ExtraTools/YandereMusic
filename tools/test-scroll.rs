//! Быстрый свайп при накопившихся событиях и возврат к треку в длинном списке.
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, VecModel};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

mod blob;
#[path = "../shared/history.rs"]
mod history;

slint::include_modules!();

// Макет Android исполняется на Linux с теми же глобальными свойствами.
type AppWindow = App;
#[path = "../shared/announcements.rs"]
mod announcements;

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
    if std::env::args().nth(3).as_deref() == Some("news") {
        return check_news(&ui, w, h);
    }
    if std::env::args().nth(3).as_deref() == Some("updates") {
        return check_updates(&ui, w, h);
    }
    if std::env::args().nth(3).as_deref() == Some("signal") {
        return check_signal(&ui, w, h);
    }
    if std::env::args().nth(3).as_deref() == Some("wave") {
        return check_wave(&ui, w, h);
    }
    if std::env::args().nth(3).as_deref() == Some("controls") {
        return check_controls(&ui, w, h);
    }
    pages.set_shown(true);
    if std::env::args().nth(3).as_deref() == Some("stability") {
        return check_stability(&ui, w, h);
    }
    if std::env::args().nth(3).as_deref() == Some("panel") {
        return check_panel(&ui, w, h);
    }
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
    if std::env::args().nth(3).as_deref() == Some("stop") {
        return check_stop(&ui, w, h, blocks);
    }
    if std::env::args().nth(3).as_deref() == Some("smart") {
        return check_smart(&ui, w, h, blocks);
    }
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
                        pages.set_scroll(-100. - (block - 1) as f32 * 608. + offset);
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

// Нажимаем кнопки реальной разметки. Порядок на панели не равен номерам разделов.
fn check_panel(ui: &App, w: u32, h: u32) {
    let nav = ui.global::<Nav>();
    nav.set_bar(ModelRc::new(VecModel::from(vec![3, 0, 4, 5, -1])));
    nav.set_extra(ModelRc::new(VecModel::from(vec![7, 1])));
    nav.set_enabled(ModelRc::new(VecModel::from(vec![
        true, true, false, true, true, true, false, true, false, false,
    ])));
    let selected = Rc::new(Cell::new(-1));
    ui.on_tab_clicked({
        let selected = selected.clone();
        move |id| selected.set(id)
    });
    let weak = ui.as_weak();
    ui.show().unwrap();
    let x = w as f32;
    let y = h as f32;
    let timer = slint::Timer::default();
    let mut tick = 0;
    let mut frames = 0;
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(80),
        move || {
            let ui = weak.unwrap();
            let nav = ui.global::<Nav>();
            let win = ui.window();
            let _ = win.take_snapshot().unwrap();
            // Не предполагаем, что отрисовка тестового кадра занимает 16 мс.
            // Нажимаем после закрытия шторки, а не сквозь затемнение.
            if (tick == 1 || tick == 2) && win.has_active_animations() {
                frames += 1;
                assert!(frames < 55, "не закончилась анимация меню");
                return;
            }
            let tap = |x, y| gesture(win, (x, y), (x, y));
            match tick {
                0 => {
                    tap(x * 0.50, y - 36.);
                    assert_eq!(selected.get(), 4, "кнопка лайков должна открывать лайки");
                    tap(x * 0.90, y - 36.);
                    assert!(nav.get_open(), "меню дополнительных разделов не открылось");
                }
                1 => {
                    tap(x * 0.50, y - 98.);
                    assert!(!nav.get_open());
                    assert_eq!(selected.get(), 7, "первой в меню выбрана история");
                    ui.global::<Pages>().set_shown(false);
                    ui.set_tab(0);
                    nav.set_enabled(ModelRc::new(VecModel::from(vec![
                        false, false, false, false, true, false, false, false, false, false,
                    ])));
                    nav.set_bar(ModelRc::new(VecModel::from(vec![4])));
                    nav.set_extra(ModelRc::default());
                }
                2 => {
                    tap(28., 52.);
                    assert_eq!(ui.global::<Prof>().get_screen(), 1, "пропал вход в профиль");
                    ui.global::<Prof>().set_screen(5);
                    ui.global::<Prof>().set_checking_update(true);
                    ui.global::<Prof>()
                        .set_update_status("Проверяем обновления…".into());
                }
                3 => {
                    let snap = win.take_snapshot().unwrap();
                    assert!(!snap.as_bytes().is_empty());
                    tap(28., 52.);
                    assert_eq!(ui.global::<Prof>().get_screen(), 2);
                    // Скрылась клавиатура. Первое нажатие в освободившейся
                    // области должно сразу попасть на вкладку, даже с анимациями.
                    let taller = y + 168.;
                    win.dispatch_event(WindowEvent::Resized {
                        size: slint::LogicalSize::new(x, taller),
                    });
                    selected.set(-1);
                    tap(x * 0.50, taller - 36.);
                    assert_eq!(
                        selected.get(), 4,
                        "закрытая панель забрала нажатие при изменении высоты"
                    );
                    println!("{w}×{h} · лайки, меню, профиль, обновления и изменение высоты прошли");
                    slint::quit_event_loop().unwrap();
                }
                _ => {}
            }
            tick += 1;
        },
    );
    slint::run_event_loop().unwrap();
}

/// Нажимаем кнопки в настоящей разметке и подставляем ответы сервиса и установщика.
fn check_updates(ui: &App, w: u32, h: u32) {
    ui.set_system_motion(false);
    ui.global::<T>().set_dark(w < 420);
    ui.global::<T>().set_amoled(w == 320);
    ui.global::<Now>().set_has_track(true);
    let prof = ui.global::<Prof>();
    prof.on_release_lines(|text| ModelRc::new(VecModel::from(history::lines(&text))));
    prof.set_screen(5);
    prof.set_auto_check(false);
    prof.set_auto_wifi(false);
    prof.set_version("1.8.2".into());
    prof.set_history(ModelRc::new(VecModel::from(vec![ReleaseNote {
        platform: "android".into(),
        version: "1.8.2".into(),
        notes: "• Windows: Описание выпуска на ПК\n• Общее: Изменения на обеих платформах".into(),
    }])));
    let action = Rc::new(Cell::new(""));
    let record = |name| {
        let action = action.clone();
        move || action.set(name)
    };
    prof.on_check_update(record("проверить"));
    ui.global::<News>().on_dismiss({
        let hide = record("скрыть");
        move |id| {
            assert_eq!(id, "what-new");
            hide();
        }
    });
    prof.on_set_release_alerts({
        let action = action.clone();
        move |enabled| {
            action.set(if enabled {
                "включить"
            } else {
                "выключить"
            })
        }
    });
    prof.on_cancel_update(record("отменить"));
    prof.on_install_ready(record("установить"));
    prof.on_changed(record("сохранить"));
    prof.on_link({
        let action = action.clone();
        move |link| {
            assert_eq!(link.as_str(), "update");
            action.set("история");
        }
    });
    prof.on_download_update({
        let action = action.clone();
        move |patch| action.set(if patch { "патч" } else { "APK" })
    });
    prof.on_pick_update({
        let action = action.clone();
        move |patch| {
            action.set(if patch {
                "открыть патч"
            } else {
                "открыть APK"
            })
        }
    });
    let weak = ui.as_weak();
    ui.show().unwrap();
    slint::Timer::single_shot(Duration::from_millis(100), move || {
        let ui = weak.unwrap();
        let win = ui.window();
        let prof = ui.global::<Prof>();
        let tap = |x, y| {
            let _ = win.take_snapshot().unwrap();
            gesture(win, (x, y), (x, y));
            action.replace("")
        };
        let x = w as f32;
        // На телефоне нижняя панель занимает 64 px, мини-плеер с отступом ещё 84.
        let bottom = h as f32 - 64. - 84.;
        let primary = || tap(x / 2., bottom - 30.);

        // Сразу под заголовком версии после сворачивания появляется ссылка на все выпуски.
        let art_height = (x * 0.61).min(((bottom - 80.) * 0.415).clamp(160., 246.));
        let snapshot = win.take_snapshot().unwrap();
        assert!(
            snapshot.as_slice()[80 * w as usize..(24 + art_height as usize) * w as usize]
                .iter()
                .any(|p| p.r.abs_diff(p.b) > 60 || p.g.abs_diff(p.r) > 60),
            "не отрисован цветной фон обновлений"
        );
        // Шкала проходит на 8 px правее отступа в 16 px. Заголовок ряда занимает 56 px.
        let row_height = 56.;
        let release = 24. + art_height + 42. + row_height / 2.;
        let link = || tap(x / 2., release + row_height);
        assert_eq!(link(), "", "описание текущего выпуска должно быть раскрыто");
        tap(x / 2., release);
        assert_eq!(link(), "история", "описание выпуска не свернулось");
        tap(x / 2., release);
        assert_eq!(link(), "", "описание выпуска не открылось повторно");

        let news = ui.global::<News>();
        news.set_items(ModelRc::new(VecModel::from(vec![Bulletin {
            id: "what-new".into(),
            title: "Что нового".into(),
            ..Default::default()
        }])));
        let notice = 24. + art_height + 12. + 23.;
        tap(x / 2., notice);
        assert!(news.get_open(), "объявление не открылось");
        news.set_open(false);
        assert_eq!(tap(x - 39., notice), "скрыть");
        assert!(!news.get_open(), "крестик не должен открывать объявление");
        news.set_items(ModelRc::default());

        tap(x / 2., release);
        tap(x - 28., 52.);
        assert_eq!(prof.get_screen(), 9, "настройки обновлений");
        assert_eq!(tap(x / 2., 160.), "сохранить");
        assert!(prof.get_auto_check(), "автопроверка не включилась");
        prof.set_release_alerts(false);
        assert_eq!(tap(x / 2., 250.), "включить");
        prof.set_release_alerts(true);
        assert_eq!(tap(x / 2., 250.), "выключить");
        assert!(
            !prof.get_auto_wifi(),
            "уведомления изменили настройку Wi-Fi"
        );
        assert_eq!(tap(x / 2., 343.), "сохранить");
        assert!(prof.get_auto_wifi(), "автозагрузка по Wi-Fi не включилась");
        assert_eq!(tap(x / 2., 160.), "сохранить");
        assert!(!prof.get_auto_check());
        tap(28., 52.);
        assert_eq!(prof.get_screen(), 5, "возврат со страницы автообновления");
        assert_eq!(link(), "история", "настройки сбросили свёрнутое описание");
        for (col, file) in [(0.25, "открыть патч"), (0.75, "открыть APK")] {
            tap(x - 28., 52.);
            assert_eq!(tap(x * col, 288.), file);
            assert_eq!(prof.get_screen(), 5, "возврат после выбора файла");
        }
        assert_eq!(primary(), "проверить");
        prof.set_checking_update(true);
        assert_eq!(primary(), "", "повторное нажатие во время проверки");
        prof.set_checking_update(false);
        prof.set_update_current(true);
        assert_eq!(primary(), "проверить", "повтор при актуальной версии");
        prof.set_update_current(false);
        prof.set_update_error(true);
        prof.set_update_status("Не удалось проверить обновления".into());
        assert_eq!(primary(), "проверить", "повтор после ошибки сети");
        prof.set_update_error(false);
        prof.set_update_status("Доступна версия 1.8.3".into());
        prof.set_update_version("1.8.3".into());
        prof.set_update_notes("• Изменение с длинным описанием\n".repeat(24).into());
        prof.set_apk_size("13,4 МБ".into());
        assert_eq!(primary(), "APK", "для этой версии нет патча");
        prof.set_patch_size("10,9 МБ".into());
        assert_eq!(tap(x - 76., 52.), "проверить", "перепроверка выпуска");
        assert_eq!(primary(), "патч", "по умолчанию выбран патч");
        let segment = bottom - 90.;
        tap(x * 0.75, segment);
        assert!(prof.get_full_update(), "выбор полного APK");
        assert_eq!(primary(), "APK");
        tap(x * 0.25, segment);
        assert!(!prof.get_full_update(), "возврат к патчу");
        prof.set_downloading(true);
        prof.set_update_cancellable(true);
        prof.set_update_progress(62);
        assert_eq!(primary(), "отменить");
        prof.set_update_cancellable(false);
        assert_eq!(primary(), "", "установка до окончания проверки файла");
        prof.set_downloading(false);
        prof.set_update_ready(true);
        assert_eq!(primary(), "установить");

        // Локальный APK может быть новее публикации на GitHub.
        prof.set_update_version("".into());
        prof.set_update_notes("".into());
        prof.set_apk_size("".into());
        prof.set_patch_size("".into());
        assert_eq!(primary(), "установить", "потерян готовый локальный файл");
        ui.global::<Now>().set_has_track(false);
        assert_eq!(
            tap(x / 2., h as f32 - 80. - 30.),
            "установить",
            "без мини-плеера"
        );
        prof.set_update_ready(false);
        tap(28., 52.);
        assert_eq!(prof.get_screen(), 2, "возврат в настройки");

        // Если входили через ярлык, системная кнопка «Назад» должна вернуть в профиль.
        prof.set_screen(1);
        tap(x * 5. / 6., 351.);
        assert_eq!(prof.get_screen(), 5, "ярлык обновлений в профиле");
        tap(x - 28., 52.);
        assert_eq!(prof.get_screen(), 9);
        ui.invoke_refocus();
        for expected in [5, 1] {
            win.dispatch_event(WindowEvent::KeyPressed {
                text: slint::platform::Key::Back.into(),
            });
            win.dispatch_event(WindowEvent::KeyReleased {
                text: slint::platform::Key::Back.into(),
            });
            assert_eq!(prof.get_screen(), expected, "системная кнопка «Назад»");
        }
        // После установки видна одна актуальная версия и более ранние выпуски.
        let note = |version: &str| ReleaseNote {
            platform: "android".into(),
            version: version.into(),
            notes: "Описание выпуска".into(),
        };
        ui.global::<Now>().set_has_track(true);
        prof.set_screen(5);
        prof.set_version("1.9.2".into());
        prof.set_history(ModelRc::new(VecModel::from(vec![
            note("1.9.2"),
            note("1.9.1"),
            note("1.9"),
        ])));
        let row = |index: usize| release + index as f32 * row_height;
        let marker = |index| row(index).round() as usize * w as usize + 16 + 8;
        tap(x / 2., row(0));
        let shot = win.take_snapshot().unwrap();
        let pixels = shot.as_slice();
        assert_ne!(pixels[marker(0)], pixels[marker(1)]);
        assert_eq!(pixels[marker(1)], pixels[marker(2)], "две установленные версии");
        assert_eq!(tap(x / 2., row(3)), "история");

        // Обновление с тем же номером не добавляет дубликат на шкалу.
        prof.set_update_version("1.9.2".into());
        prof.set_update_notes("Описание исправления".into());
        prof.set_apk_size("14 МБ".into());
        tap(x / 2., row(0));
        assert_eq!(tap(x / 2., row(3)), "история", "повтор версии на шкале");
        prof.set_update_version("".into());
        prof.set_apk_size("".into());
        let _ = win.take_snapshot().unwrap();

        // Сценарий с пропуском обновлений. Проверяем каждую строку по её
        // положению и возможности раскрыть описание отдельно от соседней.
        prof.set_version("1.8.3".into());
        prof.set_history(ModelRc::new(VecModel::from(vec![note("1.8.3")])));
        prof.set_intermediate(ModelRc::new(VecModel::from(vec![
            note("1.9.1"),
            note("1.9"),
        ])));
        prof.set_update_version("1.9.2".into());
        prof.set_apk_size("14 МБ".into());
        tap(x / 2., row(0)); // Свернуть описание доступного обновления перед сравнением меток.
        let shot = win.take_snapshot().unwrap();
        let pixels = shot.as_slice();
        assert_ne!(pixels[marker(0)], pixels[marker(1)]);
        assert_eq!(pixels[marker(1)], pixels[marker(2)]);
        assert_ne!(pixels[marker(2)], pixels[marker(3)]);
        for i in [1, 2] {
            tap(x / 2., row(i));
            let expanded = win.take_snapshot().unwrap();
            assert_ne!(pixels[marker(3)], expanded.as_slice()[marker(3)]);
            tap(x / 2., row(i));
            let closed = win.take_snapshot().unwrap();
            assert_eq!(pixels[marker(3)], closed.as_slice()[marker(3)]);
        }
        println!("{w}×{h} · настройки обновлений, патч, APK, отмена и установка прошли");
        slint::quit_event_loop().unwrap();
    });
    slint::run_event_loop().unwrap();
}

// Проверяем действия по координатам в настоящем дереве Slint. В тесте нет
// служебных свойств, которые могли бы открыть экран в обход касания.
// Панель трека сохраняет один якорь до и после прихода рекомендаций.
fn track_y(h: u32, playing: bool) -> f32 {
    let area = h as f32 - 64.;
    let free = area - 24.;
    let wheel = area - (free * 0.26).clamp(142., 202.);
    wheel - (free * 0.16).clamp(if playing { 106. } else { 68. }, 138.)
}

/// Регистрирует обращения самой разметки. Контроль одних запросов обложек
/// не обнаружит создание невидимых компонентов для всех 500 строк.
#[derive(Default)]
struct ObservedRows {
    seen: std::cell::RefCell<std::collections::BTreeSet<usize>>,
    notify: slint::ModelNotify,
}

impl slint::Model for ObservedRows {
    type Data = Row;

    fn row_count(&self) -> usize { 500 }

    fn row_data(&self, index: usize) -> Option<Row> {
        if index >= self.row_count() { return None; }
        self.seen.borrow_mut().insert(index);
        Some(Row::default())
    }

    fn model_tracker(&self) -> &dyn slint::ModelTracker {
        &self.notify
    }
}

impl ObservedRows {
    fn check(&self, expected: usize) {
        let seen = self.seen.take();
        assert!(seen.contains(&expected), "нет видимой строки {expected}");
        assert!(seen.len() <= 24, "запрошено {} строк за один показ", seen.len());
    }
}

fn check_controls(ui: &App, w: u32, h: u32) {
    ui.set_wave_ready(true);
    ui.set_tab(0);
    ui.set_system_motion(false);
    let prof = ui.global::<Prof>();
    prof.set_wave_motion(true);
    prof.set_eq_on(true);
    prof.set_eq_gains(ModelRc::new(VecModel::from(vec![0.; 10])));
    prof.set_eq_presets(ModelRc::new(VecModel::from(vec![
        "Своя настройка".into(),
        "По умолчанию".into(),
    ])));
    let band = Rc::new(Cell::new((-1, 0.)));
    prof.on_eq_band({
        let band = band.clone();
        move |i, value| band.set((i, value))
    });
    let signal = Rc::new(Cell::new(""));
    let now = ui.global::<Now>();
    now.set_wave_retry(true);
    let jump = Rc::new(Cell::new(-1));
    now.on_jump({
        let jump = jump.clone();
        move |i| jump.set(i)
    });
    now.on_retry_lyrics({
        let signal = signal.clone();
        move || signal.set("повтор текста")
    });
    let queue_rows = Rc::new(ObservedRows::default());
    let playlists = Rc::new(ObservedRows::default());
    let mut queue_step = 0;
    let mut scrolled = (0, 0);
    let queue_window = Rc::new(Cell::new((0, 0)));
    now.on_queue_window({
        let range = queue_window.clone();
        move |first, end| range.set((first, end))
    });
    let playlist_window = Rc::new(Cell::new((0, 0)));
    now.on_playlist_window({
        let range = playlist_window.clone();
        move |first, end| range.set((first, end))
    });
    let picked = Rc::new(Cell::new(-1));
    ui.global::<Pages>().on_pick({
        let picked = picked.clone();
        move |i| picked.set(i)
    });
    let sleep = Rc::new(Cell::new((0, false)));
    now.on_start_timer({
        let sleep = sleep.clone();
        move |minutes, end| sleep.set((minutes, end))
    });
    now.on_stop_timer({
        let signal = signal.clone();
        move || signal.set("остановка таймера")
    });
    now.on_toggle_repeat({
        let signal = signal.clone();
        move || signal.set("повтор")
    });
    now.on_toggle_shuffle({
        let signal = signal.clone();
        move || signal.set("перемешать")
    });
    now.on_set_quality({
        let signal = signal.clone();
        move |i| {
            assert_eq!(i, 3, "экономичное качество");
            signal.set("качество");
        }
    });
    now.on_play_pause({
        let signal = signal.clone();
        move || signal.set("пуск")
    });
    now.on_back_to_wave({
        let signal = signal.clone();
        move || signal.set("волна")
    });
    now.on_like({
        let signal = signal.clone();
        move || signal.set("лайк")
    });
    ui.global::<Pages>().on_search_edited({
        let signal = signal.clone();
        move |query| {
            if query.is_empty() {
                signal.set("очистка");
            }
        }
    });

    let weak = ui.as_weak();
    ui.show().unwrap();
    let x = w as f32;
    let y = h as f32;
    let timer = slint::Timer::default();
    let mut tick = 0;
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(95), move || {
        let ui = weak.unwrap();
        let now = ui.global::<Now>();
        let prof = ui.global::<Prof>();
        let pages = ui.global::<Pages>();
        let win = ui.window();
        let _ = win.take_snapshot().unwrap();
        let tap = |x, y| gesture(win, (x, y), (x, y));
        let row = track_y(h, ui.get_started() && now.get_has_track()) + 28.;
        let margin = (x * 0.055).clamp(16., 24.);
        let top = 24. + ((y - 600.) * 0.32).clamp(60., 104.);
        let base = top + (x - 2. * margin).min(y - top - 304.);
        // Центры крайних зон находятся в 40 dp от края. Границы касания
        // должны оставаться на месте даже при смене значка или подписи.
        let center = |i: usize| 40. + (x - 80.) * i as f32 / 4.;
        let tool = |i, dx| tap(center(i) + dx, base + 262.);
        let open_timer = || tool(1, 0.);
        match tick {
            0 => {
                assert!(!ui.global::<T>().get_motion() && !ui.get_wave_moving());
                tap(x / 2., row);
                assert_eq!(signal.replace(""), "пуск", "повтор после ошибки волны");
                now.set_wave_retry(false);
                ui.set_started(true);
                now.set_has_track(true);
                now.set_title("Проверка".into());
                now.set_pill("А".into());
            }
            1 => {
                assert!(ui.get_progress_bar_width() > 0., "ширина статичной полосы");
                tap(x / 2. + 14., 52.);
                assert_eq!(signal.replace(""), "волна");
                tap(x - 47., row);
                assert_eq!(signal.replace(""), "лайк");
                tap(x / 2., row);
            }
            2 => {
                assert_eq!(ui.get_progress_bar_width(), 0., "точная позиция в плеере");
                assert!(ui.get_details_visible() && !ui.get_lyrics_visible());
                assert!(!ui.get_portrait_visible(), "фото за плеером не нужно");
                tool(2, 0.);
                assert!(!now.get_lyrics_mode(), "нет текста — кнопка недоступна");
                now.set_has_lyrics(true);
                for mode in [0, 1, 2] {
                    now.set_repeat(mode);
                    now.set_shuffle(mode == 1);
                    now.set_timer_on(mode == 1);
                    let img = win.take_snapshot().unwrap();
                    // Сравниваем видимые контуры. У старых иконок рамки были
                    // одинаковыми, но пустые поля внутри отличались вдвое.
                    for i in 0..5 {
                        let cx = center(i).round() as i32;
                        let cy = (base + 262.).round() as i32;
                        let active = (i == 0 && mode != 0) || (matches!(i, 1 | 4) && mode == 1);
                        let (mut left, mut right, mut top, mut bottom) = (13, -13, 13, -13);
                        for dy in -12..12 {
                            for dx in -12..12 {
                                let p = img.as_slice()[((cy + dy) * w as i32 + cx + dx) as usize];
                                if (p.r.min(p.g) < 128) == active {
                                    left = left.min(dx);
                                    right = right.max(dx);
                                    top = top.min(dy);
                                    bottom = bottom.max(dy);
                                }
                            }
                        }
                        let size = (right - left).max(bottom - top) + 1;
                        assert!((18..=21).contains(&size), "значок {i}, режим {mode}, размер {size}");
                        assert!((left + right + 1).abs() <= 3 && (top + bottom + 1).abs() <= 3,
                            "значок {i} сместился в режиме {mode}");
                    }
                    for dx in [-21., 21.] {
                        tool(0, dx);
                        assert_eq!(signal.replace(""), "повтор", "режим {mode}, сдвиг {dx}");
                        tool(4, dx);
                        assert_eq!(signal.replace(""), "перемешать", "режим {mode}, сдвиг {dx}");
                    }
                }
                now.set_repeat(0);
                tool(2, 0.);
                assert!(ui.get_lyrics_visible(), "текст доступен на паузе");
                ui.set_foreground(false);
                assert!(!ui.get_details_visible() && !ui.get_lyrics_visible());
                ui.set_foreground(true);
                now.set_lyrics_failed(true);
                let _ = win.take_snapshot().unwrap();
                tap(x / 2., (top + base) / 2. + 43.);
                assert_eq!(signal.replace(""), "повтор текста");
                now.set_lyrics_failed(false);
                tap(x - 24., 48.);
                assert!(ui.get_queue_visible(), "кнопка очереди");
                assert!(!ui.get_details_visible() && !ui.get_lyrics_visible());
                now.set_queue(ModelRc::from(queue_rows.clone()));
            }
            3 => {
                let (first, end) = queue_window.get();
                queue_step += 1;
                match queue_step {
                    1 => {
                        queue_rows.check(0);
                        assert_eq!(first, 0);
                        assert!((3..20).contains(&end), "окно обложек {first}..{end}");
                        win.dispatch_event(WindowEvent::PointerScrolled {
                            position: LogicalPosition::new(x / 2., y / 2.),
                            delta_x: 0.,
                            delta_y: -180. * 68.,
                        });
                        return;
                    }
                    2 => {
                        queue_rows.check(182);
                        assert!(first > 0 && end - first < 20);
                        scrolled = (first, end);
                        ui.set_foreground(false);
                        return;
                    }
                    3 => {
                        assert_eq!((first, end), (0, 0), "обложки очереди в фоне");
                        ui.set_foreground(true);
                        return;
                    }
                    _ => assert_eq!((first, end), scrolled, "потеря позиции очереди"),
                }
                tap(x / 2., 72. + 168. + 68. * 2. + 32.);
                assert_eq!(jump.get(), 182, "индекс трека после прокрутки и возврата");
                assert!(!ui.get_queue_visible() && ui.get_lyrics_visible());
                now.set_lyrics_mode(false);
                tap(24., 48.);
                assert!(!ui.get_details_visible());
                now.set_has_track(false);
                ui.set_started(false);
                ui.set_system_motion(true);
                prof.set_saving(true);
            }
            4 => {
                assert!(!ui.global::<T>().get_motion() && !ui.get_wave_moving());
                prof.set_allow_motion(true);
            }
            5 => {
                assert!(ui.global::<T>().get_motion() && ui.get_wave_moving());
                ui.set_system_motion(false);
                tap(28., 52.);
                assert_eq!(prof.get_screen(), 1);
            }
            6 => {
                tap(x / 6., 351.);
                assert_eq!(prof.get_screen(), 4, "ярлык эквалайзера");
            }
            7 => {
                tap(x - 44., 250.);
                assert_eq!(band.get(), (4, 0.5), "точный шаг усиления");
                let pos = 20. + (x - 40.) * 0.45;
                gesture(win, (pos, 390.), (pos, 318.));
                assert_eq!(band.get().0, 4);
                assert!(band.get().1 > 0.5, "перетаскивание ползунка");
                let before = band.get();
                win.dispatch_event(WindowEvent::PointerMoved {position: LogicalPosition::new(pos, 362.)});
                assert_eq!(before, band.get(), "касание уже отпущено");
                tap(28., 52.);
                assert_eq!(prof.get_screen(), 1, "после ярлыка возвращаемся в профиль");
            }
            8 => {
                tap(x / 2., 246.);
                assert_eq!(prof.get_screen(), 2);
            }
            9 => {
                tap(72., 104.);
                assert!(prof.get_settings_y() < -400., "быстрый переход к оформлению");
            }
            10 => {
                tap(x - 28., 52.);
                assert_eq!(prof.get_settings_y(), 0.);
            }
            11 => {
                tap(x / 2., 208.);
                assert_eq!(prof.get_screen(), 3);
            }
            12 => {
                tap(28., 52.);
                assert_eq!(prof.get_screen(), 2, "обычный переход из настроек");
                prof.set_screen(0);
                pages.set_shown(true);
                pages.set_query("Тест".into());
                pages.set_page(PPage {search:true, ..Default::default()});
            }
            13 => {
                tap(x - 38., 52.);
                assert!(pages.get_query().is_empty());
                assert_eq!(signal.get(), "очистка");
                assert!(ui.get_light_status() && ui.get_light_navigation());
                pages.set_shown(false);
                ui.set_started(true);
                now.set_has_track(true);
            }
            14 => {
                tap(x / 2., row);
            }
            15 => {
                assert!(!ui.get_light_status() && !ui.get_light_navigation());
                tool(3, 0.);
                let _ = win.take_snapshot().unwrap();
                tap(x / 2., y - 54.);
                assert_eq!(signal.replace(""), "качество", "четвёртая кнопка открывает качество звука");
                tap(24., 36.);
                let _ = win.take_snapshot().unwrap();
                open_timer();
            }
            16 => {
                assert!(!ui.get_light_status() && ui.get_light_navigation());
                let radius = (x / 2. - 48.).min(132.);
                let center = y - 128. - radius;
                // Ведём от 15 минут к 30. Жест направлен вниз, но шторка должна остаться открытой.
                gesture(win, (x / 2. + radius, center), (x / 2., center + radius));
                tap(x / 2. + 32., center + 32.);
                tap(x / 2., y - 44.);
                assert_eq!(sleep.get(), (45, false), "циферблат и шаг 15 минут");
            }
            17 => open_timer(),
            18 => {
                let height = 282. + 2. * (x / 2. - 48.).min(132.);
                tap(x - 44., y - height + 90.);
            }
            19 => {
                tap(x / 2., y - 44.);
                assert!(sleep.get().1, "таймер до конца трека");
                now.set_timer_on(true);
                now.set_timer_left("1:02:03".into());
                let _ = win.take_snapshot().unwrap();
                open_timer();
                let _ = win.take_snapshot().unwrap();
                tap(x / 2., y - 44.);
                assert_eq!(signal.replace(""), "остановка таймера", "повторное открытие активного таймера");
                now.set_timer_on(false);
                now.set_playlists(ModelRc::from(playlists.clone()));
                pages.set_pick_open(true);
            }
            20 => {
                playlists.check(0);
                let (first, end) = playlist_window.get();
                assert_eq!(first, 0);
                assert!((3..20).contains(&end), "лишние обложки плейлистов: {end}");
                win.dispatch_event(WindowEvent::PointerScrolled {
                    position: LogicalPosition::new(x / 2., y / 2.),
                    delta_x: 0.,
                    delta_y: -720.,
                });
            }
            21 => {
                playlists.check(12);
                let (first, end) = playlist_window.get();
                assert!(first > 0 && end - first < 20, "окно плейлистов {first}..{end}");
                tap(x / 2., 24. + 76. + 72. * 2. + 36.);
                assert_eq!(picked.get(), 12, "индекс плейлиста после прокрутки");
                assert!(!pages.get_pick_open());
            }
            22 => {
                now.set_artwork(false);
            }
            23 => {
                assert_eq!(playlist_window.get(), (0, 0), "окно должно освободить обложки");
                println!("{w}×{h} · волна, лайк, очередь, плейлисты, анимация, эквалайзер, настройки, таймер и поиск прошли");
                slint::quit_event_loop().unwrap();
            }
            _ => {}
        }
        tick += 1;
    });
    slint::run_event_loop().unwrap();
}

/// Без сети рисуем тот же текст и те же цветные арки, что и на Android.
/// Замер по пикселям ловит и асимметричные поля, и сдвиги текста в компоновщике.
fn check_wave(ui: &App, w: u32, h: u32) {
    ui.set_tab(0);
    ui.set_system_motion(false);
    ui.global::<Nav>()
        .set_bar(ModelRc::new(VecModel::from(vec![0, 3, 4])));
    let now = ui.global::<Now>();
    now.set_has_track(true);
    now.on_saved(|key, _| key == "saved");
    let event = Rc::new(Cell::new(""));
    let like = event.clone();
    now.on_like(move || like.set("лайк"));
    let next = event.clone();
    now.on_next(move || next.set("дальше"));
    let prev = event.clone();
    now.on_prev(move || prev.set("назад"));
    let weak = ui.as_weak();
    ui.show().unwrap();
    slint::Timer::single_shot(Duration::from_millis(100), move || {
        let ui = weak.unwrap();
        let now = ui.global::<Now>();
        let win = ui.window();
        for started in [false, true] {
            let row = track_y(h, started).round() as u32 + 28;
            ui.set_started(started);
            for (name, local, explicit) in [
                ("ИИИ", "", false),
                ("ИИИ", "saved", false),
                ("Suicide by Starlight", "", false),
                ("Suicide by Starlight", "", true),
                ("לילה בעיר ליד הים מעבר לאופק הרחוק", "", true),
                ("Между нами и холодными звёздами было лето", "saved", true),
            ] {
                now.set_local_key(local.into());
                now.set_explicit(explicit);
                now.set_title(name.into());
                let img = win.take_snapshot().unwrap();
                let mut left = w;
                let mut right = 0;
                for y in row - 14..=row + 14 {
                    for x in 0..w {
                        let p = img.as_slice()[(y * w + x) as usize];
                        if p.r.min(p.g).min(p.b).min(p.a) >= 205 {
                            left = left.min(x);
                            right = right.max(x);
                        }
                    }
                }
                assert!(left < right, "нет названия {name}");
                assert!(left >= 64 && right < w - 64, "текст задел кнопки");
                assert!(
                    left.abs_diff(w - 1 - right) <= 6,
                    "название «{name}» сместилось, поля {left} и {}",
                    w - 1 - right
                );
            }
            let point = (w as f32 - 51., row as f32);
            gesture(win, point, point);
            assert_eq!(event.replace(""), "лайк");
            gesture(
                win,
                (w as f32 / 2. + 44., row as f32),
                (w as f32 / 2. - 44., row as f32),
            );
            assert_eq!(event.replace(""), "дальше");
            gesture(
                win,
                (w as f32 / 2. - 44., row as f32),
                (w as f32 / 2. + 44., row as f32),
            );
            assert_eq!(event.replace(""), "назад");
        }

        let mut blobs = blob::Blobs::default();
        let card = WheelCard {
            blob: blobs.get(blob::tint(Some([243, 14, 86]))),
            ..Default::default()
        };
        // Сравниваем область заголовка, кнопки и названия песни до и
        // после загрузки нижнего ряда. Картинка самого ряда в область не входит.
        for started in [false, true] {
            ui.set_started(started);
            ui.set_wheel(ModelRc::default());
            let before = win.take_snapshot().unwrap();
            ui.set_wheel(ModelRc::new(VecModel::from(vec![card.clone(); 4])));
            let after = win.take_snapshot().unwrap();
            let end = (track_y(h, started).round() as usize + 56) * w as usize;
            assert!(before.as_slice()[..end] == after.as_slice()[..end],
                "при появлении рекомендаций сместился верх главной");
        }
        assert!(ui.get_wheel_spacing() * 3. <= w as f32 + 0.01);
        for motion in [false, true] {
            ui.set_system_motion(motion);
            for shift in [0., 0.25, 0.5] {
                ui.set_wheel_offset(ui.get_wheel_home() - shift * ui.get_wheel_spacing());
                let image = win.take_snapshot().unwrap();
                let line = |y: u32| {
                    image.as_slice()[(y * w) as usize..((y + 1) * w) as usize]
                        .iter()
                        .map(|p| p.a)
                        .max()
                        .unwrap()
                };
                assert!(line(h - 128) > 24, "нет арок");
                assert!(line(h - 65) <= 2, "видна полоса над вкладками");
            }
        }
        println!("{w}×{h} · центр названия, лайк, смена трека и затухание арок прошли");
        slint::quit_event_loop().unwrap();
    });
    slint::run_event_loop().unwrap();
}

/// Звук, доступ к шторке, остановка таймера волны и четыре темы.
fn check_signal(ui: &App, w: u32, h: u32) {
    ui.set_tab(0);
    ui.set_started(true);
    let prof = ui.global::<Prof>();
    prof.set_wave_motion(true);
    if w == 320 {
        ui.set_wheel(ModelRc::new(VecModel::from(vec![WheelCard::default(); 4])));
    }
    let now = ui.global::<Now>();
    now.set_has_track(true);
    now.set_signal(TrackSignal {
        codec: "FLAC".into(),
        rate: "44,1 кГц".into(),
        depth: "24 бит".into(),
        channels: "Стерео".into(),
        bitrate: "≈1024 кбит/с".into(),
        origin: "Из кэша".into(),
    });
    let requests = Rc::new(Cell::new(0));
    ui.on_redraw_wave({
        let requests = requests.clone();
        move || requests.set(requests.get() + 1)
    });
    let timer = slint::Timer::default();
    let weak = ui.as_weak();
    let mut first_frame_deadline = std::time::Instant::now();
    let mut tick = 0;
    ui.show().unwrap();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(150),
        move || {
            let ui = weak.unwrap();
            let now = ui.global::<Now>();
            let prof = ui.global::<Prof>();
            let t = ui.global::<T>();
            let win = ui.window();
            let _ = win.take_snapshot().unwrap();
            let tap = |x, y| gesture(win, (x, y), (x, y));
            let x = w as f32;
            let count = requests.replace(0);
            match tick {
                0 => {
                    assert_eq!(count, 0, "таймер работал до создания контекста");
                    assert!(!ui.get_wave_moving());
                    ui.set_wave_ready(true);
                    assert!(ui.get_wave_moving());
                    prof.set_wave_motion(false);
                    assert!(ui.get_wave_transitions() && !ui.get_wave_moving());
                    prof.set_wave_motion(true);
                    assert_eq!(now.get_audio_format(), "FLAC · 44,1 кГц");
                    now.set_remote_device_active(true);
                    assert!(now.get_audio_format().is_empty());
                    now.set_remote_device_active(false);
                    first_frame_deadline = std::time::Instant::now() + Duration::from_secs(2);
                }
                1 => {
                    // После первой тяжёлой отрисовки Slint может сначала вызвать
                    // просроченный тестовый таймер, а уже затем таймер фона.
                    if count == 0 && std::time::Instant::now() < first_frame_deadline {
                        return;
                    }
                    assert!(count > 0, "таймер волны не запустился");
                    let img = win.take_snapshot().unwrap();
                    let pixel = |x: u32, y: u32| img.as_slice()[(y * w + x) as usize];
                    assert!(
                        (28..66).any(|py| (w / 2 - 72..w / 2 + 72).any(|px| {
                            let p = pixel(px, py);
                            p.r > 238 && p.g > 208 && p.b < 40
                        })),
                        "волна перекрыла заголовок"
                    );
                    assert!(pixel(w / 2 - 80, 49).a >= 136, "свет попадает под шапку");
                    // На узком экране проверяем, что метка не исчезла из-за карусели.
                    let label_y = track_y(h, true) + 82.;
                    tap(x / 2., label_y);
                    assert!(!ui.get_wave_transitions(), "шторка качества не открылась");
                }
                2 => {
                    assert_eq!(count, 0, "волна движется под шторкой");
                    ui.set_system_motion(false);
                    tap(24., 36.);
                }
                3 => {
                    ui.set_system_motion(true);
                    assert!(ui.get_wave_moving(), "шторка не закрылась");
                    ui.set_foreground(false);
                }
                4 => {
                    assert_eq!(count, 0, "волна движется в фоне");
                    ui.set_foreground(true);
                    t.set_dark(true);
                    t.set_amoled(true);
                    assert!(!ui.get_wave_moving());
                }
                5 => {
                    assert_eq!(count, 0, "волна движется в AMOLED");
                    assert!(!ui.get_wave_transitions());
                    assert_eq!(t.get_bg().as_argb_encoded(), 0xff000000);
                    assert_eq!(t.get_sheet().as_argb_encoded(), 0xff000000);
                    t.set_amoled(false);
                    assert!(ui.get_wave_moving());
                    ui.set_wave_ready(false);
                    assert!(!ui.get_wave_moving());
                    ui.set_system_motion(false);
                    now.set_signal(TrackSignal::default());
                    assert!(!now.get_has_signal());
                    now.set_has_track(false);
                    prof.set_screen(2);
                }
                6 => tap(70., 104.),
                7 => {
                    // На высоком экране прокрутка может упереться в конец списка
                    // раньше заголовка. Находим кнопки по жёлтым кругам миниатюр.
                    let snap = win.take_snapshot().unwrap();
                    let yellow = |row: u32| {
                        let p = snap.as_slice()[(row * w + w / 2 + 26) as usize];
                        p.r > 240 && p.g > 215 && p.b < 30
                    };
                    let top = (120..h - 100)
                        .find(|&r| yellow(r) && yellow(r + 80))
                        .expect("обе строки тем должны быть видны после перехода");
                    for (id, col, row) in
                        [(3, 0.75, 1.), (1, 0.75, 0.), (2, 0.25, 1.), (0, 0.25, 0.)]
                    {
                        tap(x * col, top as f32 + 14. + row * 80.);
                        assert_eq!(prof.get_theme(), id, "выбор темы на {w}×{h}");
                    }
                    println!("{w}×{h} · качество звука, таймер волны, фон и темы прошли");
                    slint::quit_event_loop().unwrap();
                }
                _ => {}
            }
            tick += 1;
        },
    );
    slint::run_event_loop().unwrap();
}

fn check_stability(ui: &App, w: u32, h: u32) {
    ui.set_system_motion(false);
    let pages = ui.global::<Pages>();
    let now = ui.global::<Now>();
    now.set_has_track(true);
    now.set_title("Ночная музыка".into());
    now.set_artists("Артист".into());
    let blocks = vec![
        PBlock { kind: 22, title: "Мне нравится".into(), ..Default::default() },
        PBlock { kind: 3, rows: ModelRc::new(VecModel::from(vec![PRow::default(); 3])), ..Default::default() },
        PBlock { kind: 2, title: "Любимые исполнители".into(), ..Default::default() },
        PBlock { kind: 12, title: "Разделы коллекции".into(),
            cards: ModelRc::new(VecModel::from(vec![PCard::default(); 8])), ..Default::default() },
        PBlock { kind: 25, title: "Дизлайки".into(), ..Default::default() },
    ];
    pages.set_page(PPage { title: "Коллекция".into(), blocks: ModelRc::new(VecModel::from(blocks)), ..Default::default() });
    let requests = Rc::new(Cell::new(0));
    let calls = requests.clone();
    pages.on_appeared(move |_| calls.set(calls.get() + 1));
    let action = Rc::new(Cell::new(0));
    let last = action.clone();
    pages.on_action(move |_, code| last.set(code));
    ui.show().unwrap();
    let weak = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(32), move || {
        let ui = weak.unwrap();
        let pages = ui.global::<Pages>();
        let prof = ui.global::<Prof>();
        let win = ui.window();
        let draw = || { let _ = win.take_snapshot().unwrap(); };
        draw();
        draw();
        requests.set(0);
        for i in 0..62 {
            let target = -4. * (i as f32);
            pages.set_scroll(target);
            draw();
            assert!((target - pages.get_scroll()).abs() < 0.1, "скачок коллекции на шаге {i}");
        }
        assert_eq!(requests.get(), 0, "повторное создание блоков при прокрутке");
        let pos = pages.invoke_remember_scroll();
        pages.invoke_restore_scroll(Default::default());
        draw();
        pages.invoke_restore_scroll(pos);
        draw();
        assert_eq!(pages.get_scroll(), -244.);
        prof.set_screen(2);
        draw();
        prof.set_settings_y(-212.);
        draw();
        prof.set_cache_mb(128);
        prof.set_music_mb(256);
        prof.set_cache_music(true);
        prof.set_screen(6);
        draw();
        for _ in 0..4 {
            gesture(win, (w as f32 / 2., h as f32 - 176.), (w as f32 / 2., 90.));
            draw();
        }
        // Находим реальную плашку активного лимита, затем нажимаем рядом.
        // Под мини-плеером или при перехвате жестов лимит не изменится.
        let snap = win.take_snapshot().unwrap();
        let cover_x = w * 3 / 8;
        let active = |y: u32| {
            let yellow = |x: u32| {
                let px = snap.as_slice()[(y * w + x) as usize];
                px.r > 210 && px.g > 180 && px.b < 75
            };
            yellow(cover_x - 17) && yellow(cover_x + 17) && !yellow(w * 5 / 8)
        };
        let row = (110..h - 156).rev().find(|&y| active(y) && active(y - 32))
            .expect("кнопки лимита обложек перекрыты") - 16;
        let point = ((w * 5 / 8) as f32, row as f32);
        gesture(win, point, point);
        draw();
        assert_eq!(prof.get_cache_mb(), 256, "не сработал выбор лимита обложек");
        prof.invoke_back();
        draw();
        assert_eq!(prof.get_screen(), 2);
        assert_eq!(prof.get_settings_y(), -212., "сброс при возврате из памяти");
        prof.set_screen(10);
        draw();
        ui.invoke_navigate(true);
        assert_eq!(ui.get_page_shift(), 0., "системный запрет движения");
        ui.set_system_motion(true);
        prof.set_transitions(false);
        ui.invoke_navigate(true);
        assert_eq!(ui.get_page_shift(), 0., "переходы отключены");
        prof.set_transitions(true);
        prof.set_saving(true);
        ui.invoke_navigate(true);
        assert_eq!(ui.get_page_shift(), 0., "режим экономии");
        prof.set_screen(0);
        pages.set_page(PPage {
            title: "Мне нравится".into(),
            blocks: ModelRc::new(VecModel::from(vec![PBlock { kind: 18, text: "likes".into(), ..Default::default() }])),
            ..Default::default()
        });
        pages.invoke_restore_scroll(Default::default());
        draw();
        let tap = |x, code| {
            let point = (x, ui.global::<T>().get_top() + 90.);
            gesture(win, point, point);
            assert_eq!(action.take(), code, "не сработала кнопка очереди");
        };
        tap(150., 6);
        pages.set_saving_likes(true);
        draw();
        tap(150., 8);
        pages.set_download_paused(true);
        draw();
        tap(150., 9);
        tap(w as f32 - 40., 7);
        println!("{w}×{h} · 62 шага коллекции, возврат из кэша, экономия, пауза, продолжение и отмена");
        slint::quit_event_loop().unwrap();
    });
    slint::run_event_loop().unwrap();
}

/// Строки с фиксированным шагом переиспользуются при резком переносе слота.
/// Проверяем реальную цель нажатия после изменения позиции и высоты шапки.
fn check_smart(ui: &App, w: u32, h: u32, mut blocks: Vec<PBlock>) {
    let pages = ui.global::<Pages>();
    let prof = ui.global::<Prof>();
    let picked = Rc::new(Cell::new(None));
    let event = picked.clone();
    pages.on_track(move |b, i| event.set(Some((b, i, false))));
    let event = picked.clone();
    pages.on_menu(move |b, i| event.set(Some((b, i, true))));
    let resumed = Rc::new(Cell::new(None));
    let event = resumed.clone();
    prof.on_continue_saved(move |errors, likes| event.set(Some((errors, likes))));
    let window = Rc::new(Cell::new(None));
    let range = window.clone();
    ui.on_wheel_window(move |first, count| range.set(Some((first, count))));
    blocks.insert(0, PBlock { kind: 18, text: "likes".into(), ..Default::default() });
    blocks.push(PBlock {
        kind: 3, rows: ModelRc::new(VecModel::from(vec![PRow::default(); 5])),
        ..Default::default()
    });
    pages.set_page(PPage {
        title: "Мне нравится".into(), blocks: ModelRc::new(VecModel::from(blocks)),
        ..Default::default()
    });
    let weak = ui.as_weak();
    ui.show().unwrap();
    let mut tick = 0;
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(32), move || {
        let ui = weak.unwrap();
        let pages = ui.global::<Pages>();
        let prof = ui.global::<Prof>();
        let win = ui.window();
        let _ = win.take_snapshot().unwrap();
        let tap = |x, y| {
            let at = (x, ui.global::<T>().get_top() + 56.0 + y);
            gesture(win, at, at);
        };
        match tick {
            0 => {
                assert!(pages.get_fixed_likes());
                assert_eq!(pages.get_like_count(), 805);
                prof.set_queue_likes("Продолжить · 805 · MP3-320".into());
            }
            2 => {
                tap(w as f32 * 0.5, 116.);
                assert_eq!(resumed.take(), Some((false, true)));
                prof.set_queue_likes_retry(true);
                prof.set_queue_likes("Повторить ошибки · 5 · Lossless".into());
            }
            3 => {
                tap(w as f32 * 0.5, 116.);
                assert_eq!(resumed.take(), Some((true, true)));
                pages.set_scroll(-152. - 421. * 76.);
            }
            5 => {
                tap(130., 34.);
                assert_eq!(picked.take(), Some((53, 5, false)));
                tap(w as f32 - 24., 110.);
                assert_eq!(picked.take(), Some((53, 6, true)));
                prof.set_queue_likes("".into());
            }
            7 => {
                assert_eq!(pages.get_scroll(), -100. - 421. * 76.);
                tap(130., 34.);
                assert_eq!(picked.take(), Some((53, 5, false)));
                pages.set_scroll(-100. - 5. * 76.);
            }
            9 => {
                tap(130., 34.);
                assert_eq!(picked.take(), Some((1, 5, false)));
                for offset in 0..62 {
                    let y = -(offset * 15) as f32;
                    pages.set_scroll(y);
                    let _ = win.take_snapshot().unwrap();
                    assert_eq!(pages.get_scroll(), y, "скачок лайков при переходе через шапку");
                }
                pages.set_scroll(0.);
            }
            11 => {
                gesture(win, (164., 410.), (164., 188.));
                assert!(pages.get_scroll() < -140.);
                assert_eq!(picked.take(), None, "свайп открыл трек");
                pages.set_shown(false);
                ui.set_tab(0);
                ui.global::<Now>().set_artwork(true);
                ui.set_wheel(ModelRc::new(VecModel::from(vec![WheelCard::default(); 64])));
                ui.set_wheel_offset(ui.get_wheel_home());
            }
            13 => {
                let (start, count) = window.take().expect("видимая часть карусели не запрошена");
                assert!((4..=8).contains(&count));
                assert!(start <= 64 * 200 + 1 && start + count > 64 * 200 + 1);
                ui.set_wheel_offset(ui.get_wheel_home() - 13. * ui.get_wheel_spacing());
            }
            15 => {
                let (start, count) = window.take().expect("новые карточки не запрошены");
                assert!(start <= 64 * 200 + 14 && start + count > 64 * 200 + 14);
                ui.global::<Now>().set_artwork(false);
                ui.set_wheel_offset(ui.get_wheel_home());
            }
            17 => {
                assert_eq!(window.take(), None, "лишний запрос в режиме экономии");
                ui.global::<Now>().set_artwork(true);
            }
            19 => {
                let (_, count) = window.take().expect("не восстановлены обложки после экономии");
                println!("{w}×{h} · очередь, 805 треков, выбор и меню после перемотки, {count} слотов из 64");
                slint::quit_event_loop().unwrap();
            }
            _ => {}
        }
        tick += 1;
    });
    slint::run_event_loop().unwrap();
}

// События с метками времени создают настоящую инерцию даже при пакетной
// доставке. Проверяем её движение до нажатия и неподвижность под пальцем.
fn check_stop(ui: &App, w: u32, h: u32, mut blocks: Vec<PBlock>) {
    use i_slint_core::input::TouchPhase::{Cancelled, Ended, Moved, Started};
    use i_slint_core::{animations::current_tick, lengths::LogicalPoint, platform::InternalEvent};

    blocks.insert(
        0,
        PBlock {
            kind: 18,
            text: "likes".into(),
            ..Default::default()
        },
    );
    let pages = ui.global::<Pages>();
    pages.set_page(PPage {
        title: "Мне нравится".into(),
        blocks: ModelRc::new(VecModel::from(blocks)),
        ..Default::default()
    });
    let picked = Rc::new(Cell::new(None));
    let event = picked.clone();
    pages.on_track(move |b, i| event.set(Some((b, i, false))));
    let event = picked.clone();
    pages.on_menu(move |b, i| event.set(Some((b, i, true))));
    let weak = ui.as_weak();
    ui.show().unwrap();
    let mut tick = 0;
    let mut y = 0.;
    let mut offset = 0.;
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(32),
        move || {
            let ui = weak.unwrap();
            let pages = ui.global::<Pages>();
            let win = ui.window();
            let top = ui.global::<T>().get_top() + 56.;
            let x = w as f32 * 0.42;
            let menu = w as f32 - 24.;
            let touch = |phase, x, y, ago| {
                win.dispatch_event(WindowEvent::internal(InternalEvent::Touch {
                    id: 0,
                    position: LogicalPoint::new(x, top + y),
                    phase,
                    event_time: Some(current_tick() - Duration::from_millis(ago)),
                    history: Default::default(),
                }));
            };
            let fling = || {
                touch(Started, x, 320., 72);
                for step in 1..=9 {
                    touch(Moved, x, 320. - step as f32 * 24., 72 - step * 8);
                }
                touch(Ended, x, 104., 0);
                pages.get_scroll()
            };
            let row_center = || (pages.get_scroll() + 38.).rem_euclid(76.) + 100.;
            let assert_stopped = |at| {
                assert_eq!(picked.get(), None, "остановка вызвала действие строки");
                assert_eq!(pages.get_scroll(), at, "список сдвинулся под пальцем");
            };
            match tick {
                4 | 26 | 28 | 30 => {
                    let _ = win.take_snapshot().unwrap();
                    offset = fling();
                    assert!(offset < -150.);
                }
                5 | 27 | 29 | 31 => {
                    assert!(
                        pages.get_scroll() < offset - 1.,
                        "нет инерции перед касанием"
                    );
                    y = row_center();
                    touch(Started, if tick == 27 { menu } else { x }, y, 0);
                    offset = pages.get_scroll();
                    if tick == 27 {
                        // У края EdgeSwipeGuard передаёт короткое касание
                        // только при отпускании. Проверяем результат передачи.
                        touch(Ended, menu, y, 0);
                        assert_eq!(picked.get(), None, "остановка открыла меню");
                        touch(Started, menu, y, 0);
                        touch(Ended, menu, y, 0);
                        assert!(matches!(picked.take(), Some((_, _, true))));
                    } else if tick == 29 {
                        touch(Moved, x, y + 55., 0);
                        assert!(pages.get_scroll() > offset + 40., "потерян обратный свайп");
                        touch(Ended, x, y + 55., 0);
                    } else if tick == 31 {
                        touch(Cancelled, x, y, 0);
                        assert_stopped(offset);
                        touch(Started, x, y, 0);
                        touch(Ended, x, y, 0);
                        assert!(matches!(picked.take(), Some((_, _, false))));
                        pages.set_scroll(-100. - 800. * 76.);
                    }
                }
                33 => {
                    // На нижней границе остаточная скорость обнуляется за один кадр.
                    offset = fling();
                }
                36 => {
                    assert_eq!(pages.get_scroll(), offset);
                    let center = row_center();
                    touch(Started, x, center, 0);
                    touch(Ended, x, center, 0);
                    assert!(
                        matches!(picked.take(), Some((_, _, false))),
                        "потерян тап на границе"
                    );
                    println!(
                        "{w}×{h} · остановка, меню, обратный свайп, отмена и тап на границе прошли"
                    );
                    slint::quit_event_loop().unwrap();
                }
                6..=23 => {
                    if tick == 6 {
                        touch(Moved, x, y + 3., 0);
                    }
                    assert_stopped(offset);
                }
                24 => {
                    touch(Ended, x, y, 0);
                    assert_stopped(offset);
                    touch(Started, x, y, 0);
                    touch(Ended, x, y, 0);
                    let row = ((y - offset - 100.) / 76.).floor() as i32;
                    assert_eq!(picked.take(), Some((1 + row / 8, row % 8, false)));
                }
                _ => {}
            }
            tick += 1;
        },
    );
    slint::run_event_loop().unwrap();
}

/// Загружаем свежий локальный кэш через рабочий контроллер без обращения к сети.
/// Все файлы лежат во временной папке этого запуска, отдельно от профиля.
fn check_news(ui: &App, w: u32, h: u32) {
    use serde_json::json;
    use slint::Model;
    use yamusic_core::config;
    let base = std::env::temp_dir().join(format!("news-test-{}", std::process::id()));
    std::fs::create_dir(&base).unwrap();
    config::init(base.clone(), base.clone(), config::Secrets::noop());
    let first = json!({
        "id":"desktop","title":"Теперь и на ПК","kind":"news","action":"history",
        "html":"<p>Слушай <b>Мою волну</b> на Windows. Лайки и плейлисты уже в коллекции.</p><blockquote>Войди с тем же Яндекс ID, что и на телефоне.</blockquote>"
    });
    let second = json!({
        "id":"help","title":"Что нового","kind":"info","action":"updates",
        "html":"<p>Слушай <i>свою музыку</i> где удобно.</p>".repeat(22)
    });
    let data = json!({
        "checked":config::now_secs(),"etag":"test",
        "notice":{"enabled":true, "items":[first,second]}
    });
    std::fs::write(
        base.join("announcement-v2.json"),
        serde_json::to_vec(&data).unwrap(),
    )
    .unwrap();
    ui.set_tab(0);
    ui.set_wave_ready(true);
    ui.global::<T>().set_dark(w < 420);
    ui.global::<T>().set_amoled(w == 320);
    ui.set_system_motion(w == 390);
    ui.global::<Prof>().set_wave_motion(true);
    ui.global::<Nav>()
        .set_bar(ModelRc::new(VecModel::from(vec![0, 3, 4])));
    ui.global::<Now>()
        .on_play_pause(|| panic!("нажатие прошло сквозь окно"));
    ui.global::<Pages>().set_shown(true);
    announcements::bind(ui, false, |_| panic!("переход без нажатия"));
    let weak = ui.as_weak();
    ui.show().unwrap();
    let timer = slint::Timer::default();
    let mut tick = 0;
    let dir = base.clone();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(170),
        move || {
            let ui = weak.unwrap();
            let news = ui.global::<News>();
            let win = ui.window();
            let snapshot = win.take_snapshot().unwrap();
            let tap = |x, y| gesture(win, (x, y), (x, y));
            let x = w as f32;
            let y = h as f32;
            let cta = || {
                (0..h)
                    .rev()
                    .find(|row| {
                        let p = snapshot.as_slice()[(row * w + w * 4 / 5) as usize];
                        p.r > 240 && p.g > 212 && p.b < 72
                    })
                    .expect("кнопку не видно") as f32
                    - 24.
            };
            match tick {
                0 => {
                    assert!(news.get_active());
                    assert_eq!(news.get_items().row_count(), 0, "новости отключены");
                    news.invoke_refresh(true);
                }
                3 => {
                    assert_eq!(news.get_items().row_count(), 2);
                    assert_eq!(news.get_pending(), 0);
                    assert!(!news.get_open());
                    news.set_enabled(true);
                }
                8 => {
                    assert!(!news.get_open(), "окно поверх другой страницы");
                    ui.set_foreground(false);
                    ui.global::<Pages>().set_shown(false);
                }
                13 => {
                    assert!(!news.get_active());
                    assert!(!news.get_open(), "окно в фоне");
                    ui.set_foreground(true);
                }
                21 => {
                    assert!(news.get_open(), "автоматическое открытие с главной");
                    assert_eq!(news.get_pending(), -1);
                    assert!(!ui.get_wave_moving(), "фон продолжает рисоваться");
                    assert_eq!(news.get_index(), 0);
                    let top = cta();
                    tap(131., top);
                    assert_eq!(news.get_index(), 1);
                }
                23 => {
                    assert!(cta() > y * 0.81);
                    gesture(win, (x * 0.5, y * 0.72), (x * 0.5, y * 0.35));
                    assert_eq!(news.get_index(), 1);
                }
                24 => {
                    gesture(win, (x * 0.29, 85.), (x * 0.72, 85.));
                    assert_eq!(news.get_index(), 0, "свайп по обложке");
                }
                25 => {
                    assert!(news.get_open());
                    win.dispatch_event(WindowEvent::KeyPressed {
                        text: slint::platform::Key::Back.into(),
                    });
                    assert!(!news.get_open(), "Назад не закрыл окно");
                    ui.set_foreground(false);
                }
                26 => ui.set_foreground(true),
                32 => {
                    assert!(!news.get_open(), "подборка показана повторно");
                    tap(x - 75., 51.);
                    assert!(news.get_open(), "кнопка новостей на главной");
                }
                35 => {
                    let button_y = cta();
                    tap(x * 0.75, button_y);
                    assert!(!news.get_open());
                    assert_eq!(ui.global::<Prof>().get_screen(), 5);
                    news.invoke_dismiss("help".into());
                }
                38 => {
                    assert!(!ui.global::<Prof>().get_notice_history());
                    assert_eq!(news.get_items().row_count(), 1);
                    assert_eq!(news.get_items().row_data(0).unwrap().id, "desktop");
                    let stored = yamusic_core::announcements::load();
                    assert_eq!(stored.presented.len(), 2);
                    assert_eq!(stored.dismissed, ["help"]);
                    assert!(dir.join("presented-notices.json").exists());
                    println!("{w}×{h} · объявления, фон, возврат, переход и скрытие прошли");
                    slint::quit_event_loop().unwrap();
                }
                _ => {}
            }
            tick += 1;
        },
    );
    slint::run_event_loop().unwrap();
    std::fs::remove_dir_all(base).unwrap();
}
