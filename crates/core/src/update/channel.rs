//! Один журнал для двух платформ. Номер RS может меняться без установки,
//! но кандидата на установку выбираем по версии настоящего файла приложения.
use super::{change_notes, parse_version, AppInfo, CheckProblem};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Change {
    pub version: String,
    pub notes: String,
    pub platform: String,
}

#[derive(Debug)]
pub struct Check<T> {
    pub update: Option<T>,
    pub platform: String,
    pub notes: String,
    /// Более новые записи без верхнего ряда, если он вынесен в предложение установки.
    pub history: Vec<Change>,
}

impl<T> Check<T> {
    pub(super) fn save(&self, installed: &str, target: &str) {
        // Не принимаем незагруженный APK или EXE за установленный.
        if self.update.is_some() || self.history.is_empty() {
            return;
        }
        let path = crate::config::dir().join("project-version.json");
        if let Ok(data) = serde_json::to_vec(&(installed, target, &self.history)) {
            if fs::read(&path).is_ok_and(|old| old == data) {
                return;
            }
            let tmp = path.with_extension("tmp");
            let _ = fs::create_dir_all(crate::config::dir())
                .and_then(|_| fs::write(&tmp, data))
                .and_then(|_| fs::rename(tmp, path));
        }
    }
}

fn numeric(s: &str) -> bool {
    s.len() <= 32
        && matches!(s.split('.').count(), 2 | 3)
        && s.split('.')
            .all(|f| f.parse::<u32>().is_ok_and(|n| n.to_string() == f))
}

/// При запуске читаются только подписи для интерфейса. Адресов файлов и
/// данных для установки в этом снимке нет.
pub fn restored(installed: &str, target: &str) -> Vec<Change> {
    let path = crate::config::dir().join("project-version.json");
    if !fs::metadata(&path).is_ok_and(|m| m.len() <= 512 * 1024) {
        return Vec::new();
    }
    let Ok(data) = fs::read(path) else {
        return Vec::new();
    };
    restore(&data, installed, target)
}

fn restore(data: &[u8], installed: &str, target: &str) -> Vec<Change> {
    let Ok((binary, device, rows)) = serde_json::from_slice::<(String, String, Vec<Change>)>(data)
    else {
        return Vec::new();
    };
    let other = if target == "pc" { "android" } else { "pc" };
    let mut previous = parse_version(installed);
    if binary != installed || device != target || rows.len() > 50 {
        return Vec::new();
    }
    for r in rows.iter().rev() {
        let v = parse_version(&r.version);
        if r.platform != other || !numeric(&r.version) || v <= previous || r.notes.len() > 4096 {
            return Vec::new();
        }
        previous = v;
    }
    rows
}

struct Item<'a> {
    data: &'a Value,
    build: u32,
    change: Change,
}

fn entry<'a>(
    app: AppInfo<'_>,
    data: &'a Value,
    installed: u32,
) -> Result<Option<Item<'a>>, CheckProblem> {
    if data["draft"] != false || data["prerelease"] != false {
        return Ok(None);
    }
    let Some((version, code)) = data["tag_name"]
        .as_str()
        .and_then(|s| s.strip_prefix('v'))
        .and_then(|s| s.split_once("-build"))
    else {
        return Ok(None);
    };
    let Ok(build) = code.parse::<u32>() else {
        return Ok(None);
    };
    if !(1..=2_100_000_000).contains(&build)
        || build.to_string() != code
        || build <= installed
        || !numeric(version)
        || parse_version(version) <= parse_version(app.version)
        || parse_version(version) < Some((2, 0, 0))
    {
        return Ok(None);
    }
    let assets = data["assets"].as_array().ok_or(CheckProblem::Invalid)?;
    let has = |name: &str| assets.iter().any(|a| a["name"] == name);
    let apk = has(&format!("Music-{version}-build{code}-arm64.apk"));
    let pc = has(super::WINDOWS_UPDATE) || has(super::LEGACY_WINDOWS_UPDATE)
        || has(&format!("YandexMusicRS-{version}-Windows-x64-Setup.exe"))
        || has(&format!("YandexMusicRS-{version}-Windows-x64-Portable.zip"));
    let platform = match (apk, pc) {
        (true, true) => "all",
        (false, true) => "pc",
        (true, false) => "android",
        _ => return Err(CheckProblem::Invalid),
    };
    // Метка в описании страхует от частичной публикации комплекта файлов.
    for line in data["body"].as_str().unwrap_or_default().lines() {
        if let Some(declared) = line
            .trim()
            .strip_prefix("<!-- rs:")
            .and_then(|v| v.strip_suffix(" -->"))
        {
            if declared != platform {
                return Err(CheckProblem::Invalid);
            }
        }
    }
    Ok(Some(Item {
        data,
        build,
        change: Change {
            version: version.into(),
            platform: platform.into(),
            notes: change_notes(data),
        },
    }))
}

