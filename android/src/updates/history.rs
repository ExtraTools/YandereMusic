//! Порядок задаёт versionCode. Повторный выпуск с тем же именем не дублирует строку.
use crate::{ReleaseLine, ReleaseNote};
use std::collections::HashSet;

#[path = "../../../shared/history.rs"]
mod bundled;
use bundled::{header, notes, platform, HISTORY};
pub(crate) use bundled::{lines, releases};
#[cfg(test)]
use bundled::PREFIX;

pub(super) struct Entry {
    pub version: String,
    pub notes: String,
    pub platform: &'static str,
}

impl From<Entry> for ReleaseNote {
    fn from(entry: Entry) -> Self {
        Self {
            version: entry.version.into(),
            notes: entry.notes.into(),
            platform: entry.platform.into(),
        }
    }
}

pub(super) fn previous(build: Option<u64>) -> &'static str {
    let mut older = HISTORY
        .split("\n## [")
        .skip(2)
        .filter_map(|s| header(s.lines().next()?));
    let Some((fallback, _)) = older.next() else {
        return "";
    };
    older
        .find(|&(_, number)| Some(u64::from(number)) == build)
        .map_or(fallback, |(version, _)| version)
}

/// Из снимка тега берём строго промежуточные записи. Заголовки доступной и
/// установленной версий уже есть в интерфейсе. Из файла не берём адреса загрузки.
pub(super) fn missing(
    source: &str,
    installed: u32,
    latest: u32,
    version: &str,
) -> Option<Vec<Entry>> {
    let mut sections = source.split("\n## [").skip(1);
    let first = header(sections.next()?.lines().next()?)?;
    if first != (version, latest) || installed >= latest {
        return None;
    }
    let mut last = latest;
    let mut seen = HashSet::from([version]);
    let mut rows: Vec<Entry> = Vec::new();
    for section in sections {
        let (title, body) = section.split_once('\n')?;
        let (name, code) = header(title.trim_end_matches('\r'))?;
        if code >= last || code < installed {
            return None;
        }
        if code == installed {
            rows.retain(|entry| entry.version != name);
            return Some(rows);
        }
        last = code;
        if !seen.insert(name) {
            continue;
        }
        let notes = notes(body);
        if notes.is_empty() {
            return None;
        }
        rows.push(Entry {
            version: name.to_owned(),
            notes,
            platform: platform(body),
        });
    }
    None
}

/// Старые перевыпуски могут иметь больший код, чем уже установленная
/// версия с тем же названием. В списке пропусков их повторять не нужно.
pub(super) fn intermediate(rows: Vec<Entry>) -> Vec<ReleaseNote> {
    let mut known: HashSet<_> = HISTORY.split("\n## [").skip(1)
        .filter_map(|s| Some(header(s.lines().next()?)?.0.to_owned()))
        .collect();
    rows.into_iter().filter(|row| known.insert(row.version.clone()))
        .map(ReleaseNote::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_formatting_does_not_hide_real_notes() {
        let text = "- ***\n".repeat(12) + "- Багфикс.";
        assert_eq!(notes(&text), "• Багфикс.");
    }

    #[test]
    fn bundled_history_has_one_row_per_version() {
        let list = releases();
        assert_eq!(list[0].version, env!("ANDROID_VERSION_NAME"));
        assert_eq!(list[1].version, previous(None));
        assert_eq!(list[1].version, previous(Some(u64::MAX)));
        assert_eq!(previous(Some(14)), "1.9");
        assert_eq!(previous(Some(11)), "1.8.1");
        assert_eq!(previous(Some(17)), previous(None));
        assert_eq!(list.last().unwrap().version, "1.0");
        let builds: Vec<_> = HISTORY
            .split("\n## [")
            .skip(1)
            .map(|s| header(s.lines().next().unwrap()).unwrap().1)
            .collect();
        assert_eq!(builds.len(), list.len());
        assert!(!builds.contains(&17));
        assert_eq!(builds[0].to_string(), env!("ANDROID_VERSION_CODE"));
        assert!(builds.windows(2).all(|pair| pair[0] > pair[1]));
        let mut versions = HashSet::new();
        let mut rows = list.iter().skip_while(|r| r.version != "1.9.2");
        assert_eq!(rows.next().unwrap().version, "1.9.2");
        assert_eq!(rows.next().unwrap().version, "1.9.1");
        for row in &list {
            assert!(versions.insert(row.version.as_str()));
            assert!(row.notes.starts_with("• "));
            assert!(!row.notes.contains("**") && !row.notes.contains("://"));
        }
    }

    #[test]
    fn intermediate_skips_installed_and_older_reissues() {
        let rows = ["1.9.2", env!("ANDROID_VERSION_NAME"), "123.45.67", "123.45.67", "1.9.1"].map(|v| Entry {
            version: v.to_string(), notes: "Описание".to_string(), platform: "android",
        });
        let result = intermediate(Vec::from(rows));
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].version, "123.45.67");
    }

    fn snapshot() -> String {
        // Фиксированный снимок для сценариев с пропуском сборок. Эти проверки
        // не должны зависеть от номера последнего перевыпуска 1.9.2.
        let (_, older) = HISTORY.split_once("\n## [1.9.1]").unwrap();
        format!("\n## [1.9.2]({PREFIX}1.9.2-build19)\n- Обновление\n\n## [1.9.1]{older}")
    }

    #[test]
    fn skipped_releases_are_between_endpoints_in_publication_order() {
        let snapshot = snapshot();
        let rows = missing(&snapshot, 13, 19, "1.9.2").unwrap();
        assert_eq!(
            rows.iter().map(|r| r.version.as_str()).collect::<Vec<_>>(),
            ["1.9.1", "1.9"]
        );
        assert_eq!(missing(&snapshot, 1, 19, "1.9.2").unwrap().len(), 14);
        assert!(missing(&snapshot, 15, 19, "1.9.2").unwrap().is_empty());
    }

    #[test]
    fn reissues_do_not_duplicate_available_skipped_or_installed_versions() {
        let data = snapshot().replace(
            "\n## [1.9.1]",
            &format!("\n## [1.9.2]({PREFIX}1.9.2-build18)\n- A\n\n## [1.9.1]({PREFIX}1.9.1-build16)\n- B\n\n## [1.9.1]"),
        );
        let rows = missing(&data, 14, 19, "1.9.2").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].version, "1.9.1");
        assert_eq!(rows[0].notes, "• B");
        assert!(missing(&data, 15, 19, "1.9.2").unwrap().is_empty());
    }

    #[test]
    fn reject_unrelated_or_truncated_snapshots() {
        let data = snapshot();
        assert!(missing(&data, 14, 20, "1.9.2").is_none());
        assert!(missing(&data, 14, 19, "1.9.3").is_none());
        for malformed in [
            data.replace("build15", "build19"),
            data.replace("build15", "build12"),
            data.replace("github.com", "example.org"),
            data.split("\n## [1.9.1]").next().unwrap().to_string(),
        ] {
            assert!(missing(&malformed, 14, 19, "1.9.2").is_none());
        }
    }
}
