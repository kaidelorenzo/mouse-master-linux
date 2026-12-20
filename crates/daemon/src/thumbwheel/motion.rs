//! Estimates signed wheel velocity and integrates a short coast after release.

use std::collections::VecDeque;
use std::time::Duration;

use tokio::time::Instant;

// GTK 4.24: SCROLL_CAPTURE_THRESHOLD_MS in gtkeventcontrollerscroll.c
// and DECELERATION_FRICTION in gtkscrolledwindow.c.
const HISTORY: Duration = Duration::from_millis(150);
const FRICTION: f32 = 4.0;
const MIN_SPAN: Duration = Duration::from_millis(80);
const FRAME: Duration = Duration::from_millis(8);

#[derive(Debug, Default)]
pub(super) struct Motion {
    samples: VecDeque<(Instant, i32)>,
    coast: Option<Coast>,
}

#[derive(Debug)]
struct Coast {
    last: Instant,
    remaining: f32,
}

impl Motion {
    /// Only movement in the most recent direction contributes to a flick.
    pub fn observe(&mut self, now: Instant, counts: i32) {
        self.coast = None;
        while self.samples.front().is_some_and(|(t, _)| now.duration_since(*t) > HISTORY) {
            self.samples.pop_front();
        }
        if counts != 0 {
            if self.samples.back().is_some_and(|(_, n)| n.signum() != counts.signum()) {
                self.samples.clear();
            }
            self.samples.push_back((now, counts));
        }
    }

    pub fn velocity(&self, now: Instant) -> f32 {
        let Some(&(first, _)) = self.samples.front() else { return 0.0 };
        // Bluetooth can batch a whole flick into a single report.
        let span = now.duration_since(first).max(MIN_SPAN);
        self.samples.iter().map(|(_, n)| *n as f32).sum::<f32>() / span.as_secs_f32()
    }

    pub fn release(&mut self, now: Instant, velocity: f32) {
        self.samples.clear();
        if velocity != 0.0 {
            self.coast = Some(Coast { last: now, remaining: velocity.clamp(-4800.0, 4800.0) / FRICTION });
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.coast.as_ref().map(|c| c.last + FRAME)
    }

    pub fn tick(&mut self, now: Instant) -> i32 {
        let Some(c) = &mut self.coast else { return 0 };
        let dt = now.duration_since(c.last);
        // Never replay a backlog after suspend or a blocked device operation.
        if dt > FRAME * 10 {
            self.coast = None;
            return 0;
        }
        // Remaining travel decays at the same rate as velocity. Rounding the
        // endpoints keeps fractional movement independent of frame timing.
        let before = c.remaining;
        c.remaining *= (-FRICTION * dt.as_secs_f32()).exp();
        c.last = now;
        let delta = before.round() as i32 - c.remaining.round() as i32;
        if c.remaining.abs() < 5.0 {
            self.coast = None;
        }
        delta
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn velocity_uses_elapsed_time_and_expires_after_gtk_history() {
        let mut motion = Motion::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        motion.observe(start, 12);
        assert_eq!(motion.velocity(start), 150.0);
        motion.observe(at(100), 3);
        assert_eq!(motion.velocity(at(100)), 150.0);
        motion.observe(at(150), 0);
        assert_eq!(motion.velocity(at(150)).round(), 100.0);
        motion.observe(at(151), 0);
        assert_eq!(motion.velocity(at(151)), 37.5);
        motion.observe(at(251), 0);
        assert_eq!(motion.velocity(at(251)), 0.0);
    }

    #[test]
    fn gtk_decay_is_independent_of_frame_spacing() {
        let start = Instant::now();
        let travel = |step| {
            let mut motion = Motion::default();
            motion.release(start, 1200.0);
            (step..=250).step_by(step).map(|ms| motion.tick(start + Duration::from_millis(ms as u64))).sum::<i32>()
        };
        // After 250 ms, 1 - exp(-1) of the 300-unit coast has been emitted.
        assert_eq!(travel(10), 190);
        assert_eq!(travel(25), 190);
    }
}
