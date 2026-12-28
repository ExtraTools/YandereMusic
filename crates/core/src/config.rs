//! Настройки (config.json), папка данных приложения и лог.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub mod display;

/// Длина кроссфейда, когда его включают в настройках.
pub const CROSSFADE_SECS: u32 = 6;
/// Сколько секунд можно выбрать ползунком кроссфейда.
pub const CROSSFADE_RANGE: std::ops::RangeInclusive<u32> = 1..=10;

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Config {
    /// Токен OAuth в памяти. На диске лежит только зашифрованным (`token_sealed`).
    #[serde(skip)]
    pub token: Option<String>,
    #[serde(skip)]
    pub refresh_token: Option<String>,
    /// Токены под DPAPI или в связке ключей Linux (src/secret.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    token_sealed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh_sealed: Option<String>,
    /// Токен открытым текстом: старый формат или Linux без связки ключей. Как только спрятать есть
    /// куда, при запуске переносится туда.
    #[serde(rename = "token", skip_serializing_if = "Option::is_none")]
    token_plain: Option<String>,
    /// Unix-время, когда токен истечёт.
    pub token_expires: Option<u64>,
    pub volume: f32,
    pub discord_enabled: bool,
    pub discord_app_id: String,
    /// Старое поле настроек, сохраняем для совместимости при откате.
    pub donate_hidden: String,
    /// system / light / dark / amoled (Android)
    pub theme: String,
    /// 0 превосходное, 1 оптимальное, 2 экономичное
    pub quality: u8,
    pub eq_on: bool,
    pub eq_preset: usize,
    pub eq_preamp: f32,
    pub eq_gains: [f32; 10],
    /// Язык интерфейса Яндекса: ru, en, uz, kk — уходит в Accept-Language.
    pub lang: String,
    pub navbar_collapsed: bool,
    pub hide_nav_trends: bool,
    pub hide_nav_concerts: bool,
    pub hide_nav_nonmusic: bool,
    /// smooth — все анимации, lite — без анимаций и с урезанными кэшами.
    pub mode: String,
    /// modern — как десктопное приложение, classic — как старое приложение из Microsoft Store.
    pub skin: String,
    /// Рамка оконного окружения: на Linux — как у KDE, на Windows — стандартное окно. Иначе своя.
    pub system_frame: bool,
    /// Куда скачивать треки. Пусто — Музыка\YandexMusic.
    pub download_dir: String,
    /// Скачивать FLAC, если он есть у трека.
    pub download_flac: bool,
    #[cfg(not(target_os = "android"))]
    pub save_quality: Option<u8>,
    #[cfg(not(target_os = "android"))]
    pub auto_save_likes: bool,
    #[cfg(not(target_os = "android"))]
    pub downloads_wifi_only: bool,
    /// Громкость в децибелах, а не квадратом положения ползунка.
    pub log_volume: bool,
    /// Блоки главной и «Книг и подкастов», которые скрыл пользователь.
    pub hidden_blocks: Vec<HiddenBlock>,
    /// Разрешить проверку версий. На Android выполняется при открытии приложения.
    // До Android 1.6 в файле сохранялось неиспользуемое значение для desktop.
    #[cfg_attr(target_os = "android", serde(rename = "android_check_updates"))]
    pub check_updates: bool,
    /// На старых установках наследуем выбор автоматической проверки до первого изменения.
    pub announcements: Option<bool>,
    /// Открывать страницу релиза вместо установки обновления из приложения.
    pub update_notify_only: bool,
    /// «Треки 18+» в меню профиля.
    pub allow_explicit: bool,
    /// Добавлять треки в конец плейлиста, а не в начало.
    pub add_to_end: bool,
    /// Пятно «Моей волны» движется. Выключено: анимация всё время тратит процессор.
    pub wave_motion: bool,
    /// Ограничение относится только к кадрам интерфейса. Запоминаем выбор и в выключенном режиме.
    pub limit_fps: bool,
    pub target_fps: u16,
    /// Короткие переходы навигации. Учитывают системный запрет анимаций и экономию.
    pub android_transitions: bool,
    /// Кнопки навигации Android в порядке добавления. Идентификаторы не зависят от позиции.
    pub android_tabs: Vec<u8>,
    pub cover_cache_mb: u32,
    /// Кэширование прослушанного отдельно от сохранённых пользователем файлов.
    pub audio_cache_mb: u32,
    pub cache_audio: bool,
    pub update_on_wifi: bool,
    /// Предпочтение пользователя. Системное разрешение Android проверяется отдельно.
    #[cfg_attr(not(any(target_os = "android", test)), serde(skip))]
    pub release_alerts: bool,
    /// Локальный журнал. Не отправляется по сети.
    pub diagnostics: bool,
    pub power_saving: bool,
    pub save_allow_art: bool,
    /// Обычный режим и режим экономии Android запоминают предзагрузку отдельно.
    pub preload_tracks: bool,
    pub save_allow_prefetch: bool,
    pub save_allow_motion: bool,
    /// Сколько секунд треки перетекают друг в друга; ноль — без кроссфейда.
    pub crossfade_secs: u32,
    /// Длина кроссфейда с ползунка, запоминается и при выключенном.
    pub crossfade_len: u32,
    /// Обычное окно при выходе, в пикселях экрана. На Wayland места окна не узнать.
    pub window_pos: Option<[i32; 2]>,
    pub window_size: Option<[u32; 2]>,
    pub window_maximized: bool,
    /// Место мини-плеера при выходе.
    pub mini_pos: Option<[i32; 2]>,
    /// Размер мини-режима в классическом интерфейсе.
    pub mini_size: Option<[u32; 2]>,
    /// По умолчанию сохраняется поведение предыдущих версий.
    pub mini_pinned: bool,
    /// Горячие клавиши, которые поменял пользователь: действие → клавиши по ячейкам, "" — пусто.
    pub hotkeys: std::collections::BTreeMap<String, Vec<String>>,
}

