//! Текст строк очереди на обеих платформах. Между сменами трека исходный
//! массив неизменяем, поэтому для строки достаточно знать её индекс.

use std::cell::RefCell;
use std::rc::Rc;

// Несколько экранов текста. Обложки живут отдельно и подчиняются своим лимитам.
const SLOTS: usize = 64;

struct Slot<T> {
    index: usize,
    row: Rc<T>,
}

pub struct WindowRows<T> {
    len: usize,
    build: Box<dyn Fn(usize) -> T>,
    slots: RefCell<Vec<Option<Slot<T>>>>,
}

impl<T> WindowRows<T> {
    pub fn new(len: usize, build: impl Fn(usize) -> T + 'static) -> Self {
        Self {
            len,
            build: Box::new(build),
            slots: RefCell::new(Vec::new()),
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Прямой доступ и при прыжке в конец. Соседние строки занимают разные
    /// ячейки, при совпадении ячейки индекс проверяется целиком.
    pub fn get(&self, index: usize) -> Option<Rc<T>> {
        if index >= self.len {
            return None;
        }
        let pos = index % SLOTS;
        if let Some(Some(slot)) = self.slots.borrow().get(pos) {
            if slot.index == index {
                return Some(Rc::clone(&slot.row));
            }
        }
        let row = Rc::new((self.build)(index));
        let mut slots = self.slots.borrow_mut();
        if slots.is_empty() {
            slots.resize_with(self.len.min(SLOTS), || None);
        }
        slots[pos] = Some(Slot {
            index,
            row: Rc::clone(&row),
        });
        Some(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn opening_queue_does_not_format_hidden_tracks() {
        let calls = Rc::new(Cell::new(0));
        let counter = calls.clone();
        let rows = WindowRows::new(50_000, move |i| {
            counter.set(counter.get() + 1);
            i
        });
        assert_eq!(rows.len(), 50_000);
        assert!(rows.slots.borrow().is_empty());
        assert_eq!(calls.get(), 0);
        for _ in 0..3 {
            for i in 0..14 {
                assert_eq!(*rows.get(i).unwrap(), i);
            }
        }
        assert_eq!(calls.get(), 14);
        assert_eq!(*rows.get(49_999).unwrap(), 49_999);
        assert_eq!(calls.get(), 15);
        assert!(rows.get(50_000).is_none());
    }

    #[test]
    fn reuse_does_not_mix_rows_or_retain_the_whole_list() {
        let rows = WindowRows::new(500, |i| i);
        let old = Rc::downgrade(&rows.get(0).unwrap());
        for i in 1..500 {
            assert_eq!(*rows.get(i).unwrap(), i);
        }
        assert!(old.upgrade().is_none());
        assert_eq!(rows.slots.borrow().len(), SLOTS);
        assert_eq!(*rows.get(0).unwrap(), 0);
        assert_eq!(*rows.get(SLOTS).unwrap(), SLOTS);
        assert!(WindowRows::new(0, |_| unreachable!()).get(0).is_none());
    }
}
