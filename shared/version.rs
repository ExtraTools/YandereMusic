//! Подсветка номера версии в интерфейсе Android и ПК. На выбор обновления не влияет.
use super::VersionGlyph;
use std::{fs, path::Path};

fn parts(text: &str) -> Option<[u32; 3]> {
    let mut fields = text.split('.');
    let number = |s: &str| s.parse::<u32>().ok().filter(|v| v.to_string() == s);
    let major = number(fields.next()?)?;
    let minor = number(fields.next()?)?;
    let patch = number(fields.next().unwrap_or("0"))?;
    fields.next().is_none().then_some([major, minor, patch])
}

// Храним пару номеров и при повторном запуске не заменяем предыдущую
// версию текущей. Маркер отделён от настроек аккаунта и очищаемого кэша.
pub(super) fn remember(
    dir: &Path,
    current: &str,
    fallback: impl FnOnce() -> &'static str,
) -> String {
    let Some(now) = parts(current) else {
        return String::new();
    };
    let path = dir.join("installed-version");
    let saved = fs::read_to_string(&path).unwrap_or_default();
    // У повторного выпуска versionCode растёт, а отображаемый номер может
    // уменьшиться. Предыдущий номер берём с устройства без сравнения порядка.
    let different = |text| parts(text).is_some_and(|v| v != now);
    let previous = match saved.split_once(' ') {
        Some((last, prev)) if last == current && different(prev) => return prev.into(),
        Some((last, _)) if different(last) => last,
        _ => fallback(),
    };
    let tmp = path.with_extension("tmp");
    let _ = fs::create_dir_all(dir)
        .and_then(|_| fs::write(&tmp, format!("{current} {previous}")))
        .and_then(|_| fs::rename(tmp, path));
    previous.into()
}

pub(super) fn glyphs(from: &str, to: &str) -> Vec<VersionGlyph> {
    let Some(new) = parts(to) else {
        return Vec::new();
    };
    let highlight = match parts(from) {
        Some(old) if old == new => 3,
        Some(old) if old[0] != new[0] => 0,
        // С базовой версии 1.9 (1.9.0) выделяем «9.2», с 1.9.1 только «2».
        Some(old) if old[1] != new[1] || old[2] == 0 => 1,
        _ if to.matches('.').count() == 1 => 1,
        _ => 2,
    };
    let (mut part, mut column) = (0, 0);
    to.bytes()
        .map(|symbol| {
            let highlighted = part >= highlight;
            let digit = if symbol == b'.' {
                part += 1;
                -1
            } else {
                column += 1;
                i32::from(symbol - b'0')
            };
            VersionGlyph {
                digit,
                highlighted,
                column: column - 1,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlighted_suffix() {
        for (from, to, suffix) in [
            ("1.9.1", "1.9.2", "2"),
            ("1.9", "1.9.2", "9.2"),
            ("1.9.0", "1.9.2", "9.2"),
            ("1.9.2", "1.9.3", "3"),
            ("1.9.3", "1.9.2", "2"),
            ("1.9.3", "1.9.12", "12"),
            ("1.9.9", "1.10", "10"),
            ("1.9.9", "1.10.2", "10.2"),
            ("1.9.9", "2.0", "2.0"),
            ("1.9", "1.9.0", ""),
            ("", "1.9.3", "3"),
        ] {
            let marks = glyphs(from, to);
            assert_eq!(marks.len(), to.len());
            for (i, glyph) in marks.iter().enumerate() {
                assert_eq!(
                    glyph.highlighted,
                    i >= to.len() - suffix.len(),
                    "{from} → {to}"
                );
            }
        }
    }

    #[test]
    fn dots_do_not_start_a_reel() {
        let marks = glyphs("1.9", "1.10.2");
        let reels: Vec<_> = marks.iter().map(|g| (g.digit, g.column)).collect();
        assert_eq!(reels, [(1, 0), (-1, 0), (1, 1), (0, 2), (-1, 2), (2, 3)]);
        for bad in [
            "",
            "1",
            "..",
            "1.9.",
            "1.09.2",
            "+2.3",
            "1.9.2.3",
            "1.9.4294967296",
        ] {
            assert!(glyphs("1.9", bad).is_empty());
        }
    }

    #[test]
    fn previous_version_survives_restart_and_skipped_updates() {
        let dir = std::env::temp_dir().join(format!("music-version-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        assert_eq!(remember(&dir, "1.9", || "1.8.3"), "1.8.3");
        assert_eq!(remember(&dir, "1.9.3", || unreachable!()), "1.9");
        assert_eq!(remember(&dir, "1.9.3", || unreachable!()), "1.9");
        assert_eq!(remember(&dir, "1.9.2", || unreachable!()), "1.9.3");
        assert_eq!(remember(&dir, "1.9.2", || unreachable!()), "1.9.3");
        fs::write(dir.join("installed-version"), "broken").unwrap();
        assert_eq!(remember(&dir, "1.9.3", || "1.9.2"), "1.9.2");
        fs::remove_dir_all(&dir).unwrap();
    }
}
