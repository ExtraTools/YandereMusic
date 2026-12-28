//! Проверка выпусков через GitHub для десктопа и Android.

mod channel;
pub use channel::{restored, Change, Check};

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// При переименовании репозитория список релизов остаётся привязан к прежнему ID.
// Для файлов принимаем только точный URL из этого проекта, без сторонних зеркал.
pub const PROJECT_API: &str = "https://api.github.com/repositories/1511225233";
const PROJECT: &str = "https://github.com/ExtraTools/YandexMusicRS";
const PREVIOUS: &str = "https://github.com/ExtraTools/YandereMusic";
const WINDOWS_UPDATE: &str = "Service-Updater.exe";
const LEGACY_WINDOWS_UPDATE: &str = "yamusic-rs.exe";

fn release_origin<'a>(app: AppInfo<'a>, record: &serde_json::Value, tag: &str) -> &'a str {
    if matches!(app.repository, PROJECT | PREVIOUS) {
        for origin in [PROJECT, PREVIOUS] {
            if record["html_url"] == format!("{origin}/releases/tag/{tag}") {
                return origin;
            }
        }
    }
    app.repository
}

/// Как часто спрашивать GitHub. У оригинала UPDATE_POLL_INTERVAL_MS — те же 30 минут.
pub const POLL: Duration = Duration::from_secs(30 * 60);

/// До какого времени (секунды Unix) GitHub просил больше не спрашивать (#128).
static RETRY_AT: AtomicU64 = AtomicU64::new(0);

/// Сведения о приложении для запросов к GitHub Releases.
#[derive(Clone, Copy)]
pub struct AppInfo<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub repository: &'a str,
}

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    /// Страница релиза на GitHub (или ссылка на APK для Android).
    pub page: String,
    /// Exe: адрес, размер и SHA-256. Нет — обновить можно только руками.
    pub exe: Option<(String, u64, String)>,
}

/// HTTP-клиент с обязательным для GitHub API заголовком User-Agent.
pub fn http_client(app: AppInfo<'_>) -> Result<reqwest::blocking::Client, String> {
    crate::http_builder()
        .user_agent(format!("{}/{}", app.name, app.version))
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())
}

/// «v1.2.3» / «1.2.3» → (1, 2, 3). Пре-релизы (`/releases/latest` их и так не отдаёт) не нужны.
fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let mut it = s.trim().trim_start_matches('v').split(['.', '-']).map(|p| p.parse::<u32>());
    Some((it.next()?.ok()?, it.next()?.ok()?, it.next().unwrap_or(Ok(0)).ok()?))
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Отказ из-за лимита запросов: когда спросить снова. Как велит документация GitHub
/// («Exceeding the rate limit»): через `Retry-After` секунд, а при `X-RateLimit-Remaining: 0` —
/// в `X-RateLimit-Reset`, и не раньше чем через минуту. None — отказ по другой причине.
fn retry_at(headers: &reqwest::header::HeaderMap, now: u64) -> Option<u64> {
    let num = |name: &str| headers.get(name)?.to_str().ok()?.trim().parse::<u64>().ok();
    let at = match num("retry-after") {
        Some(secs) => now.saturating_add(secs),
        None if num("x-ratelimit-remaining") == Some(0) => num("x-ratelimit-reset")?,
        None => return None,
    };
    Some(at.max(now + 60))
}

/// «GitHub ограничил запросы до 15:12» — по местному времени.
fn limited(at: u64) -> String {
    let time = chrono::DateTime::from_timestamp(at as i64, 0)
        .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default();
    format!("GitHub ограничил запросы до {time}")
}

/// Когда проверять снова: через полчаса, а после отказа по лимиту — не раньше, чем разрешил GitHub.
pub fn next_check() -> Duration {
    POLL.max(Duration::from_secs(RETRY_AT.load(Ordering::Relaxed).saturating_sub(unix_now())))
}

/// Ни адрес запроса, ни текст ответа сервера не передаются в интерфейс и журнал.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckProblem {
    Timeout,
    Connect,
    Tls,
    Limited(u64),
    Http(u16),
    Interrupted,
    Invalid,
}