/// При пропуске нескольких выпусков более свежий выпуск другой платформы
/// не должен скрыть обязательную установку. После неё номер догонит журнал.
pub(super) fn select<T>(
    app: AppInfo<'_>,
    records: &[Value],
    installed: u32,
    target: &str,
    resolve: impl FnOnce(&Value) -> Result<T, CheckProblem>,
) -> Result<Check<T>, CheckProblem> {
    let mut items = Vec::new();
    for record in records {
        if let Some(item) = entry(app, record, installed)? {
            items.push(item);
        }
    }
    items.sort_unstable_by_key(|r| std::cmp::Reverse(r.build));
    let mut seen = std::collections::HashSet::new();
    items.retain(|r| seen.insert(r.change.version.clone()));
    let mut result = Check {
        update: None,
        history: vec![],
        platform: String::new(),
        notes: String::new(),
    };
    if let Some(i) = items
        .iter()
        .position(|r| matches!(r.change.platform.as_str(), "all") || r.change.platform == target)
    {
        let pending = &items[i];
        result.update = Some(resolve(pending.data)?);
        result.platform = pending.change.platform.clone();
        result.notes = pending.change.notes.clone();
        items.drain(..=i);
    } else if records.len() >= 50
        && !items.is_empty()
        && !records.iter().any(|r| {
            r["tag_name"]
                .as_str()
                .and_then(|t| t.strip_prefix('v'))
                .and_then(|t| t.split_once("-build"))
                .is_some_and(|(v, _)| numeric(v) && parse_version(v) <= parse_version(app.version))
        })
    {
        // Записи за пределами ответа могут содержать обновление для этого устройства.
        return Err(CheckProblem::Invalid);
    }
    result.history = items.into_iter().map(|r| r.change).collect();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    const APP: AppInfo<'static> = AppInfo {
        name: "yamusic-rs",
        version: "2.0",
        repository: "https://github.com/ExtraTools/YandexMusicRS",
    };
    fn record(patch: u32, kind: &str) -> Value {
        let mut files = vec![];
        if kind != "pc" {
            files.push(
                serde_json::json!({"name":format!("Music-2.0.{patch}-build{}-arm64.apk",24+patch)}),
            );
        }
        if kind != "android" {
            files.push(serde_json::json!({"name":"yamusic-rs.exe"}));
        }
        serde_json::json!({"tag_name":format!("v2.0.{patch}-build{}",24+patch),
            "draft":false,"prerelease":false,"assets":files,
            "body":format!("<!-- rs:{kind} -->\n## Что нового\n- Пример")})
    }
    #[test]
    fn both_update_names_identify_a_pc_release() {
        for name in [super::super::WINDOWS_UPDATE, super::super::LEGACY_WINDOWS_UPDATE] {
            let mut entry = record(1, "pc");
            entry["assets"][0]["name"] = name.into();
            let r = select(APP, &[entry], 24, "pc", |v| Ok(v["tag_name"].clone())).unwrap();
            assert_eq!(r.update.unwrap(), "v2.0.1-build25");
        }
    }

    #[test]
    fn only_a_different_platform_advances_without_download() {
        for (target, other) in [("pc", "android"), ("android", "pc")] {
            let r = select(
                APP,
                &[record(2, other), record(1, other), record(1, other)],
                24,
                target,
                |_| -> Result<(), _> { panic!() },
            )
            .unwrap();
            assert!(r.update.is_none());
            assert_eq!(r.history.len(), 2);
            assert_eq!(r.history[0].version, "2.0.2");
            assert_eq!(r.history[1].notes, "• Пример");
            let bytes = serde_json::to_vec(&("2.0", target, &r.history)).unwrap();
            assert_eq!(restore(&bytes, "2.0", target).len(), 2);
            assert!(restore(&bytes, "2.0.1", target).is_empty());
            assert!(restore(&bytes, "2.0", other).is_empty());
        }
    }
    #[test]
    fn missed_installation_wins_over_newer_metadata() {
        let r = select(
            APP,
            &[record(1, "pc"), record(3, "pc"), record(2, "all")],
            24,
            "android",
            |v| Ok(v["tag_name"].clone()),
        )
        .unwrap();
        assert_eq!(r.update.unwrap(), "v2.0.2-build26");
        assert_eq!(r.history[0].version, "2.0.1");
        assert_eq!(r.platform, "all");
    }
    #[test]
    fn drafts_betas_and_incomplete_releases_cannot_advance() {
        let mut draft = record(1, "all");
        draft["draft"] = true.into();
        let mut beta = record(2, "all");
        beta["prerelease"] = true.into();
        assert!(select(APP, &[draft, beta], 24, "pc", |_| Ok(()))
            .unwrap()
            .history
            .is_empty());
        let mut incomplete = record(1, "all");
        incomplete["assets"].as_array_mut().unwrap().pop();
        assert!(select(APP, &[incomplete], 24, "pc", |_| Ok(())).is_err());
    }
}
