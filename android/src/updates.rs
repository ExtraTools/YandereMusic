//! Проверка выпуска и подготовка установки в открытом клиенте.
//! Фоновая задача Android только уведомляет, файлы и ссылки из Intent не принимаем.
//! Установку запускает пользователь. Android решает, нужно ли второе подтверждение.

pub(crate) mod history;
mod history_feed;
#[path = "../../shared/version.rs"]
mod version;

use crate::{sys, App, Prof, VersionGlyph};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use yamusic_core::config;
use yamusic_core::diagnostics::event;
use yamusic_core::update::{check_android, AndroidAsset, AndroidRelease, AppInfo, Change};

#[derive(Default)]
struct State {
    release: Option<AndroidRelease>,
    checked: Option<Instant>,
    check_id: u64,
    automatic: bool,
    paused: Option<u32>,
    prepared: u32,
    waiting_wifi: bool,
    notice_pending: bool,
}

// Если другой выбранный файл не подошёл, оставляем кнопку установки для
// ранее проверенного APK. Нельзя принять его за более свежий выпуск.
fn ready_after_report(code: i32, prepared: u32, release: Option<u32>) -> bool {
    prepared > 0 && (matches!(code, 2 | 8)
        || (matches!(code, 0 | 3) && release.is_none_or(|build| build == prepared)))
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

const INSTALLED: &str = env!("ANDROID_VERSION_NAME");

// Вызывается до первой автопроверки на потоке загрузки настроек.
// Повторное создание Activity не должно ещё раз записывать версию.
pub fn previous_version() -> &'static str {
    static PREVIOUS: OnceLock<String> = OnceLock::new();
    PREVIOUS.get_or_init(|| {
        version::remember(&config::dir(), INSTALLED, || {
            // Старые выпуски хранили только versionCode последней успешной проверки.
            let cached = std::fs::read(config::cache_dir().join("release-v2.json"))
                .or_else(|_| std::fs::read(config::cache_dir().join("release-v1.json"))).ok();
            let build = cached.as_deref()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(bytes).ok())
                .and_then(|record| record["installed"].as_u64());
            history::previous(build)
        })
    })
}

fn remote_rows(rows: Vec<Change>) -> Vec<crate::ReleaseNote> {
    rows.into_iter().map(|r| crate::ReleaseNote {
        version: r.version.into(), notes: r.notes.into(), platform: r.platform.into(),
    }).collect()
}

// Номер RS меняется только в состоянии клиента. Для патчей и проверки
// подписи всегда используем реальный versionCode установленного пакета.
fn apply_synced(p: &Prof<'_>, rows: Vec<Change>) {
    let Some(first) = rows.first() else { return };
    p.set_version(first.version.as_str().into());
    p.set_installed_glyphs(ModelRc::new(VecModel::from(version::glyphs(INSTALLED, &first.version))));
    p.set_version_info("Номер версии обновился автоматически. Скачивать ничего не нужно.".into());
    let mut list = remote_rows(rows);
    list.extend(history::releases());
    p.set_history(ModelRc::new(VecModel::from(list)));
}

pub fn bind(ui: &App, staged: bool, previous: &str, synced: Vec<Change>) {
    let p = ui.global::<Prof>();
    p.set_installed_glyphs(ModelRc::new(VecModel::from(version::glyphs(previous, INSTALLED))));
    apply_synced(&p, synced);
    p.on_release_lines(|text| ModelRc::new(VecModel::from(history::lines(&text))));
    p.on_check_update(|| check(true));
    p.on_alpha_action(sys::alpha_action);
    p.on_download_update(|patch| download(patch, false));
    p.on_cancel_update(cancel);
    p.on_install_ready(sys::install_ready);
    p.on_pick_update(sys::pick_update);
    if staged && sys::restore_update() {
        p.set_downloading(true);
        p.set_update_status("Проверяем сохранённое обновление…".into());
    } else {
        resume();
    }
}

pub fn changed(enabled: bool, wifi: bool) {
    let active = STATE.with_borrow_mut(|state| {
        state.checked = None;
        state.paused = None;
        state.automatic
    });
    if active && (!enabled || !wifi) {
        cancel();
    } else if enabled {
        resume();
    }
}

