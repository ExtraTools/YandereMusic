//! Вшитая в APK история из CHANGELOG.md. Внешние ссылки остаются на GitHub.
use crate::ReleaseNote;

pub(crate) fn releases() -> Vec<ReleaseNote> {
    include_str!("../../../CHANGELOG.md")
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
    assert_eq!(list.last().unwrap().version, "1.0");
    let mut seen = std::collections::HashSet::new();
    for row in &list {
        assert!(seen.insert(row.version.as_str()));
        assert!(row.notes.starts_with("• "));
        assert!(!row.notes.contains("**") && !row.notes.contains("://"));
    }
}
