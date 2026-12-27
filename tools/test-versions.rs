//! Проверяем исходные модули истории и номера версии без рендера Slint.
struct ReleaseLine { platform: String, text: String }

struct ReleaseNote {
    platform: String,
    version: String,
    notes: String,
}

struct VersionGlyph {
    digit: i32,
    highlighted: bool,
    column: i32,
}

#[path = "../android/src/updates/history.rs"]
mod history;
#[path = "../shared/version.rs"]
mod version;

#[test]
fn current_snapshot_includes_skipped_versions_in_order() {
    let rows = history::missing(
        include_str!("../CHANGELOG.md"),
        13,
        env!("ANDROID_VERSION_CODE").parse().unwrap(),
        env!("ANDROID_VERSION_NAME"),
    ).unwrap();
    let expected = history::releases();
    let skipped: Vec<_> = expected.iter().skip(1).take_while(|r| r.version != "1.8.3").collect();
    assert_eq!(rows.len(), skipped.len());
    for (row, bundled) in rows.into_iter().zip(skipped) {
        let note = ReleaseNote::from(row);
        assert_eq!(note.version, bundled.version);
        assert_eq!(note.notes, bundled.notes);
        assert_eq!(note.platform, bundled.platform);
    }
}

#[test]
fn shared_history_keeps_platform_and_bullet_boundaries() {
    let list = history::releases();
    assert_eq!(list[0].platform, "all");
    assert_eq!(list[1].platform, "android");
    let lines = history::lines("• ПК\n\n• Android: Музыка: тест\n• Windows: ПК\n• Общее: Текст");
    assert_eq!(lines[0].text, "ПК");
    assert_eq!(lines[0].platform, "");
    assert_eq!(lines[1].text, "Музыка: тест");
    assert_eq!(lines[1].platform, "android");
    assert_eq!(lines[2].platform, "pc");
    assert_eq!(lines[3].platform, "all");
}