// При переходе из системного уведомления нужен ответ GitHub, даже если
// в локальном кэше ещё предыдущий выпуск. Загрузку файла не прерываем.
pub fn open_from_notice(ui: &App) {
    let p = ui.global::<Prof>();
    if p.get_checking_update() || p.get_downloading() {
        STATE.with_borrow_mut(|s| s.notice_pending = true);
    } else {
        check(true);
    }
}

fn refresh_pending() -> bool {
    if STATE.with_borrow_mut(|s| std::mem::take(&mut s.notice_pending)) {
        check(true);
        return true;
    }
    false
}

pub fn resume() {
    if !crate::VISIBLE.load(Ordering::Acquire) {
        return;
    }
    let Some(ui) = crate::ui_weak().and_then(|w| w.upgrade()) else {
        return;
    };
    let p = ui.global::<Prof>();
    if !p.get_auto_check() || p.get_checking_update() || p.get_downloading() {
        return;
    }
    let (due, retry_wifi) = STATE.with_borrow(|state| {
        let age = state.checked.map(|t| t.elapsed()).unwrap_or(Duration::MAX);
        (
            age >= Duration::from_secs(900),
            state.waiting_wifi && p.get_auto_wifi(),
        )
    });
    if due {
        check(false);
    } else if retry_wifi {
        download(!p.get_patch_size().is_empty() && !p.get_full_update(), true);
    }
}

fn size(asset: &AndroidAsset) -> SharedString {
    format!("{:.1} МБ", asset.bytes as f64 / 1_000_000.0)
        .replace('.', ",")
        .into()
}

// Вручную выбранный APK может быть новее публикации. Не показываем
// версию, размер и описание от другого файла.
fn clear_release(p: &Prof<'_>) {
    STATE.with_borrow_mut(|s| {
        s.release = None;
        s.waiting_wifi = false;
    });
    p.set_update_version("".into());
    p.set_intermediate(ModelRc::default());
    p.set_available_glyphs(ModelRc::default());
    p.set_update_notes("".into());
    p.set_apk_size("".into());
    p.set_patch_size("".into());
}