/// Блок запоминается по id из скелета: он постоянный («recommended_playlists»), а заголовок
/// меняется («Летняя» → «Осенняя»). Заголовок — только чтобы показать список в настройках.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct HiddenBlock {
    pub id: String,
    pub title: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            token: None,
            refresh_token: None,
            token_sealed: None,
            refresh_sealed: None,
            token_plain: None,
            token_expires: None,
            volume: 0.6,
            discord_enabled: false,
            discord_app_id: String::new(),
            donate_hidden: String::new(),
            theme: "system".into(),
            quality: 0,
            eq_on: false,
            eq_preset: 1,
            eq_preamp: 1.0,
            eq_gains: [0.0; 10],
            lang: "ru".into(),
            navbar_collapsed: false,
            hide_nav_trends: false,
            hide_nav_concerts: false,
            hide_nav_nonmusic: false,
            mode: "smooth".into(),
            skin: "modern".into(),
            system_frame: false,
            download_dir: String::new(),
            download_flac: false,
            #[cfg(not(target_os = "android"))]
            save_quality: None,
            #[cfg(not(target_os = "android"))]
            auto_save_likes: false,
            #[cfg(not(target_os = "android"))]
            downloads_wifi_only: false,
            log_volume: false,
            hidden_blocks: Vec::new(),
            check_updates: true,
            announcements: None,
            update_notify_only: false,
            allow_explicit: true,
            add_to_end: false,
            wave_motion: false,
            limit_fps: false,
            target_fps: 30,
            android_transitions: true,
            android_tabs: vec![0, 1, 2, 3],
            cover_cache_mb: 128,
            audio_cache_mb: 256,
            cache_audio: true,
            update_on_wifi: false,
            release_alerts: true,
            diagnostics: true,
            power_saving: false,
            save_allow_art: false,
            preload_tracks: true,
            save_allow_prefetch: false,
            save_allow_motion: false,
            crossfade_secs: 0,
            crossfade_len: CROSSFADE_SECS,
            window_pos: None,
            window_size: None,
            window_maximized: false,
            mini_pos: None,
            mini_size: None,
            mini_pinned: true,
            hotkeys: Default::default(),
        }
    }
}

