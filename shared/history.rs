//! Встроенная история для Android и ПК. Только текст, без адресов установщиков.
use super::{ReleaseLine, ReleaseNote};
use std::collections::HashSet;

pub(super) const HISTORY: &str = include_str!("../CHANGELOG.md");
pub(super) const PREFIX: &str = "https://github.com/ExtraTools/YandexMusicRS/releases/tag/v";

fn numeric_version(name: &str) -> bool {
    name.len() <= 32
        && matches!(name.split('.').count(), 2 | 3)
        && name
            .split('.')
            .all(|s| s.parse::<u32>().is_ok_and(|n| n.to_string() == s))
}

pub(super) fn header(line: &str) -> Option<(&str, u32)> {
    let (version, url) = line.split_once("](")?;
    let (tag, number) = url
        .strip_prefix(PREFIX)
        .or_else(|| url.strip_prefix("https://github.com/ExtraTools/YandereMusic/releases/tag/v"))?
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

pub(super) fn notes(body: &str) -> String {
    body.lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter(|s| !s.trim().is_empty() && !s.contains("://"))
        .filter_map(|s| {
            let text: String = s.chars().filter(|c| !c.is_control()
                && !matches!(c, '*' | '`' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
                .take(300).collect();
            let text = text.trim();
            (!text.is_empty()).then(|| format!("• {text}"))
        })
        .take(12)
        .collect::<Vec<_>>()
        .join("\n")
}

// До первой версии для ПК в журнале были только выпуски Android.
pub(super) fn platform(body: &str) -> &'static str {
    match body.trim_start().lines().next().map(str::trim) {
        Some("<!-- rs:all -->") => "all",
        Some("<!-- rs:pc -->") => "pc",
        _ => "android",
    }
}

pub(crate) fn lines(text: &str) -> Vec<ReleaseLine> {
    text.lines()
        .map(|s| s.trim().trim_start_matches('•').trim())
        .filter(|s| !s.is_empty())
        .map(|s| {
            let (platform, value) = match s.split_once(": ") {
                Some(("Windows", body)) => ("pc", body),
                Some(("Android", body)) => ("android", body),
                Some(("Общее", body)) => ("all", body),
                _ => ("", s),
            };
            ReleaseLine {
                platform: platform.into(),
                text: value.into(),
            }
        })
        .collect()
}

pub(crate) fn releases() -> Vec<ReleaseNote> {
    let mut seen = HashSet::new();
    HISTORY
        .split("\n## [")
        .skip(1)
        .filter_map(|section| {
            let (title, body) = section.split_once('\n')?;
            let (name, _) = header(title.trim_end_matches('\r'))?;
            seen.insert(name).then(|| ReleaseNote {
                version: name.into(),
                notes: notes(body).into(),
                platform: platform(body).into(),
            })
        })
        .collect()
}