fn check(manual: bool) {
    let Some(ui) = crate::ui_weak().and_then(|w| w.upgrade()) else {
        return;
    };
    let p = ui.global::<Prof>();
    if p.get_checking_update() || p.get_downloading() {
        return;
    }
    if manual { ui.global::<crate::News>().invoke_refresh(true); }
    let check_id = STATE.with_borrow_mut(|state| {
        state.checked = Some(Instant::now());
        state.check_id += 1;
        state.check_id
    });
    event("Обновления", if manual { "Проверка вручную" } else { "Автопроверка" });
    p.set_checking_update(true);
    p.set_update_hint(false);
    p.set_update_error(false);
    p.set_update_current(false);
    p.set_update_status("Проверяем обновления…".into());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let app = AppInfo {
            name: "YandexMusicRS",
            version: INSTALLED,
            repository: env!("CARGO_PKG_REPOSITORY"),
        };
        let installed = env!("ANDROID_VERSION_CODE").parse().unwrap();
        let result = check_android(app, installed, manual);
        let gap = result.as_ref().ok().and_then(|report| report.update.as_ref())
            .filter(|release| release.build > installed + 1)
            .map(|release| (release.build, release.version.clone()));
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if STATE.with_borrow(|s| s.check_id != check_id) {
                return;
            }
            let p = ui.global::<Prof>();
            p.set_checking_update(false);
            if !manual && refresh_pending() {
                return;
            }
            STATE.with_borrow_mut(|s| s.notice_pending = false);
            let prepared = STATE.with_borrow(|state| state.prepared);
            let mut skipped = Vec::new();
            let result = result.map(|report| {
                if report.update.is_some() {
                    p.set_update_platform(report.platform.into());
                    // История со страницы тега уже содержит промежуточные
                    // выпуски, в том числе те, что меняли только номер.
                    if !p.get_version_info().is_empty() {
                        p.set_history(ModelRc::new(VecModel::from(history::releases())));
                    }
                    skipped = remote_rows(report.history);
                } else {
                    apply_synced(&p, report.history);
                }
                report.update
            });
            match &result {
                Ok(Some(release)) => yamusic_core::diagnostics::detail("Обновления", "Есть новая версия",
                    &[("Сборка", release.build.into())]),
                Ok(None) => event("Обновления", "Последняя версия"),
                Err(error) => yamusic_core::diagnostics::error("Обновления", error.label(), &[]),
            }
            p.set_update_error(result.is_err());
            match result {
                Ok(Some(release)) if prepared > release.build => {
                    clear_release(&p);
                    p.set_update_status("Обновление готово к установке".into());
                    p.set_update_ready(true);
                }
                Ok(Some(release)) => {
                    p.set_intermediate(ModelRc::new(VecModel::from(skipped)));
                    if p.get_auto_check() && p.get_release_alerts() {
                        sys::notify_release(&release.version, release.build);
                    }
                    let patch = release.patch.is_some();
                    p.set_available_glyphs(ModelRc::new(VecModel::from(
                        version::glyphs(&p.get_version(), &release.version),
                    )));
                    p.set_update_version(release.version.as_str().into());
                    p.set_update_status(format!("Доступна версия {}", release.version).into());
                    p.set_update_notes(release.notes.as_str().into());
                    p.set_apk_size(size(&release.apk));
                    p.set_patch_size(release.patch.as_ref().map(size).unwrap_or_default());
                    let auto = STATE.with_borrow_mut(|state| {
                        if state.release.as_ref().map(|old| &old.apk.sha256)
                            != Some(&release.apk.sha256)
                        {
                            p.set_full_update(false);
                        }
                        p.set_update_ready(prepared == release.build);
                        if p.get_update_ready() {
                            p.set_update_status(format!("Версия {} готова к установке", release.version).into());
                        }
                        state.waiting_wifi = false;
                        let allowed = state.paused != Some(release.build);
                        state.release = Some(release);
                        allowed
                    });
                    if auto
                        && !manual
                        && p.get_auto_check()
                        && p.get_auto_wifi()
                        && !p.get_update_ready()
                    {
                        if crate::VISIBLE.load(Ordering::Acquire) {
                            download(patch && !p.get_full_update(), true);
                        } else {
                            STATE.with_borrow_mut(|s| s.waiting_wifi = true);
                        }
                    }
                }
                Ok(None) => {
                    clear_release(&p);
                    if prepared > 0 {
                        p.set_update_ready(true);
                        p.set_update_status("Обновление готово к установке".into());
                    } else {
                        p.set_update_ready(false);
                        p.set_update_current(true);
                        p.set_update_status("Установлена актуальная версия".into());
                    }
                }
                Err(error) => {
                    // При потере сети не предлагаем повторную загрузку по устаревшим
                    // ссылкам. Проверенный файл можно установить и без GitHub.
                    clear_release(&p);
                    p.set_update_ready(prepared > 0);
                    p.set_update_status(error.message().into());
                }
            }
        });
        // Результат проверки и кнопка установки доступны, пока подтягивается история.
        let Some((latest, version)) = gap else { return };
        let Some(rows) = history_feed::load(installed, latest, &version) else { return };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let current = STATE.with_borrow(|s| s.check_id == check_id
                && s.release.as_ref().is_some_and(|r| r.build == latest));
            if current {
                let notes = history::intermediate(rows);
                ui.global::<Prof>().set_intermediate(ModelRc::new(VecModel::from(notes)));
            }
        });
    });
}

fn download(patch: bool, automatic: bool) {
    let Some(ui) = crate::ui_weak().and_then(|w| w.upgrade()) else {
        return;
    };
    let p = ui.global::<Prof>();
    if p.get_downloading() || p.get_checking_update() {
        return;
    }
    let started = STATE.with_borrow_mut(|state| {
        let Some(release) = &state.release else {
            return false;
        };
        state.waiting_wifi = false;
        let file = if patch {
            release.patch.as_ref()
        } else {
            Some(&release.apk)
        };
        let started =
            file.is_some_and(|asset| sys::download_update(asset, patch, release, automatic));
        state.automatic = started && automatic;
        started
    });
    event("Обновления", match (started, patch) {
        (false, _) => "Не удалось начать загрузку",
        (true, true) => "Загрузка патча",
        (true, false) => "Загрузка APK",
    });
    p.set_update_error(!started);
    p.set_update_hint(false);
    p.set_downloading(started);
    p.set_update_cancellable(started);
    p.set_update_progress(0);
    p.set_update_status(
        if started {
            "Подготавливаем обновление…"
        } else {
            "Повтори проверку обновлений"
        }
        .into(),
    );
}