/// Платформенный адаптер хранилища секретов.
#[derive(Clone, Copy)]
pub struct Secrets {
    pub open: fn(&str) -> Option<String>,
    pub seal: fn(&str, &str) -> Option<String>,
    pub forget: fn(&str),
}

struct Env {
    dir: PathBuf,
    cache_dir: PathBuf,
    secrets: Secrets,
}

static ENV: OnceLock<Env> = OnceLock::new();

fn noop_open(_: &str) -> Option<String> {
    None
}

fn noop_seal(_: &str, _: &str) -> Option<String> {
    None
}

fn noop_forget(_: &str) {}

const NOOP_SECRETS: Secrets = Secrets { open: noop_open, seal: noop_seal, forget: noop_forget };

impl Secrets {
    /// Заглушка хранилища секретов для платформ с изолированной папкой данных.
    pub const fn noop() -> Self {
        NOOP_SECRETS
    }
}

/// Задать папки настроек, кэша и хранилище секретов до первого обращения к конфигу.
pub fn init(dir: PathBuf, cache_dir: PathBuf, secrets: Secrets) {
    let _ = ENV.set(Env { dir, cache_dir, secrets });
}

fn secrets() -> Secrets {
    ENV.get().map_or(NOOP_SECRETS, |e| e.secrets)
}

/// Папка настроек внутри `base` с тихим переносом старых имён (`yamusic-lite`, `yawave`).
pub fn resolve_app_dir(base: &Path) -> PathBuf {
    let dir = base.join("yamusic-rs");
    if !dir.exists() {
        if let Some(old) = ["yamusic-lite", "yawave"].iter().map(|n| base.join(n)).find(|p| p.exists()) {
            if std::fs::rename(&old, &dir).is_err() {
                return old;
            }
        }
    }
    dir
}

/// Папка данных приложения (%APPDATA%\yamusic-rs или ~/.config/yamusic-rs).
pub fn dir() -> PathBuf {
    ENV.get().map(|e| e.dir.clone()).unwrap_or_else(|| std::env::temp_dir().join("yamusic-rs"))
}

/// Папка кэша скачанных шрифтов и значков.
pub fn cache_dir() -> PathBuf {
    ENV.get().map(|e| e.cache_dir.clone()).unwrap_or_else(|| std::env::temp_dir().join("yamusic-rs"))
}

impl Config {
    pub fn preload(&self) -> bool {
        if self.power_saving { self.save_allow_prefetch } else { self.preload_tracks }
    }

