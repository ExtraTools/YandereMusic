//! Декодирование единственной карточки и правила её показа. Сеть и UI здесь не нужны.
use serde::{Deserialize, Serialize};
use std::io::Read;

const HOUR: u64 = 3600;
const MAX_AGE: u64 = 7 * 24 * HOUR;
pub(super) const LIMIT: u64 = 8192;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Notice {
    pub enabled: bool,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub action: String,
    min_build: Option<u32>,
    max_build: Option<u32>,
    expires_at: Option<String>,
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

fn plain(text: &str, max: usize, multiline: bool) -> bool {
    text.chars().count() <= max
        && text.chars().all(|c| {
            (multiline && c == '\n')
                || (!c.is_control()
                    && !matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        })
}

impl Notice {
    fn expires(&self) -> Option<u64> {
        match &self.expires_at {
            None => Some(u64::MAX),
            Some(date) => chrono::DateTime::parse_from_rfc3339(date)
                .ok()?
                .timestamp()
                .try_into()
                .ok(),
        }
    }

    pub fn valid(&self) -> bool {
        !self.enabled
            || (valid_id(&self.id)
                && !self.title.trim().is_empty()
                && plain(&self.title, 64, false)
                && plain(&self.body, 480, true)
                && self.body.lines().count() <= 8
                && matches!(self.kind.as_str(), "info" | "news" | "important")
                && matches!(self.action.as_str(), "" | "updates" | "history")
                && self.min_build.unwrap_or(1) > 0
                && self.min_build.unwrap_or(1) <= self.max_build.unwrap_or(u32::MAX)
                && self.expires().is_some())
    }
}

pub(super) fn read<T: serde::de::DeserializeOwned>(reader: impl Read, limit: u64) -> Option<T> {
    let mut bytes = vec![];
    reader.take(limit + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Cache {
    pub checked: u64,
    pub etag: Option<String>,
    pub notice: Notice,
}

#[derive(Default)]
pub(super) struct State {
    pub cache: Option<Cache>,
    pub dismissed: Vec<String>,
    pub attempted: Option<u64>,
}

impl State {
    pub fn due(&self, now: u64, manual: bool) -> bool {
        let age = |then| now.checked_sub(then).unwrap_or(u64::MAX);
        let fresh = self
            .cache
            .as_ref()
            .is_some_and(|c| age(c.checked) < if manual { 30 } else { HOUR });
        !fresh
            && self
                .attempted
                .is_none_or(|t| age(t) >= if manual { 30 } else { 300 })
    }

    pub fn visible(&self, now: u64, build: u32) -> Option<(&Notice, u64)> {
        let record = self.cache.as_ref()?;
        let n = &record.notice;
        let until = n.expires()?.min(record.checked.saturating_add(MAX_AGE));
        if !n.enabled
            || now < record.checked
            || now >= until
            || build < n.min_build.unwrap_or(1)
            || build > n.max_build.unwrap_or(u32::MAX)
            || self.dismissed.contains(&n.id)
        {
            return None;
        }
        Some((n, until - now))
    }

    pub fn dismiss(&mut self, id: String) {
        if valid_id(&id) && !self.dismissed.contains(&id) {
            self.dismissed.insert(0, id);
            self.dismissed.truncate(64);
        }
    }
}

impl Cache {
    // Только подтверждённое удаление или отключение очищает рабочую копию.
    pub fn from_response(
        status: u16,
        etag: Option<String>,
        body: impl Read,
        previous: Option<Self>,
        checked: u64,
    ) -> Option<Self> {
        match status {
            304 => Some(Self {
                checked,
                ..previous?
            }),
            204 | 404 | 410 => Some(Self {
                checked,
                etag: None,
                notice: Notice::default(),
            }),
            200 => {
                let notice: Notice = read(body, LIMIT)?;
                notice.valid().then_some(Self {
                    checked,
                    etag: etag.filter(|v| v.len() <= 160),
                    notice,
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const BODY: &[u8] = br#"{"enabled":true,"id":"first","kind":"info","action":"history","title":"Title","body":"Text","min_build":17,"max_build":18}"#;

    fn sample() -> State {
        State {
            cache: Cache::from_response(200, Some("tag".into()), BODY, None, 100),
            ..State::default()
        }
    }

    #[test]
    fn range_expiry_and_offline_ttl() {
        let mut s = sample();
        assert!(s.visible(100, 16).is_none());
        assert!(s.visible(100, 17).is_some());
        assert!(s.visible(100, 18).is_some());
        assert!(s.visible(100, 19).is_none());
        assert!(s.visible(99, 17).is_none());
        assert!(s.visible(100 + MAX_AGE, 17).is_none());
        s.cache.as_mut().unwrap().notice.expires_at = Some("1970-01-01T00:02:00Z".into());
        assert_eq!(s.visible(100, 17).unwrap().1, 20);
        assert!(s.visible(120, 17).is_none());
    }

    #[test]
    fn dismissal_survives_reload_and_does_not_hide_replacement() {
        let mut s = sample();
        s.dismiss("first".into());
        let serialized = serde_json::to_vec(&s.dismissed).unwrap();
        s.dismissed = read(serialized.as_slice(), LIMIT).unwrap();
        assert!(s.visible(100, 17).is_none());
        s.cache.as_mut().unwrap().notice.id = "second".into();
        assert!(s.visible(100, 17).is_some());
        for i in 0..100 {
            s.dismiss(i.to_string());
        }
        assert_eq!(s.dismissed.len(), 64);
    }

    #[test]
    fn only_a_valid_response_changes_the_cache() {
        let old = sample().cache.unwrap();
        for status in [204, 404, 410] {
            let removed =
                Cache::from_response(status, None, &[][..], Some(old.clone()), 110).unwrap();
            assert!(!removed.notice.enabled);
        }
        let disabled = Cache::from_response(
            200,
            None,
            &br#"{"enabled":false}"#[..],
            Some(old.clone()),
            110,
        )
        .unwrap();
        assert!(!disabled.notice.enabled);
        assert!(Cache::from_response(304, None, &[][..], None, 110).is_none());
        let same = Cache::from_response(304, None, &[][..], Some(old.clone()), 110).unwrap();
        assert_eq!(same.checked, 110);
        assert_eq!(same.notice.id, "first");
        assert_eq!(same.etag, old.etag);
        for bad in [200, 301, 302, 401, 403, 429, 500] {
            assert!(
                Cache::from_response(bad, None, &b"broken"[..], Some(old.clone()), 110).is_none()
            );
        }
    }

    #[test]
    fn unsafe_or_oversized_input_is_rejected() {
        for (name, value) in [
            ("id", json!("../x")),
            ("action", json!("https://example.com")),
            ("url", json!("https://example.com")),
            ("kind", json!("web")),
            ("title", json!("\n")),
            ("body", json!("a".repeat(481))),
            ("title", json!("\u{202e}")),
            ("expires_at", json!("tomorrow")),
            ("max_build", json!(15)),
        ] {
            let mut n: serde_json::Value = serde_json::from_slice(BODY).unwrap();
            n[name] = value;
            let body = n.to_string();
            assert!(
                Cache::from_response(200, None, body.as_bytes(), None, 100).is_none(),
                "{name}"
            );
        }
        let mut large = BODY.to_vec();
        large.resize(LIMIT as usize + 1, b' ');
        assert!(Cache::from_response(200, None, large.as_slice(), None, 100).is_none());
    }

    #[test]
    fn manual_check_has_a_separate_rate_limit() {
        let mut s = sample();
        assert!(!s.due(129, true));
        assert!(s.due(130, true));
        assert!(!s.due(3699, false));
        assert!(s.due(3700, false));
        s.attempted = Some(3700);
        assert!(!s.due(3710, true));
        assert!(s.due(3730, true));
        assert!(!s.due(3730, false));
        assert!(s.due(4000, false));
    }
}
