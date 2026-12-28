// SPDX-License-Identifier: GPL-3.0-only
//! Optional presentation budget for RS windows. No thread, blocking wait or polling.
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq)]
pub(super) enum Frame {
    Draw,
    Pending,
    WakeIn(Duration, u64),
}

#[derive(Default)]
pub(super) struct Pacer {
    interval: Option<Duration>,
    deadline: Option<Instant>,
    waiting: bool,
    serial: u64,
}

impl Pacer {
    pub(super) fn set_limit(&mut self, fps: u16) -> bool {
        let interval = (fps > 0).then(|| Duration::from_nanos(1_000_000_000 / u64::from(fps)));
        if self.interval == interval {
            return false;
        }
        self.interval = interval;
        self.reset();
        true
    }

    fn reset(&mut self) {
        self.deadline = None;
        self.waiting = false;
        self.serial = self.serial.wrapping_add(1);
    }

    pub(super) fn deferred(&self) -> bool {
        self.waiting
    }

    pub(super) fn wake(&mut self, ticket: u64) -> bool {
        self.waiting && self.serial == ticket && core::mem::take(&mut self.waiting)
    }

    pub(super) fn frame(&mut self, new_surface: bool) -> Frame {
        if self.interval.is_none() {
            return Frame::Draw;
        }
        self.poll(Instant::now(), new_surface)
    }

    fn poll(&mut self, now: Instant, new_surface: bool) -> Frame {
        let Some(period) = self.interval else { return Frame::Draw };
        if new_surface {
            self.reset();
        }
        let due = self.deadline.unwrap_or(now);
        // Slint timers use milliseconds. A small allowance avoids alternating
        // skipped refreshes when a vsync arrives a fraction of a ms early.
        let remaining = due.saturating_duration_since(now);
        if remaining > Duration::from_micros(450) {
            if self.waiting {
                return Frame::Pending;
            }
            self.waiting = true;
            self.serial = self.serial.wrapping_add(1);
            let delay_ms = remaining.as_micros().div_ceil(1000) as u64;
            return Frame::WakeIn(Duration::from_millis(delay_ms), self.serial);
        }
        self.waiting = false;
        // Hold the original phase through minor jitter. After a stall, discard
        // missed frames instead of sending a catch-up burst.
        let late = now.saturating_duration_since(due);
        self.deadline = Some(if late >= period { now + period } else { due + period });
        Frame::Draw
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_adds_no_wait_or_timer() {
        let mut p = Pacer::default();
        for _ in 0..500 { assert_eq!(p.frame(false), Frame::Draw); }
        assert!(!p.deferred());
    }
    #[test]
    fn one_timer_in_a_burst_and_no_stale_callbacks() {
        let mut p = Pacer::default();
        let start = Instant::now();
        assert!(p.set_limit(15));
        assert_eq!(p.poll(start, false), Frame::Draw);
        let Frame::WakeIn(delay, ticket) = p.poll(start, false) else { panic!() };
        assert_eq!(delay, Duration::from_millis(67));
        assert!(p.deferred());
        assert!(!p.set_limit(15));
        for _ in 0..1000 { assert_eq!(p.poll(start, false), Frame::Pending); }
        assert!(p.wake(ticket));
        assert!(!p.wake(ticket));
        assert_eq!(p.poll(start + delay, false), Frame::Draw);
        let Frame::WakeIn(_, token) = p.poll(start + delay, false) else { panic!() };
        assert!(p.set_limit(0));
        assert!(!p.wake(token));
        assert_eq!(p.poll(start + delay, false), Frame::Draw);
    }
    #[test]
    fn stationary_time_does_not_accumulate_and_new_surfaces_show_immediately() {
        let now = Instant::now();
        let mut p = Pacer::default();
        p.set_limit(30);
        assert_eq!(p.poll(now, false), Frame::Draw);
        let Frame::WakeIn(_, ticket) = p.poll(now, false) else { panic!() };
        assert_eq!(p.poll(now, true), Frame::Draw);
        assert!(!p.wake(ticket));
        let later = now + Duration::from_secs(60);
        assert_eq!(p.poll(later, false), Frame::Draw);
        assert!(matches!(p.poll(later, false), Frame::WakeIn(..)));
    }
    #[test]
    fn sustained_invalidations_meet_each_cap_without_drift() {
        for fps in [15, 30, 45, 60, 75, 90, 120, 144, 165, 240] {
            let mut p = Pacer::default();
            p.set_limit(fps);
            let now = Instant::now();
            let frames = (0..10000).filter(|ms|
                p.poll(now + Duration::from_millis(*ms), false) == Frame::Draw
            ).count();
            assert!(frames.abs_diff(usize::from(fps)*10) <= 1, "{fps} {frames}");
        }
    }
}
