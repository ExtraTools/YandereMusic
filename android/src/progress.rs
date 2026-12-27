//! Данные для частых обновлений позиции. Храним только то, что меняется
//! во время воспроизведения. Текст строк уже находится в модели Slint.

use std::cell::Cell;

#[derive(Default)]
pub(crate) struct Clock {
    bar: Cell<Option<(f32, f32)>>,
    position: Cell<Option<u64>>,
    countdown: Cell<Option<u64>>,
}

impl Clock {
    /// Запоминаем только последнее выведенное значение. После открытия плеера,
    /// изменения размера и полного обновления состояния снова передаём точную долю.
    pub fn bar_changed(&self, fraction: f32, pixels: f32) -> bool {
        if let Some((old, width)) = self.bar.get() {
            if pixels >= 1.0 && width == pixels && fraction > 0.0 && fraction < 1.0
                && (old * width).round() == (fraction * pixels).round() {
                return false;
            }
        }
        self.bar.set(Some((fraction, pixels)));
        true
    }

    pub fn position_changed(&self, seconds: f32) -> bool {
        let value = Some(seconds.max(0.0) as u64);
        self.position.replace(value) != value
    }

    pub fn countdown_changed(&self, seconds: f32) -> bool {
        let value = Some(seconds.ceil().max(0.0) as u64);
        self.countdown.replace(value) != value
    }
}

#[derive(Default)]
pub(crate) struct Lyrics {
    starts: Vec<f32>,
    ordered: bool,
}

impl Lyrics {
    pub fn new(starts: impl Iterator<Item = f32>) -> Self {
        let starts: Vec<_> = starts.collect();
        let ordered = starts.is_sorted();
        Self { starts, ordered }
    }

    pub fn line(&self, position: f32) -> i32 {
        if self.starts.is_empty() {
            return -1;
        }
        let limit = position + 0.2;
        if self.ordered {
            self.starts
                .partition_point(|&t| t <= limit)
                .saturating_sub(1) as i32
        } else {
            // В некоторых текстах время идёт вразнобой. Не меняем порядок
            // строк и выбираем последнюю подходящую, как до оптимизации.
            self.starts.iter().rposition(|&t| t <= limit).unwrap_or(0) as i32
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_skips_only_the_same_pixel_and_keeps_seek_precision() {
        let clock = Clock::default();
        assert!(clock.bar_changed(0.5, 400.0));
        assert!(!clock.bar_changed(0.501, 400.0));
        assert!(clock.bar_changed(0.502, 400.0));
        assert!(clock.bar_changed(0.5, 400.0));
        assert!(clock.bar_changed(0.5, 800.0));
        assert!(clock.bar_changed(0.50001, 0.0));
        assert!(clock.bar_changed(0.50002, 0.0));
        assert!(clock.bar_changed(0.99999, 800.0));
        assert!(clock.bar_changed(1.0, 800.0));
        assert!(clock.bar_changed(0.00001, 800.0));
        assert!(clock.bar_changed(0.0, 800.0));
    }

    #[test]
    fn passive_bar_tracks_each_physical_pixel() {
        for width in [275.5_f32, 383.0, 555.5, 1184.0, 1792.0] {
            let clock = Clock::default();
            let mut shown = -1.0_f32;
            let mut updates = 0;
            for step in (0..=1200).chain((0..1200).rev()) {
                let fraction = step as f32 / 1200.0;
                if clock.bar_changed(fraction, width) {
                    shown = fraction;
                    updates += 1;
                }
                assert_eq!((fraction * width).round(), (shown * width).round());
            }
            if width == 383.0 { assert!(updates <= 772); }
        }
    }

    #[test]
    fn only_reformat_when_visible_seconds_change() {
        let clock = Clock::default();
        for (t, changed) in [
            (0.0, true),
            (0.99, false),
            (1.0, true),
            (1.9, false),
            (0.5, true),
        ] {
            assert_eq!(clock.position_changed(t), changed);
        }
        assert!(clock.countdown_changed(60.0));
        assert!(!clock.countdown_changed(59.1));
        assert!(clock.countdown_changed(59.0));
        assert!(clock.countdown_changed(0.0));
        assert!(!clock.countdown_changed(-1.0));
    }

    #[test]
    fn synchronized_lines_match_reverse_search_even_after_seeking() {
        for starts in [
            vec![],
            vec![2.0],
            vec![1.0, 3.0, 3.0, 8.0],
            vec![5.0, 1.0, 4.0],
            vec![1.0, f32::NAN, 4.0],
            (0..1000).map(|i| i as f32 * 0.5).collect(),
        ] {
            let lyrics = Lyrics::new(starts.iter().copied());
            for pos in [0.0, 2.799, 2.8, 8.0, 590.0, 65.2, 1.0, -0.5, f32::NAN] {
                let old = starts
                    .iter()
                    .rposition(|&t| t <= pos + 0.2)
                    .map_or(if starts.is_empty() { -1 } else { 0 }, |i| i as i32);
                assert_eq!(lyrics.line(pos), old);
            }
        }
    }
}
