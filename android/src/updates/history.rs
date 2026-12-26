//! Порядок в истории задаёт versionCode. Один versionName может встречаться дважды.
use crate::ReleaseNote;
use std::collections::HashSet;

const HISTORY: &str = include_str!("../../../CHANGELOG.md");
const PREFIX: &str = "https://github.com/ExtraTools/YandereMusic/releases/tag/v";

pub(super) struct Entry {
    pub version: String,
    pub notes: String,
    pub original: bool,
}

impl From<Entry> for ReleaseNote {
    fn from(entry: Entry) -> Self {
        Self {
            version: entry.version.into(),
            notes: entry.notes.into(),
            original: entry.original,
        }
    }
}

fn numeric_version(name: &str) -> bool {
    name.len() <= 32
        && matches!(name.split('.').count(), 2 | 3)
        && name
            .split('.')
            .all(|s| s.parse::<u32>().is_ok_and(|n| n.to_string() == s))
}

fn header(line: &str) -> Option<(&str, u32)> {
    let (version, url) = line.split_once("](")?;
    let (tag, number) = url
        .strip_prefix(PREFIX)?
        .strip_suffix(')')?
        .rsplit_once("-build")?;
    let code: u32 = number.parse().ok()?;
    // Короткие теги 1.7 и 1.8 использовались и для первых исправлений.
    let short = matches!(
        (tag, version, code),
        ("1.7", "1.7.1", 9) | ("1.8", "1.8.1", 11)
    );
    (numeric_version(version)
        && (version == tag || short)
        && (1..=2_100_000_000).contains(&code)
        && number == code.to_string())
    .then_some((version, code))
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

fn notes(body: &str) -> String {
    body.lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter(|s| !s.trim().is_empty() && !s.contains("://"))
        .take(12)
        .map(|s| {
            let text: String = s.chars().filter(|c| !c.is_control()
                && !matches!(c, '*' | '`' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
                .take(300).collect();
            format!("• {text}")
        })
        .collect::<Vec<_>>()
        .join("\n")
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
    let mut rows = Vec::new();
    for section in sections {
        let (title, body) = section.split_once('\n')?;
        let (name, code) = header(title.trim_end_matches('\r'))?;
        if code >= last || code < installed {
            return None;
        }
        if code == installed {
            return Some(rows);
        }
        let notes = notes(body);
        if notes.is_empty() {
            return None;
        }
        rows.push(Entry {
            version: name.to_owned(),
            notes,
            original: !seen.insert(name),
        });
        last = code;
    }
    None
}

pub(crate) fn releases() -> Vec<ReleaseNote> {
    let mut seen = HashSet::new();
    HISTORY
        .split("\n## [")
        .skip(1)
        .filter_map(|section| {
            let (title, body) = section.split_once('\n')?;
            let (name, _) = header(title.trim_end_matches('\r'))?;
            Some(ReleaseNote {
                version: name.into(),
                notes: notes(body).into(),
                original: !seen.insert(name),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_history_keeps_both_editions_and_one_installed_row() {
        let list = releases();
        assert_eq!(list[0].version, env!("ANDROID_VERSION_NAME"));
        assert_eq!(list[1].version, previous(None));
        assert_eq!(list[1].version, previous(Some(u64::MAX)));
        assert_eq!(previous(Some(14)), "1.9");
        assert_eq!(previous(Some(11)), "1.8.1");
        assert_eq!(previous(Some(17)), "1.9.3");
        assert_eq!(list.last().unwrap().version, "1.0");
        let builds: Vec<_> = HISTORY
            .split("\n## [")
            .skip(1)
            .map(|s| header(s.lines().next().unwrap()).unwrap().1)
            .collect();
        assert_eq!(builds.len(), list.len());
        assert_eq!(builds[0].to_string(), env!("ANDROID_VERSION_CODE"));
        assert!(builds.windows(2).all(|pair| pair[0] > pair[1]));
        let first = builds.iter().position(|&b| b == 16).unwrap();
        let second = builds.iter().position(|&b| b == 18).unwrap();
        assert!(list[first].original);
        assert!(!list[second].original);
        assert_eq!(list[first].version, list[second].version);
        for row in &list {
            assert!(row.notes.starts_with("• "));
            assert!(!row.notes.contains("**") && !row.notes.contains("://"));
        }
    }

    fn snapshot() -> String {
        let marker = format!("\n## [1.9.2]({PREFIX}1.9.2-build18)");
        format!("{marker}{}", HISTORY.split_once(&marker).unwrap().1)
    }

    #[test]
    fn skipped_releases_are_between_endpoints_in_publication_order() {
        let snapshot = snapshot();
        let rows = missing(&snapshot, 15, 18, "1.9.2").unwrap();
        assert_eq!(
            rows.iter().map(|r| r.version.as_str()).collect::<Vec<_>>(),
            ["1.9.3", "1.9.2"]
        );
        assert!(rows[1].original && rows[1].notes.contains("прокрутку"));
        assert_eq!(missing(&snapshot, 1, 18, "1.9.2").unwrap().len(), 16);
        assert!(missing(&snapshot, 17, 18, "1.9.2").unwrap().is_empty());
        let old = &snapshot[snapshot.find("\n## [1.9.3]").unwrap()..];
        let rows = missing(old, 15, 17, "1.9.3").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].version, "1.9.2");
    }

    #[test]
    fn reject_unrelated_or_truncated_snapshots() {
        let data = snapshot();
        assert!(missing(&data, 15, 19, "1.9.2").is_none());
        assert!(missing(&data, 15, 18, "1.9.3").is_none());
        for malformed in [
            data.replace("build17", "build18"),
            data.replace("build17", "build14"),
            data.replace("github.com", "example.org"),
            data.split("\n## [1.9.1]").next().unwrap().to_string(),
        ] {
            assert!(missing(&malformed, 15, 18, "1.9.2").is_none());
        }
    }
}
