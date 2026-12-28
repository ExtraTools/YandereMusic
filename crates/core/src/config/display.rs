//! Лимит кадров интерфейса. Не меняет режим монитора и не влияет на аудиопоток.
pub fn ceiling(rate: u32) -> u16 {
    // Некоторые драйверы и виртуальные дисплеи не сообщают частоту.
    if (15..=1000).contains(&rate) { rate as u16 } else { 60 }
}

pub fn choice(requested: u16, max: u16) -> u16 {
    let max = max.max(15);
    if requested >= max { max } else { (requested.max(15) / 15) * 15 }
}

pub fn limit(enabled: bool, requested: u16, max: u16) -> u16 {
    if enabled { choice(requested, max) } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rates_from_phones_and_monitors() {
        for rate in [30u16, 48, 60, 75, 90, 120, 144, 165, 240, 360] {
            let max = ceiling(u32::from(rate));
            assert_eq!(max, rate);
            let mut last = 0;
            for step in 1..=max.div_ceil(15) {
                let v = limit(true, 15 * step, max);
                assert!(v > last && v <= max);
                assert!(v == max || v % 15 == 0);
                assert_eq!(v, choice(v, max));
                last = v;
            }
            assert_eq!(last, max);
            assert_eq!(limit(false, 30, max), 0);
        }
    }

    #[test]
    fn fallback_and_resolution_changes() {
        assert_eq!(limit(true, 0, ceiling(0)), 15);
        assert_eq!(limit(true, 120, ceiling(60)), 60);
        assert_eq!(limit(true, 120, ceiling(144)), 120);
        assert_eq!(limit(true, 144, ceiling(144)), 144);
        assert_eq!(limit(true, u16::MAX, ceiling(u32::MAX)), 60);
    }
}
