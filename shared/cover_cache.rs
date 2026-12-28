//! Декодированные обложки в UI-потоке. Бюджет относится к пикселям в кэше:
//! экран может временно держать дополнительные ссылки на уже удалённые записи.
//! Обе таблицы разделяют одну строку ключа. При уменьшении лимита больше
//! не приходится искать самую старую запись полным обходом для каждой обложки.
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

struct Entry<T> {
    image: T,
    cost: usize,
    tick: u64,
}

pub(super) struct CoverCache<T> {
    images: HashMap<Rc<str>, Entry<T>>,
    order: BTreeMap<u64, Rc<str>>,
    used: usize,
    tick: u64,
}

impl<T> Default for CoverCache<T> {
    fn default() -> Self {
        Self {
            images: HashMap::new(),
            order: BTreeMap::new(),
            used: 0,
            tick: 0,
        }
    }
}

impl<T> CoverCache<T> {
    pub(super) fn get(&mut self, key: &str) -> Option<&T> {
        let entry = self.images.get_mut(key)?;
        if entry.tick != self.tick {
            let name = self.order.remove(&entry.tick).unwrap();
            self.tick += 1;
            entry.tick = self.tick;
            self.order.insert(self.tick, name);
        }
        Some(&entry.image)
    }

    pub(super) fn insert(&mut self, key: String, image: T, cost: usize, limit: usize) {
        if let Some(old) = self.images.remove(key.as_str()) {
            self.used -= old.cost;
            self.order.remove(&old.tick);
        }
        // Получатель всё равно увидит картинку. Один слишком большой портрет
        // не должен вытеснить все строки списка или остаться сверх лимита.
        if cost == 0 || cost > limit {
            return;
        }
        self.trim(limit - cost);
        self.tick += 1;
        let key = Rc::<str>::from(key);
        self.order.insert(self.tick, key.clone());
        self.images.insert(
            key,
            Entry {
                image,
                cost,
                tick: self.tick,
            },
        );
        self.used += cost;
    }

    pub(super) fn trim(&mut self, limit: usize) {
        while self.used > limit {
            let (_, key) = self.order.pop_first().unwrap();
            let old = self.images.remove(key.as_ref()).unwrap();
            self.used -= old.cost;
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_recent_visible_rows_and_recounts_replacements() {
        let mut c = CoverCache::default();
        for key in ["a", "b", "c"] {
            c.insert(key.into(), key, 4, 12);
        }
        assert_eq!(c.get("a"), Some(&"a"));
        c.insert("d".into(), "d", 3, 12);
        assert!(c.get("b").is_none());
        assert_eq!(c.used, 11);
        c.insert("a".into(), "new", 1, 12);
        assert_eq!(c.used, 8);
        assert_eq!(c.get("a"), Some(&"new"));
        c.insert("large".into(), "large", 13, 12);
        assert_eq!(c.used, 8);
        assert!(c.get("large").is_none());
        c.trim(4);
        assert_eq!(c.get("d"), Some(&"d"));
        assert_eq!(c.get("a"), Some(&"new"));
        assert_eq!(c.used, 4);
        c.clear();
        assert_eq!(c.used, 0);
        assert!(c.get("a").is_none());
    }

    #[test]
    fn cover_memory_limits_hold_while_scrolling_and_trimming() {
        let mut c = CoverCache::default();
        for i in 0usize..10_000 {
            let cost = 4 * (24 + i % 47).pow(2u32);
            let budget = if i < 5000 { 16 << 20 } else { 8 << 20 };
            c.insert(i.to_string(), i, cost, budget);
            assert!(c.used <= budget);
            assert_eq!(c.images.len(), c.order.len());
            assert_eq!(c.get(&i.to_string()), Some(&i));
            if i % 100 == 99 {
                assert_eq!(c.used, c.images.values().map(|e| e.cost).sum::<usize>());
            }
        }
        c.trim(4 << 20);
        assert!(c.used <= 4 << 20);
        assert_eq!(c.get("9999"), Some(&9999));
        c.trim(0);
        assert!(c.images.is_empty() && c.order.is_empty());
    }
}