    /// Длина кроссфейда.
    pub fn crossfade(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.crossfade_secs.into())
    }

    /// Длина кроссфейда с ползунка в допустимых пределах.
    pub fn crossfade_len(&self) -> u32 {
        self.crossfade_len.clamp(*CROSSFADE_RANGE.start(), *CROSSFADE_RANGE.end())
    }

    pub fn load() -> Self {
        let path = dir().join("config.json");
        let backup = dir().join("config.json.bad");
        if cfg!(any(windows, target_os = "android")) {
            // В старой копии повреждённых настроек мог остаться вход открытым текстом.
            if let Ok(raw) = std::fs::read_to_string(&backup) {
                if let Some(clean) = sanitized_copy(&raw) {
                    let tmp = backup.with_extension("bad.tmp");
                    if write_private(&tmp, &clean).and_then(|_| std::fs::rename(tmp, &backup)).is_err() {
                        log("не удалось очистить резервную копию настроек");
                    }
                }
            }
        }
        let mut c = match std::fs::read_to_string(&path) {
            Ok(s) => Self::parse(&s).unwrap_or_else(|| {
                let (c, bad) = Self::parse_by_field(&s);
                if cfg!(any(windows, target_os = "android")) {
                    // Если JSON вообще не разобрать, вход нельзя безопасно отделить от настроек.
                    if let Some(clean) = sanitized_copy(&s) {
                        let _ = write_private(&backup, &clean);
                    } else if serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&s).is_ok() {
                        let _ = write_private(&backup, s.as_bytes());
                    }
                    log(format!("config.json повреждён, сброшено полей: {}", bad.len()));
                } else {
                    let _ = std::fs::copy(&path, backup);
                    log(format!("config.json не читается целиком, сброшены: {}; копия в config.json.bad", bad.join(", ")));
                }
                c
            }),
            Err(_) => Config::default(),
        };
        let sec = secrets();
        c.token = c.token_sealed.as_deref().and_then(sec.open);
        c.refresh_token = c.refresh_sealed.as_deref().and_then(sec.open);
        if c.token.is_none() && c.token_sealed.is_some() {
            log("сохранённый токен не прочитался (другая учётная запись, связка ключей заперта или в ней нет записи?) — нужно войти заново");
        }
        if let Some(plain) = c.token_plain.take().filter(|t| !t.trim().is_empty()) {
            if c.token.is_none() {
                c.token = Some(plain.trim().to_string());
            }
            // На Android переносим старый вход в Keystore. При ошибке исходный файл остаётся цел.
            c.save();
        }
        c
    }

    fn parse(s: &str) -> Option<Self> {
        serde_json::from_str(s).ok()
    }

    /// Настройки по одной: одно нечитаемое значение (например, `null` вместо числа после NaN)
    /// сбрасывает только себя, а не весь файл вместе со входом. Второе — имена сброшенных.
    fn parse_by_field(s: &str) -> (Self, Vec<String>) {
        let Ok(serde_json::Value::Object(file)) = serde_json::from_str(s) else { return (Config::default(), vec!["всё".into()]) };
        let Ok(mut merged) = serde_json::to_value(Config::default()) else { return (Config::default(), vec!["всё".into()]) };
        let mut c = Config::default();
        let mut bad = Vec::new();
        for (key, value) in file {
            let mut probe = merged.clone();
            probe[key.as_str()] = value;
            if let Ok(parsed) = serde_json::from_value::<Config>(probe.clone()) {
                merged = probe;
                c = parsed;
            } else {
                bad.push(key);
            }
        }
        (c, bad)
    }

    pub fn save(&self) {
        if let Err(e) = self.try_save() {
            log(format!("настройки не сохранены: {e}"));
        }
    }

    pub fn try_save(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(dir())?;
        let mut disk = self.clone();
        // Токен не прочитался (связка ключей заперта) — запись о нём не трогаем, иначе после
        // разблокировки входить придётся заново. Стирают её только forget_token и forget_refresh.
        let sec = secrets();
        if let Some(t) = &self.token {
            disk.token_sealed = (sec.seal)("token", t);
        }
        if let Some(t) = &self.refresh_token {
            disk.refresh_sealed = (sec.seal)("refresh", t);
        }
        // Спрятать некуда (Linux без связки ключей) — открытым текстом, в файле только для владельца.
        disk.token_plain = if disk.token_sealed.is_none() { self.token.clone() } else { None };
        if cfg!(any(windows, target_os = "android")) && (disk.token_plain.is_some() || (self.refresh_token.is_some() && disk.refresh_sealed.is_none())) {
            return Err(std::io::Error::other(if cfg!(windows) { "не удалось защитить вход через DPAPI" }
                else { "не удалось защитить вход в Android Keystore" }));
        }
        let bytes = serde_json::to_vec_pretty(&disk)?;
        let path = dir().join("config.json");
        let tmp = dir().join("config.json.tmp");
        write_private(&tmp, &bytes)?;
        std::fs::rename(tmp, path)
    }

    /// Выход или токен отозван: убрать и из памяти, и с диска.
    pub fn forget_token(&mut self) {
        self.token = None;
        self.token_plain = None;
        self.token_sealed = None;
        (secrets().forget)("token");
    }

    pub fn forget_refresh(&mut self) {
        self.refresh_token = None;
        self.refresh_sealed = None;
        (secrets().forget)("refresh");
    }
}