impl CheckProblem {
    fn request(err: reqwest::Error) -> Self {
        if err.is_timeout() { return Self::Timeout; }
        #[cfg(target_os = "android")]
        {
            let mut cause: &(dyn std::error::Error + 'static) = &err;
            loop {
                if cause.is::<rustls::Error>() || cause.downcast_ref::<std::io::Error>()
                    .and_then(|e| e.get_ref()).is_some_and(|e| e.is::<rustls::Error>()) {
                    return Self::Tls;
                }
                let Some(next) = cause.source() else { break };
                cause = next;
            }
        }
        if err.is_connect() { Self::Connect } else { Self::Interrupted }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Timeout => "GitHub не ответил вовремя",
            Self::Connect => "Нет соединения с GitHub",
            Self::Tls => "Ошибка защищённого соединения с GitHub",
            Self::Limited(_) | Self::Http(429) => "GitHub ограничил запросы",
            Self::Http(401 | 403) => "GitHub отклонил запрос",
            Self::Http(404) => "Выпуск не найден на GitHub",
            Self::Http(500..=599) => "Сбой сервера GitHub",
            Self::Http(_) => "Ошибка ответа GitHub",
            Self::Interrupted => "Связь с GitHub прервалась",
            Self::Invalid => "Не удалось проверить данные выпуска",
        }
    }

    pub fn message(self) -> String {
        match self {
            Self::Limited(at) => limited(at),
            Self::Http(code) => format!("{} · HTTP {code}", self.label()),
            Self::Connect => "Не удалось подключиться к GitHub. Проверь сеть".into(),
            Self::Tls => "Не удалось установить защищённое соединение с GitHub".into(),
            _ => self.label().into(),
        }
    }
}

fn releases(app: AppInfo<'_>, query: &str) -> Result<serde_json::Value, CheckProblem> {
    let at = RETRY_AT.load(Ordering::Relaxed);
    if at > unix_now() { return Err(CheckProblem::Limited(at)); }
    let api = if app.repository == PROJECT || app.repository == PREVIOUS {
        PROJECT_API.to_owned()
    } else {
        app.repository.replace("https://github.com/", "https://api.github.com/repos/")
    };
    let resp = http_client(app).map_err(|_| CheckProblem::Connect)?
        .get(format!("{api}/releases{query}")).send().map_err(CheckProblem::request)?;
    if !resp.status().is_success() {
        if let Some(at) = retry_at(resp.headers(), unix_now()) {
            RETRY_AT.store(at, Ordering::Relaxed);
            return Err(CheckProblem::Limited(at));
        }
        return Err(CheckProblem::Http(resp.status().as_u16()));
    }
    let body = crate::api::client::read_text(resp, 2 << 20).map_err(|_| CheckProblem::Interrupted)?;
    serde_json::from_str(&body).map_err(|_| CheckProblem::Invalid)
}

#[derive(Debug)]
pub struct AndroidAsset {
    pub url: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug)]
pub struct AndroidRelease {
    pub version: String,
    pub notes: String,
    pub build: u32,
    pub apk: AndroidAsset,
    pub patch: Option<AndroidAsset>,
}

const ANDROID_INTERVAL: u64 = 6 * 3600;

/// Проверяем при запуске и возврате в приложение, без таймера и без фонового сервиса.
/// Принудительная проверка пропускает кэш, но соблюдает ограничение GitHub.
pub fn check_android(app: AppInfo<'_>, installed: u32, manual: bool) -> Result<Check<AndroidRelease>, CheckProblem> {
    let dir = crate::config::cache_dir();
    let path = dir.join("release-v2.json");
    let resolve = |data: &serde_json::Value| {
        let records = data.as_array().ok_or(CheckProblem::Invalid)?;
        channel::select(app, records, installed, "android", |data| {
            android_release(app, installed, data).ok().flatten().ok_or(CheckProblem::Invalid)
        })
    };
    if !manual {
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(record) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if let Some(data) = recent_release(&record, unix_now(), installed) {
                    if let Ok(found) = resolve(data) {
                        return Ok(found);
                    }
                }
            }
        }
    }
    let data = releases(app, "?per_page=50")?;
    let found = resolve(&data)?;
    found.save(app.version, "android");
    // Удаляем пользовательские поля GitHub. Все ссылки APK формируются заново.
    let rows = data.as_array().into_iter().flatten().map(|r| {
        let assets = r["assets"].as_array().into_iter().flatten().map(|a| {
            serde_json::json!({"name":a["name"], "size":a["size"], "digest":a["digest"]})
        }).collect::<Vec<_>>();
        serde_json::json!({"draft":r["draft"],"prerelease":r["prerelease"], "tag_name":r["tag_name"],
            "name":r["name"], "assets":assets, "body":r["body"].as_str().unwrap_or_default().chars().take(4096).collect::<String>()})
    }).collect::<Vec<_>>();
    let record = serde_json::json!({"checked": unix_now(), "installed": installed, "release": rows});
    let tmp = path.with_extension("tmp");
    let _ = std::fs::create_dir_all(dir)
        .and_then(|_| std::fs::write(&tmp, record.to_string()))
        .and_then(|_| std::fs::rename(tmp, path));
    Ok(found)
}

