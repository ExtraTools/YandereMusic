//! Общие правила показа. Время в секундах UTC передаёт вызывающая сторона.
use super::{html::Html, poster::Poster};
use serde::{Deserialize, Serialize};
use std::io::Read;

const HOUR: u64 = 3600;
const MAX_AGE: u64 = 7 * 24 * HOUR;
pub const LIMIT: u64 = 512 * 1024;

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Notice {
    enabled: Option<bool>,
    pub id: String,
    pub title: String,
    pub body: String,
    pub html: Option<Html>,
    pub poster: Option<Poster>,
    pub kind: String,
    pub action: String,
    platform: String,
    min_build: Option<u32>,
    max_build: Option<u32>,
    min_version: Option<String>,
    max_version: Option<String>,
    starts_at: Option<String>,
    expires_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Feed {
    Many { enabled: bool, items: Vec<Notice> },
    One(Box<Notice>),
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

pub(super) fn safe_char(c: char) -> bool {
    !c.is_control() && !matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn plain(text: &str, max: usize, multiline: bool) -> bool {
    text.chars().count() <= max
        && text
            .chars()
            .all(|c| (multiline && c == '\n') || safe_char(c))
}

type Version = (u32, u32, u32);

fn version(s: &str) -> Option<Version> {
    let mut parts = s.split('.');
    let number = |v: &str| v.parse::<u32>().ok().filter(|n| n.to_string() == v);
    let result = (
        number(parts.next()?)?,
        number(parts.next()?)?,
        number(parts.next().unwrap_or("0"))?,
    );
    parts.next().is_none().then_some(result)
}

fn instant(value: &Option<String>, default: u64) -> Option<u64> {
    match value {
        None => Some(default),
        Some(s) => chrono::DateTime::parse_from_rfc3339(s)
            .ok()?
            .timestamp()
            .try_into()
            .ok(),
    }
}

#[derive(Copy, Clone, Debug)]
pub struct Audience {
    pub platform: &'static str,
    pub version: &'static str,
    pub build: Option<u32>,
}

impl Notice {
    fn window(&self) -> Option<(u64, u64)> {
        let start = instant(&self.starts_at, 0)?;
        let end = instant(&self.expires_at, u64::MAX)?;
        (start < end).then_some((start, end))
    }

    fn versions(&self) -> Option<(Version, Version)> {
        let min = match &self.min_version {
            Some(s) => version(s)?,
            None => Version::default(),
        };
        let max = match &self.max_version {
            Some(s) => version(s)?,
            None => (u32::MAX, u32::MAX, u32::MAX),
        };
        (min <= max).then_some((min, max))
    }

    fn valid(&self) -> bool {
        valid_id(&self.id)
            && !self.title.trim().is_empty()
            && plain(&self.title, 64, false)
            && plain(&self.body, 480, true)
            && self.body.lines().count() <= 8
            && matches!(self.kind.as_str(), "info" | "news" | "important")
            && matches!(self.action.as_str(), "" | "updates" | "history" | "windows")
            && matches!(self.platform.as_str(), "" | "all" | "android" | "windows")
            && self.min_build.unwrap_or(1) > 0
            && self.min_build.unwrap_or(1) <= self.max_build.unwrap_or(u32::MAX)
            && !(self.platform == "windows"
                && (self.min_build.is_some() || self.max_build.is_some()))
            && self.window().is_some()
            && self.versions().is_some()
    }

    fn applies(&self, user: Audience) -> bool {
        if self.enabled == Some(false)
            || (!matches!(self.platform.as_str(), "" | "all") && self.platform != user.platform)
        {
            return false;
        }
        // Старые фильтры по versionCode относятся исключительно к APK.
        if self.min_build.is_some() || self.max_build.is_some() {
            let Some(build) = user.build else {
                return false;
            };
            if build < self.min_build.unwrap_or(1) || build > self.max_build.unwrap_or(u32::MAX) {
                return false;
            }
        }
        if self.min_version.is_none() && self.max_version.is_none() {
            return true;
        }
        self.versions()
            .zip(version(user.version))
            .is_some_and(|((min, max), v)| (min..=max).contains(&v))
    }
}

impl Feed {
    pub fn valid(&self) -> bool {
        match self {
            Self::One(n) => n.enabled == Some(false) || (n.enabled == Some(true) && n.valid()),
            Self::Many { items, .. } => {
                items.len() <= 6
                    && items
                        .iter()
                        .enumerate()
                        .all(|(i, n)| n.valid() && items[..i].iter().all(|other| other.id != n.id))
            }
        }
    }

    fn items(&self) -> &[Notice] {
        match self {
            Self::One(n) if n.enabled == Some(true) => std::slice::from_ref(n),
            Self::Many {
                enabled: true,
                items,
            } => items,
            _ => &[],
        }
    }
}

pub fn read<T: serde::de::DeserializeOwned>(reader: impl Read, limit: u64) -> Option<T> {
    let mut bytes = vec![];
    reader.take(limit + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Cache {
    pub checked: u64,
    pub etag: Option<String>,
    pub notice: Feed,
}

#[derive(Default)]
pub struct State {
    pub cache: Option<Cache>,
    pub dismissed: Vec<String>,
    pub presented: Vec<String>,
    pub attempted: Option<u64>,
}

#[derive(Default)]
pub struct Snapshot<'a> {
    pub items: Vec<&'a Notice>,
    pub first_new: Option<usize>,
    /// Ближайшее начало или окончание показа, даже без сети.
    pub change_in: Option<u64>,
}

fn remember(ids: &mut Vec<String>, id: &str) {
    if valid_id(id) {
        ids.retain(|v| v != id);
        ids.insert(0, id.to_owned());
        ids.truncate(64);
    }
}

impl State {
    /// При возврате после ошибки можно повторить запрос через пять минут.
    /// Для ручной проверки есть отдельное ограничение.
    pub fn wait(&self, now: u64, manual: bool) -> u64 {
        let delay = |then: u64, interval: u64| {
            now.checked_sub(then)
                .map_or(0, |age| interval.saturating_sub(age))
        };
        let cached = self
            .cache
            .as_ref()
            .map_or(0, |c| delay(c.checked, if manual { 30 } else { HOUR / 4 }));
        let attempted = self
            .attempted
            .map_or(0, |t| delay(t, if manual { 30 } else { 300 }));
        cached.max(attempted)
    }

    /// Открытое окно не учащает запросы при сбое сети.
    pub fn next_check(&self, now: u64) -> u64 {
        let delay = self
            .attempted
            .and_then(|t| now.checked_sub(t))
            .map_or(0, |age| (HOUR / 4).saturating_sub(age));
        delay.max(self.wait(now, false))
    }

    pub fn snapshot(&self, now: u64, user: Audience) -> Snapshot<'_> {
        let mut out = Snapshot::default();
        let Some(record) = self.cache.as_ref() else {
            return out;
        };
        let latest = record.checked.saturating_add(MAX_AGE);
        if now < record.checked || now >= latest {
            return out;
        }
        for n in record.notice.items() {
            if !n.applies(user) || self.dismissed.contains(&n.id) {
                continue;
            }
            let Some((start, end)) = n.window() else {
                continue;
            };
            let end = end.min(latest);
            if start >= end || now >= end {
                continue;
            }
            let next = if start > now {
                start
            } else {
                if out.first_new.is_none() && !self.presented.contains(&n.id) {
                    out.first_new = Some(out.items.len());
                }
                out.items.push(n);
                end
            };
            out.change_in = Some(out.change_in.unwrap_or(u64::MAX).min(next - now));
        }
        out
    }

    pub fn dismiss(&mut self, id: &str) {
        remember(&mut self.dismissed, id);
    }
    pub fn present(&mut self, id: &str) {
        remember(&mut self.presented, id);
    }
}

impl Cache {
    /// Будущие новости готовим заранее. Уже скрытые и истёкшие постеры
    /// не должны снова занимать память при запуске или ответе 304.
    pub fn posters<'a>(&'a self, user: Audience, now: u64, hidden: &'a [String]) -> impl Iterator<Item = &'a Poster> {
        self.notice.items().iter()
            .filter(move |n| n.applies(user) && !hidden.contains(&n.id)
                && n.window().is_some_and(|(_, end)| now < end))
            .filter_map(|n| n.poster.as_ref())
    }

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
                notice: Feed::Many {
                    enabled: false,
                    items: vec![],
                },
            }),
            200 => {
                let notice: Feed = read(body, LIMIT)?;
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

    const ANDROID: Audience = Audience {
        platform: "android",
        version: "2.0",
        build: Some(17),
    };
    const PC: Audience = Audience {
        platform: "windows",
        version: "2.0.0",
        build: None,
    };
    impl State {
        fn visible(&self, now: u64, build: u32) -> Option<(&Notice, u64)> {
            let frame = self.snapshot(
                now,
                Audience {
                    build: Some(build),
                    ..ANDROID
                },
            );
            Some((*frame.items.first()?, frame.change_in?))
        }
        fn due(&self, now: u64, manual: bool) -> bool {
            self.wait(now, manual) == 0
        }
    }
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
        let Feed::One(n) = &mut s.cache.as_mut().unwrap().notice else {
            unreachable!()
        };
        n.expires_at = Some("1970-01-01T00:02:00Z".into());
        assert_eq!(s.visible(100, 17).unwrap().1, 20);
        assert!(s.visible(120, 17).is_none());
    }

    #[test]
    fn dismissal_survives_reload_and_does_not_hide_replacement() {
        let mut s = sample();
        s.dismiss("first");
        let serialized = serde_json::to_vec(&s.dismissed).unwrap();
        s.dismissed = read(serialized.as_slice(), LIMIT).unwrap();
        assert!(s.visible(100, 17).is_none());
        let Feed::One(n) = &mut s.cache.as_mut().unwrap().notice else {
            unreachable!()
        };
        n.id = "second".into();
        assert!(s.visible(100, 17).is_some());
        for i in 0..100 {
            s.dismiss(&i.to_string());
        }
        assert_eq!(s.dismissed.len(), 64);
    }

    #[test]
    fn only_a_valid_response_changes_the_cache() {
        let old = sample().cache.unwrap();
        for status in [204, 404, 410] {
            let removed =
                Cache::from_response(status, None, &[][..], Some(old.clone()), 110).unwrap();
            assert!(removed.notice.items().is_empty());
        }
        let disabled = Cache::from_response(
            200,
            None,
            &br#"{"enabled":false}"#[..],
            Some(old.clone()),
            110,
        )
        .unwrap();
        assert!(disabled.notice.items().is_empty());
        assert!(Cache::from_response(304, None, &[][..], None, 110).is_none());
        let same = Cache::from_response(304, None, &[][..], Some(old.clone()), 110).unwrap();
        assert_eq!(same.checked, 110);
        assert_eq!(same.notice.items()[0].id, "first");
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
        assert!(!s.due(999, false));
        assert!(s.due(1000, false));
        s.attempted = Some(1000);
        assert!(!s.due(1010, true));
        assert!(s.due(1030, true));
        assert!(!s.due(1030, false));
        assert!(s.due(1300, false));
        assert_eq!(s.next_check(1300), 600);
        assert_eq!(s.next_check(1900), 0);
        assert_eq!(s.next_check(99), 0);
    }
    #[test]
    fn old_cache_and_read_ids_survive_an_upgrade() {
        let raw = br#"{"checked":99,"etag":"v1","notice":{"enabled":true,"id":"old","kind":"info","action":"history","title":"One","body":"plain text","min_build":1,"max_build":null,"expires_at":null}}"#;
        let s = State {
            cache: read(&raw[..], LIMIT),
            presented: vec!["old".into()],
            ..Default::default()
        };
        let news = s.snapshot(100, ANDROID);
        assert_eq!(news.items[0].body, "plain text");
        assert_eq!(news.first_new, None);
        assert!(s.snapshot(100, PC).items.is_empty());
        let next: Cache =
            serde_json::from_slice(&serde_json::to_vec(s.cache.as_ref().unwrap()).unwrap())
                .unwrap();
        assert!(next.notice.items().iter().eq(news.items));
    }

    #[test]
    fn corrupt_html_does_not_replace_valid_news() {
        let mut state = sample();
        let data = br#"{"enabled":true,"id":"bad","kind":"news","title":"X","html":"<script>test</script>"}"#;
        if let Some(new) = Cache::from_response(200, None, &data[..], state.cache.clone(), 150) {
            state.cache = Some(new);
        }
        assert_eq!(state.snapshot(151, ANDROID).items[0].id, "first");
        assert_eq!(state.cache.unwrap().checked, 100);
    }

    fn parse(value: &serde_json::Value) -> Option<Cache> {
        Cache::from_response(
            200,
            None,
            &serde_json::to_vec(value).unwrap()[..],
            None,
            100,
        )
    }

    fn item(id: &str) -> serde_json::Value {
        json!({"id": id, "kind":"news", "title":"Новость"})
    }

    #[test]
    fn audiences_and_scheduled_changes_offline() {
        let mut scheduled = item("late");
        scheduled["starts_at"] = json!("1970-01-01T00:02:00Z");
        scheduled["expires_at"] = json!("1970-01-01T03:02:15+03:00");
        let mut pc = item("pc");
        pc["platform"] = json!("windows");
        let mut phone = item("phone");
        phone["min_build"] = json!(17);
        let mut both = item("all");
        both["min_version"] = json!("1.9.9");
        both["max_version"] = json!("2.0");
        let mut s = State {
            cache: parse(&json!({"enabled":true, "items":[pc,scheduled,phone,both]})),
            ..Default::default()
        };
        let ids = |snap: Snapshot<'_>| {
            snap.items
                .into_iter()
                .map(|n| n.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(s.snapshot(119, ANDROID)), ["phone", "all"]);
        assert_eq!(ids(s.snapshot(119, PC)), ["pc", "all"]);
        assert_eq!(s.snapshot(119, PC).change_in, Some(1));
        assert_eq!(ids(s.snapshot(120, ANDROID)), ["late", "phone", "all"]);
        assert_eq!(s.snapshot(120, ANDROID).change_in, Some(15));
        assert_eq!(ids(s.snapshot(135, PC)), ["pc", "all"]);
        assert_eq!(
            ids(s.snapshot(
                135,
                Audience {
                    version: "2.0.1",
                    ..PC
                }
            )),
            ["pc"]
        );
        s.present("pc");
        assert_eq!(s.snapshot(100, PC).first_new, Some(1));
        s.present("all");
        assert_eq!(s.snapshot(100, PC).first_new, None);
        assert_eq!(s.snapshot(120, PC).first_new, Some(1));
        s.dismiss("pc");
        assert_eq!(ids(s.snapshot(135, PC)), ["all"]);
    }

    #[test]
    fn batch_is_atomic_bounded_and_unambiguous() {
        for v in [
            json!({"enabled":true, "items":[item("x"),item("x")]}),
            json!({"enabled":true, "items":[item("x"), {"id":"broken"}]}),
            json!({"enabled":true, "items":[], "unrelated":false}),
            json!({"enabled":true, "items":(0..7).map(|i| item(&i.to_string())).collect::<Vec<_>>()}),
            json!({"enabled":true, "id":"x","title":"text","kind":"info","min_version":"2.2","max_version":"2.1"}),
            json!({"enabled":true, "id":"x","title":"text","kind":"info","platform":"windows","min_build":1}),
            json!({"enabled":true, "id":"x","title":"text","kind":"info","starts_at":"2031-01-01T00:00:00Z","expires_at":"2030-01-01T00:00:00Z"}),
            item("missing-enabled"),
        ] {
            assert!(parse(&v).is_none(), "{v}");
        }
        assert!(parse(&json!({"enabled":true, "items":[]}))
            .unwrap()
            .notice
            .items()
            .is_empty());
    }

    #[test]
    fn cache_round_trip_preserves_legacy_and_formatted_data() {
        let mut news = item("entry");
        news["html"] = json!("<p>Включи <b>Мою волну</b></p>");
        let legacy = sample().cache.unwrap();
        for c in [
            legacy,
            parse(&json!({"enabled":true, "items":[news]})).unwrap(),
        ] {
            let bytes = serde_json::to_vec(&c).unwrap();
            let copy: Cache = read(&bytes[..], LIMIT * 2).unwrap();
            assert!(copy.notice.valid());
            assert_eq!(copy.notice.items()[0].id, c.notice.items()[0].id);
        }
    }
}