/// Чистим только известные поля входа, остальные настройки сохраняем как есть.
fn sanitized_copy(json: &str) -> Option<Vec<u8>> {
    let mut obj: serde_json::Map<String, serde_json::Value> = serde_json::from_str(json).ok()?;
    let size = obj.len();
    for key in ["token", "refresh_token", "token_sealed", "refresh_sealed", "token_expires"] {
        obj.remove(key);
    }
    if obj.len() == size { return None; }
    serde_json::to_vec_pretty(&obj).ok()
}

/// На Linux без связки ключей токен лежит открытым текстом, поэтому файл сразу создаётся
/// только для владельца, а не получает права после записи.
pub(crate) fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
        // Права задаются только новому файлу, у оставшегося старого .tmp они бы не поменялись.
        let _ = std::fs::remove_file(path);
    }
    o.open(path)?.write_all(data)
}

/// Ошибка вместе с причинами. reqwest сам пишет только «error sending request», а что
/// случилось на самом деле (DNS, TLS, прокси, таймаут), лежит в source().
pub fn chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(x) = src {
        s.push_str(": ");
        s.push_str(&x.to_string());
        src = x.source();
    }
    s
}

/// Старые вызовы могут содержать адрес, идентификатор или текст ответа
/// сервера. В журнал передаём только место вызова, без содержимого строки.
#[track_caller]
pub fn log(message: impl AsRef<str>) {
    crate::diagnostics::fault(std::panic::Location::caller(), message.as_ref());
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}


#[cfg(test)]
#[test]
fn bad_value_resets_only_itself() {
    let s = r#"{"volume": null, "theme": "dark", "crossfade_secs": 6, "eq_gains": [1.0]}"#;
    assert!(Config::parse(s).is_none());
    let (c, mut bad) = Config::parse_by_field(s);
    bad.sort();
    assert_eq!(bad, ["eq_gains", "volume"]);
    assert_eq!(c.theme, "dark");
    assert_eq!(c.crossfade_secs, 6);
    assert_eq!(c.volume, Config::default().volume);
    assert_eq!(c.eq_gains, Config::default().eq_gains);
}

#[cfg(test)]
#[test]
fn release_alerts_migrate_and_preserve_explicit_opt_out() {
    let mut c = Config::parse(r#"{"theme":"dark","update_on_wifi":true}"#).unwrap();
    assert!(c.release_alerts);
    c.release_alerts = false;
    let saved = serde_json::to_string(&c).unwrap();
    let loaded = Config::parse(&saved).unwrap();
    assert!(!loaded.release_alerts);
    assert!(loaded.update_on_wifi);
    assert_eq!(loaded.theme, "dark");
}

#[cfg(test)]
#[test]
fn broken_settings_backup_preserves_preferences_but_no_credentials() {
    let raw = r#"{"token":"test","token_sealed":"x","refresh_token":"y","refresh_sealed":"z","token_expires":1,"theme":"dark","eq_gains":null}"#;
    let clean: serde_json::Value = serde_json::from_slice(&sanitized_copy(raw).unwrap()).unwrap();
    assert_eq!(clean, serde_json::json!({"theme":"dark","eq_gains":null}));
    assert!(sanitized_copy(&clean.to_string()).is_none());
    assert!(sanitized_copy(r#"{"token":"test","#).is_none());
}