fn recent_release(record: &serde_json::Value, now: u64, installed: u32) -> Option<&serde_json::Value> {
    let elapsed = now.checked_sub(record["checked"].as_u64()?)?;
    (elapsed < ANDROID_INTERVAL && record["installed"] == installed).then_some(&record["release"])
}

// В приложении показываем только короткий текст из раздела «Что нового».
// Разметку, инструкции по установке и ссылки оставляем на странице выпуска.
fn change_notes(data: &serde_json::Value) -> String {
    let Some(body) = data["body"].as_str() else { return String::new() };
    body.lines().map(str::trim)
        .skip_while(|line| line.trim_start_matches('#').trim() != "Что нового")
        .skip(1)
        .take_while(|line| !line.starts_with('#'))
        .filter_map(|line| line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")))
        .filter(|line| !line.contains("://") && !line.trim().is_empty())
        .take(4)
        .map(|line| {
            let mut plain: String = line.chars()
                .filter(|c| !c.is_control() && !matches!(c, '*' | '`'))
                .take(120).collect();
            if line.chars().count() > 120 { plain.push('…'); }
            format!("• {plain}")
        }).collect::<Vec<_>>().join("\n")
}

fn android_release(app: AppInfo<'_>, installed: u32, data: &serde_json::Value) -> Result<Option<AndroidRelease>, String> {
    if data["draft"] == true || data["prerelease"] == true {
        return Err("Нужен стабильный выпуск".into());
    }
    let tag = data["tag_name"].as_str().ok_or("Нет тега выпуска")?;
    let (version, number) = tag.strip_prefix('v').and_then(|s| s.split_once("-build"))
        .ok_or("Неизвестный формат выпуска")?;
    let build = number.parse::<u32>().map_err(|_| "Неизвестный номер сборки")?;
    // У обычных выпусков два компонента (1.7), у исправлений три (1.7.1).
    // Порядок обновления и совместимость патча определяет versionCode.
    if !(1..=2_100_000_000).contains(&build) || number != build.to_string()
        || !matches!(version.split('.').count(), 2 | 3)
        || !version.split('.').all(|n| n.parse::<u32>().is_ok_and(|v| n == v.to_string())) {
        return Err("Неизвестная версия".into());
    }
    if build <= installed { return Ok(None); }
    let assets = data["assets"].as_array().ok_or("Нет списка файлов")?;
    // Строим ссылки только на файлы этого репозитория с известными именами.
    let repository = release_origin(app, data, tag);
    let url = |name: String| {
        let asset = assets.iter().find(|a| a["name"] == name)?;
        let bytes = asset["size"].as_u64().filter(|n| (1..=128 << 20).contains(n))?;
        let sha256 = asset["digest"].as_str()?.strip_prefix("sha256:")?;
        if sha256.len() != 64 || !sha256.bytes().all(|c| c.is_ascii_hexdigit()) { return None; }
        Some(AndroidAsset {
            url: format!("{repository}/releases/download/{tag}/{name}"),
            bytes,
            sha256: sha256.to_ascii_lowercase(),
        })
    };
    // Хеш полного APK нужен даже при установке патча — независимо от заголовка YMP1.
    let apk = url(format!("Music-{version}-build{build}-arm64.apk"))
        .ok_or("Нет проверенного APK в выпуске")?;
    let patch = if installed.checked_add(1) == Some(build) {
        url(format!("Music-{}-to-{version}-arm64.ympatch", app.version)).filter(|asset| asset.bytes < apk.bytes)
    } else {
        None
    };
    // Старые выпуски 1.7.1 и 1.8.1 были опубликованы с коротким тегом для 1.7.
    // Уточнять можно только номер исправления той же ветки. Адреса и контрольные
    // суммы всегда определяются настоящими именами файлов и тегом GitHub.
    let display = data["name"].as_str().and_then(|name| name.strip_prefix("Музыка "))
        .filter(|_| version.split('.').count() == 2)
        .filter(|name| name.strip_prefix(version).and_then(|s| s.strip_prefix('.'))
            .is_some_and(|patch| patch.parse::<u32>().is_ok_and(|v| v.to_string() == patch)))
        .unwrap_or(version);
    Ok(Some(AndroidRelease { version: display.into(), notes: change_notes(data), build, apk, patch }))
}

/// Клиенты 2.0 и новее читают общие теги. Сохраняем поддержку прежнего
/// канала для сборок с отдельным тегом desktop-vX.Y.Z.
pub fn check(app: AppInfo<'_>) -> Result<Check<Release>, String> {
    let list = releases(app, "?per_page=50").map_err(CheckProblem::message)?;
    let records = list.as_array().ok_or("не удалось прочитать список выпусков")?;
    let mut result = channel::select(app, records, 0, "pc", |record| {
        let tag = record["tag_name"].as_str().ok_or(CheckProblem::Invalid)?;
        let version = tag.strip_prefix('v').and_then(|s| s.split_once("-build"))
            .ok_or(CheckProblem::Invalid)?.0;
        Ok(desktop_files(app, record, tag, version))
    }).map_err(CheckProblem::message)?;
    if result.update.is_none() && result.history.is_empty() {
        result.update = desktop_release(app, records)?;
        result.platform = "pc".into();
    }
    result.save(app.version, "pc");
    Ok(result)
}

fn desktop_release(app: AppInfo<'_>, records: &[serde_json::Value]) -> Result<Option<Release>, String> {
    let current = parse_version(app.version).ok_or("неизвестная версия программы")?;
    let latest = records.iter().filter_map(|v| {
        if v["draft"] != false || v["prerelease"] != false { return None; }
        let tag = v["tag_name"].as_str()?.strip_prefix("desktop-v")?;
        let n = parse_version(tag)?;
        (n > current && format!("{}.{}.{}", n.0, n.1, n.2) == tag).then_some((n, tag, v))
    }).max_by_key(|r| r.0);
    let Some((_, version, record)) = latest else { return Ok(None) };
    Ok(Some(desktop_files(app, record, &format!("desktop-v{version}"), version)))
}

fn desktop_files(app: AppInfo<'_>, record: &serde_json::Value, tag: &str, version: &str) -> Release {
    let repository = release_origin(app, record, tag);
    // Установщик нельзя подменять вместо исполняемого файла. Без размера,
    // источника и дайджеста предлагаем пользователю открыть страницу релиза.
    let exe = record["assets"].as_array().and_then(|all| {
        // Если в переходном выпуске есть оба имени, выбираем новое.
        // Ошибка проверки не должна незаметно переключать на другой файл.
        let name = if all.iter().any(|a| a["name"] == WINDOWS_UPDATE) {
            WINDOWS_UPDATE
        } else {
            LEGACY_WINDOWS_UPDATE
        };
        let url = format!("{repository}/releases/download/{tag}/{name}");
        let mut matches = all.iter().filter(|a| a["name"] == name);
        let a = matches.next()?;
        if matches.next().is_some() || a["browser_download_url"] != url { return None; }
        let size = a["size"].as_u64().filter(|n| (1..=192 << 20).contains(n))?;
        let sha = a["digest"].as_str()?.strip_prefix("sha256:")?;
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
        Some((url, size, sha.to_ascii_lowercase()))
    });
    Release { version: version.into(), page: format!("{repository}/releases/tag/{tag}"), exe }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_patch_requires_the_previous_build_and_matching_file() {
        let mut app = AppInfo { name: "Music", version: "1.3", repository: "https://github.com/ExtraTools/YandexMusicRS" };
        let mut data = serde_json::json!({
            "tag_name": "v1.4-build5",
            "assets": [
                {"name": "Music-1.4-build5-arm64.apk", "size": 512, "digest": format!("sha256:{}", "a".repeat(64))},
                {"name": "Music-1.3-to-1.4-arm64.ympatch", "size": 256, "digest": format!("sha256:{}", "b".repeat(64))}
            ]
        });
        let update = android_release(app, 4, &data).unwrap().unwrap();
        assert!(update.patch.unwrap().url.ends_with("/v1.4-build5/Music-1.3-to-1.4-arm64.ympatch"));
        let skipped = android_release(app, 3, &data).unwrap().unwrap();
        assert!(skipped.apk.bytes == 512 && skipped.patch.is_none());
        assert!(android_release(app, 5, &data).unwrap().is_none());
        data["assets"][1]["digest"] = "sha256:broken".into();
        let fallback = android_release(app, 4, &data).unwrap().unwrap();
        assert!(fallback.patch.is_none() && fallback.apk.bytes == 512);
        data["assets"][0]["size"] = 0.into();
        assert!(android_release(app, 4, &data).is_err());
        data["assets"][0]["size"] = 512.into();
        data["assets"][1]["digest"] = format!("sha256:{}", "b".repeat(64)).into();
        data["assets"][1]["size"] = 512.into();
        assert!(android_release(app, 4, &data).unwrap().unwrap().patch.is_none());
        data["assets"][1]["size"] = 256.into();
        data["assets"][0]["digest"] = serde_json::Value::Null;
        assert!(android_release(app, 4, &data).is_err());
        data["assets"][0]["digest"] = format!("sha256:{}", "a".repeat(64)).into();
        data["prerelease"] = true.into();
        assert!(android_release(app, 4, &data).is_err());
        data["prerelease"] = false.into();
        app.version = "1.2";
        assert!(android_release(app, 4, &data).unwrap().unwrap().patch.is_none());
    }

    #[test]
    fn android_accepts_patch_versions_and_uses_the_installed_version_verbatim() {
        let app = AppInfo { name: "Music", version: "1.7.1", repository: "https://github.com/ExtraTools/YandexMusicRS" };
        let mut data = serde_json::json!({
            "tag_name": "v1.7.2-build10",
            "assets": [
                {"name": "Music-1.7.2-build10-arm64.apk", "size": 512, "digest": format!("sha256:{}", "a".repeat(64))},
                {"name": "Music-1.7.1-to-1.7.2-arm64.ympatch", "size": 256, "digest": format!("sha256:{}", "b".repeat(64))}
            ]
        });
        let release = android_release(app, 9, &data).unwrap().unwrap();
        assert_eq!(release.version, "1.7.2");
        assert_eq!(release.build, 10);
        assert!(release.apk.url.ends_with("/v1.7.2-build10/Music-1.7.2-build10-arm64.apk"));
        assert!(release.patch.unwrap().url.ends_with("/v1.7.2-build10/Music-1.7.1-to-1.7.2-arm64.ympatch"));
        assert!(android_release(app, 10, &data).unwrap().is_none());
        assert!(android_release(app, 8, &data).unwrap().unwrap().patch.is_none());
        data["assets"][1]["name"] = "Music-1.7-to-1.7.2-arm64.ympatch".into();
        assert!(android_release(app, 9, &data).unwrap().unwrap().patch.is_none());
        // Сборка 8 читает только теги из двух компонентов. Сборка 9 уже установлена.
        data["tag_name"] = "v1.7-build9".into();
        assert!(android_release(app, 9, &data).unwrap().is_none());
    }

    #[test]
    fn legacy_short_tags_only_refine_the_display_version() {
        let app = AppInfo { name: "Music", version: "1.8", repository: "https://github.com/ExtraTools/YandexMusicRS" };
        let mut data = serde_json::json!({
            "name": "Музыка 1.8.1", "tag_name": "v1.8-build11", "assets": [
                {"name":"Music-1.8-build11-arm64.apk", "size":999, "digest":format!("sha256:{}", "a".repeat(64))},
                {"name":"Music-1.8-to-1.8-arm64.ympatch", "size":567, "digest":format!("sha256:{}", "b".repeat(64))}
            ]
        });
        let release = android_release(app, 10, &data).unwrap().unwrap();
        assert_eq!(release.version, "1.8.1");
        assert!(release.apk.url.ends_with("/v1.8-build11/Music-1.8-build11-arm64.apk"));
        assert!(release.patch.unwrap().url.ends_with("/Music-1.8-to-1.8-arm64.ympatch"));
        for bad in ["1.9.2", "1.8.01", "1.8.2/other", "1.8.9\n", "1.8.3.4", "1.80.1"] {
            data["name"] = format!("Музыка {bad}").into();
            assert_eq!(android_release(app, 10, &data).unwrap().unwrap().version, "1.8");
        }
        data["name"] = "Музыка 1.8.3".into();
        data["tag_name"] = "v1.8.2-build12".into();
        data["assets"][0]["name"] = "Music-1.8.2-build12-arm64.apk".into();
        assert_eq!(android_release(app, 11, &data).unwrap().unwrap().version, "1.8.2");
    }

    #[test]
    fn android_rejects_malformed_patch_versions_even_for_old_builds() {
        let app = AppInfo { name: "Music", version: "1.7.1", repository: "https://github.com/ExtraTools/YandexMusicRS" };
        for version in ["1", "1.7.", "1..2", "1.7.01", "1.7.+1", "1.7.1.1", "1.7.1-beta", "1.7.1/other", "1.7.4294967296"] {
            let data = serde_json::json!({"tag_name": format!("v{version}-build9")});
            assert!(android_release(app, 9, &data).is_err(), "{version}");
        }
    }

    #[test]
    fn release_notes_only_show_changes() {
        let data = serde_json::json!({"body":"Скачать APK\n## Что нового\n\n- **Музыка** в кэше\n- https://example.com\n- История\n## Установка\n- Не показывать"});
        assert_eq!(change_notes(&data), "• Музыка в кэше\n• История");
        assert!(change_notes(&serde_json::json!({"body":"- Произвольный пункт"})).is_empty());
    }

    #[test]
    fn automatic_check_expires_and_ignores_clock_rollback_and_new_install() {
        let data = serde_json::json!({"checked": 90, "installed":7, "release":{"tag_name":"v1.7-build8"}});
        assert!(recent_release(&data, 91, 7).is_some());
        assert!(recent_release(&data, 90 + ANDROID_INTERVAL, 7).is_none());
        assert!(recent_release(&data, 89, 7).is_none());
        assert!(recent_release(&data, 100, 8).is_none());
    }

    #[test]
    fn desktop_only_uses_its_own_stable_channel() {
        let app = AppInfo { name: "yamusic-rs", version: "1.0.0", repository: "https://github.com/ExtraTools/YandexMusicRS" };
        let build = |tag: &str| serde_json::json!({
            "draft": false, "prerelease": false, "tag_name": tag,
            "assets":[{"name":"yamusic-rs.exe","size":12,"digest": format!("sha256:{}", "a".repeat(64)),
                "browser_download_url":format!("{}/releases/download/{tag}/yamusic-rs.exe",app.repository)}]
        });
        let mut beta = build("desktop-v2.0.0");
        beta["prerelease"] = true.into();
        let other = [beta, build("desktop-v2.1.0-beta"), build("v1.9.2-build19"), build("desktop-v1.0.0")];
        assert!(desktop_release(app, &other).unwrap().is_none());
        let release = desktop_release(app, &[build("desktop-v1.10.0"), build("desktop-v1.9.7")]).unwrap().unwrap();
        assert_eq!(release.version, "1.10.0");
        assert!(release.exe.is_some());
        for (k,v) in [("browser_download_url","https://example.org/yamusic-rs.exe"),("name","Installer.exe"),("digest","sha256:0000")] {
            let mut r = build("desktop-v1.0.1");
            r["assets"][0][k] = v.into();
            assert!(desktop_release(app, &[r]).unwrap().unwrap().exe.is_none());
        }
    }

    #[test]
    fn unified_desktop_release_checks_exact_binary_url() {
        let app = AppInfo {name:"yamusic-rs",version:"2.0.0",repository:"https://github.com/ExtraTools/YandexMusicRS"};
        let tag = "v2.1-build25";
        let url = format!("{}/releases/download/{tag}/yamusic-rs.exe",app.repository);
        let mut record = serde_json::json!({"assets":[{"name":"yamusic-rs.exe","browser_download_url":url,
            "size":1000,"digest":format!("sha256:{}","1".repeat(64))}]});
        let r = desktop_files(app,&record,tag,"2.1");
        assert_eq!(r.exe.unwrap().0,url);
        assert!(r.page.ends_with("/tag/v2.1-build25"));
        record["assets"][0]["browser_download_url"] = "https://example.org/yamusic-rs.exe".into();
        assert!(desktop_files(app,&record,tag,"2.1").exe.is_none());
    }

    #[test]
    fn update_uses_the_dedicated_payload_and_exact_repository_after_rename() {
        let app = AppInfo {name:"yamusic-rs", version:"2.3.0", repository:PROJECT};
        let tag = "v2.3.1-build31";
        for root in [PROJECT, PREVIOUS] {
            let url = format!("{root}/releases/download/{tag}/{WINDOWS_UPDATE}");
            let record = serde_json::json!({"html_url": format!("{root}/releases/tag/{tag}"),
                "assets":[{"name":WINDOWS_UPDATE,"browser_download_url":url,
                    "size":1000,"digest":format!("sha256:{}","a".repeat(64))}]});
            let before = AppInfo { repository: PREVIOUS, ..app };
            assert_eq!(desktop_files(before, &record, tag, "2.3.1").exe.as_ref().unwrap().0, url);
            let checked = desktop_files(app, &record, tag, "2.3.1");
            assert_eq!(checked.exe.unwrap().0, url);
            assert_eq!(checked.page, record["html_url"]);
            let mut legacy = record.clone();
            let legacy_url = format!("{root}/releases/download/{tag}/{LEGACY_WINDOWS_UPDATE}");
            legacy["assets"][0]["name"] = LEGACY_WINDOWS_UPDATE.into();
            legacy["assets"][0]["browser_download_url"] = legacy_url.clone().into();
            assert_eq!(desktop_files(app, &legacy, tag, "2.3.1").exe.unwrap().0, legacy_url);
            let mut both = legacy;
            both["assets"].as_array_mut().unwrap().push(record["assets"][0].clone());
            assert_eq!(desktop_files(app, &both, tag, "2.3.1").exe.unwrap().0, url);
            both["assets"][1]["digest"] = "broken".into();
            assert!(desktop_files(app, &both, tag, "2.3.1").exe.is_none());
            both["assets"].as_array_mut().unwrap().push(record["assets"][0].clone());
            assert!(desktop_files(app, &both, tag, "2.3.1").exe.is_none());

            for name in ["YandexMusicRS-2.3.1-Windows-x64-Setup.exe", "update.exe", "Service-Updater.exe.exe"] {
                let mut bad = record.clone();
                bad["assets"][0]["name"] = name.into();
                bad["assets"][0]["browser_download_url"] = format!("{root}/releases/download/{tag}/{name}").into();
                assert!(desktop_files(app, &bad, tag, "2.3.1").exe.is_none());
            }
            let mut other = record;
            other["assets"][0]["browser_download_url"] = url.replace("/ExtraTools/", "/Other/").into();
            assert!(desktop_files(app, &other, tag, "2.3.1").exe.is_none());
        }
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("v0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_version("1.10"), Some((1, 10, 0)));
        assert!(parse_version("v0.10.0") > parse_version("0.9.9"));
        assert_eq!(parse_version("latest"), None);
    }

    #[test]
    fn github_status_contains_only_public_diagnostics() {
        for code in [403, 404, 429, 502] {
            let problem = CheckProblem::Http(code);
            assert!(problem.message().ends_with(&code.to_string()));
            assert!(!problem.label().contains("://"));
        }
        assert!(CheckProblem::Limited(1234).message().contains("до "));
        assert_ne!(CheckProblem::Timeout.message(), CheckProblem::Connect.message());
        assert_ne!(CheckProblem::Tls.label(), CheckProblem::Connect.label());
    }

    #[test]
    fn rate_limit() {
        let headers = |pairs: &[(&'static str, &str)]| {
            let mut h = reqwest::header::HeaderMap::new();
            for (name, value) in pairs {
                h.insert(*name, value.parse().unwrap());
            }
            h
        };
        assert_eq!(retry_at(&headers(&[("retry-after", "120")]), 1000), Some(1120));
        assert_eq!(retry_at(&headers(&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "4600")]), 1000), Some(4600));
        // Сброс по часам GitHub уже прошёл — всё равно ждём минуту.
        assert_eq!(retry_at(&headers(&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "900")]), 1000), Some(1060));
        // 403 не из-за лимита.
        assert_eq!(retry_at(&headers(&[("x-ratelimit-remaining", "41"), ("x-ratelimit-reset", "4600")]), 1000), None);
        assert_eq!(retry_at(&headers(&[]), 1000), None);
    }
}
