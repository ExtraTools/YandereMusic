//! Состояния плеера из приложения. Проверка без окна, сети и устройств вывода.
//! rustc --edition 2021 --test tools/test-playback-ui.rs -o /tmp/test-playback-ui
#[path = "../android/src/now/details.rs"]
mod details;
#[path = "../android/src/progress.rs"]
mod progress;
#[path = "../src/gui/lyric_timing.rs"]
mod lyric_timing;
#[path = "../shared/window_rows.rs"]
mod window_rows;