fn cancel() {
    STATE.with_borrow_mut(|state| {
        state.paused = state.release.as_ref().map(|r| r.build);
        state.waiting_wifi = false;
    });
    sys::cancel_update();
}

// Independent of the stable patch and version state in UpdateProvider.
#[no_mangle]
pub extern "system" fn Java_app_local_yamusicrs_likes_MusicActivity_reportAlpha(
    mut env: jni::EnvUnowned,
    _: jni::objects::JClass,
    value: jni::objects::JString,
    state: i32,
    percent: i32,
) {
    if let jni::Outcome::Ok(detail) = env.with_env(|env| value.try_to_string(env)).into_outcome() {
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = crate::ui_weak().and_then(|w| w.upgrade()) {
                let p = ui.global::<Prof>();
                p.set_alpha_status(detail.into());
                p.set_alpha_state(state);
                p.set_alpha_percent(percent.clamp(0, 100));
            }
        });
    }
}

// Коды состояний определены в UpdateProvider.java.
#[no_mangle]
pub extern "system" fn Java_app_local_yamusicrs_likes_MusicActivity_reportUpdate(
    mut env: jni::EnvUnowned,
    _: jni::objects::JClass,
    value: jni::objects::JString,
    code: i32,
    percent: i32,
    prepared: i32,
) {
    if let jni::Outcome::Ok(status) = env.with_env(|env| value.try_to_string(env)).into_outcome() {
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = crate::ui_weak().and_then(|w| w.upgrade()) else {
                return;
            };
            let p = ui.global::<Prof>();
            let busy = matches!(code, 1 | 4 | 9);
            // После возврата из системного окна автопроверка может завершиться
            // позже локальной проверки или отказа в разрешении установки.
            if matches!(code, 4 | 8 | 9) {
                STATE.with_borrow_mut(|s| {
                    s.check_id += 1;
                    s.checked = Some(Instant::now());
                });
                p.set_checking_update(false);
            }
            if !busy {
                STATE.with_borrow_mut(|state| {
                    state.automatic = false;
                    state.prepared = prepared.max(0) as u32;
                    state.waiting_wifi = code == 5;
                    if code == 3 {
                        state.paused = state.release.as_ref().map(|r| r.build);
                    }
                });
            }
            if matches!(code, 0 | 3) {
                yamusic_core::diagnostics::error("Обновления", if code == 3 { "Патч не подошёл" }
                    else { "Сбой обновления" }, &[]);
            } else if code != 1 {
                event("Обновления", match code {
                    2 => "Готово к установке",
                    4 => "Проверка файла",
                    5 => "Ждём Wi-Fi",
                    6 => "Нет сохранённого файла",
                    7 => "Отменено",
                    8 => "Установка ожидает действия",
                    9 => "Установка через Android",
                    _ => "Ошибка обновления",
                });
            }
            if matches!(code, 2 | 8) && STATE.with_borrow(|s| s.release.as_ref().is_some_and(|r| r.build != s.prepared)) {
                clear_release(&p);
            }
            let ready = STATE.with_borrow(|s| {
                ready_after_report(code, s.prepared, s.release.as_ref().map(|r| r.build))
            });
            p.set_update_hint(matches!(code, 5 | 7 | 8));
            p.set_update_error(matches!(code, 0 | 3));
            p.set_update_current(false);
            p.set_downloading(busy);
            p.set_update_ready(ready);
            p.set_update_cancellable(code == 1);
            if code == 3 {
                p.set_full_update(true);
            }
            p.set_update_progress(percent.clamp(0, 100));
            p.set_update_status(status.into());
            if !busy && refresh_pending() {
                return;
            }
            if code == 6 || (code == 2 && STATE.with_borrow(|s| s.checked.is_none())) {
                resume();
            }
        });
    }
}

#[test]
fn prepared_file_survives_permission_denial_and_bad_local_file() {
    assert!(ready_after_report(8, 13, Some(13)));
    assert!(ready_after_report(2, 14, Some(13)));
    for code in [0, 3] {
        assert!(ready_after_report(code, 13, None));
        assert!(ready_after_report(code, 13, Some(13)));
        assert!(!ready_after_report(code, 13, Some(14)));
    }
    for code in 0..=8 {
        assert!(!ready_after_report(code, 0, None));
    }
    for code in [1, 4, 5, 6, 7] {
        assert!(!ready_after_report(code, 13, Some(13)));
    }
}
