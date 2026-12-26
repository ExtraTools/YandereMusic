//! Вшитая в APK история из CHANGELOG.md. Внешние ссылки остаются на GitHub.
use crate::ReleaseNote;

const HISTORY: &str = include_str!("../../../CHANGELOG.md");

// В старых тегах могла отсутствовать третья цифра. Сопоставляем номер
// сборки из URL с отображаемой версией из заголовка.
pub(super) fn previous(build: Option<u64>) -> &'static str {
    let mut older = HISTORY.split("\n## [").skip(2).filter_map(|section| {
        let (version, url) = section.lines().next()?.split_once("](")?;
        let (_, number) = url.strip_suffix(')')?.rsplit_once("-build")?;
        Some((version, number.parse::<u64>().ok()?))
    });
    let Some((fallback, _)) = older.next() else {
        return "";
    };
    build
        .and_then(|code| older.find(|&(_, number)| code == number))
        .map_or(fallback, |(version, _)| version)
}

pub(crate) fn releases() -> Vec<ReleaseNote> {
    HISTORY
        .split("\n## [")
        .skip(1)
        .filter_map(|section| {
            let (header, body) = section.split_once('\n')?;
            let (version, _) = header.split_once("](")?;
            let notes = body
                .lines()
                .filter_map(|line| line.strip_prefix("- "))
                .map(|line| format!("• {}", line.replace("**", "").replace('`', "")))
                .collect::<Vec<_>>()
                .join("\n");
            Some(ReleaseNote {
                version: version.into(),
                notes: notes.into(),
            })
        })
        .collect()
}

#[test]
fn bundled_history_starts_with_installed_version() {
    let list = releases();
    assert_eq!(list[0].version, env!("ANDROID_VERSION_NAME"));
    assert_eq!(list[1].version, previous(None));
    assert_eq!(list[1].version, previous(Some(u64::MAX)));
    assert_eq!(previous(Some(14)), "1.9");
    assert_eq!(previous(Some(11)), "1.8.1");
    assert_eq!(list.last().unwrap().version, "1.0");
    let mut seen = std::collections::HashSet::new();
    for row in &list {
        assert!(seen.insert(row.version.as_str()));
        assert!(row.notes.starts_with("• "));
        assert!(!row.notes.contains("**") && !row.notes.contains("://"));
    }
}
