//! Thumb wheel processing when the wheel is diverted.

mod motion;

use motion::Motion;
use tokio::time::Instant;

use hidpp::features::thumbwheel::{Event, RotationStatus, ThumbwheelInfo};

use crate::actions::Direction;
use crate::config::{ScrollAxis, ThumbScroll, ThumbwheelBinding};
use crate::input::WHEEL_UNIT;

/// Zoom mode: how many times a full turn doubles the zoom at speed 1.
const ZOOM_DOUBLINGS_PER_TURN: f32 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ThumbOutput {
    /// High resolution scroll (vertical, horizontal).
    Scroll(i32, i32),
    /// One step of an action binding.
    Step(Direction),
    /// Pinch zoom by a factor (above 1 zooms in).
    Zoom(f32),
    /// The wheel stopped: end the pinch.
    ZoomEnd,
    Tap,
}

impl ScrollAxis {
    fn delta(self, amount: i32) -> Option<(i32, i32)> {
        match self {
            _ if amount == 0 => None,
            Self::Horizontal => Some((0, amount)),
            Self::Vertical => Some((amount, 0)),
        }
    }
}

#[derive(Debug)]
pub struct ThumbwheelTracker {
    binding: ThumbwheelBinding,
    native_resolution: f32,
    diverted_resolution: f32,
    direction: f32,
    invert: bool,
    acc: f32,
    remainder: f32,
    has_touch: bool,
    touching: bool,
    motion: Motion,
    started: Instant,
}

impl ThumbwheelTracker {
    pub fn new(binding: ThumbwheelBinding, info: &ThumbwheelInfo) -> ThumbwheelTracker {
        ThumbwheelTracker {
            binding,
            native_resolution: info.native_resolution.max(1) as f32,
            diverted_resolution: info.diverted_resolution.max(1) as f32,
            direction: info.default_direction as f32,
            invert: false,
            acc: 0.0,
            remainder: 0.0,
            has_touch: info.has_touch,
            touching: false,
            motion: Motion::default(),
            started: Instant::now(),
        }
    }

    /// Inverts the rotation direction (for scrolling and action steps alike).
    pub fn inverted(mut self, invert: bool) -> ThumbwheelTracker {
        self.invert = invert;
        self
    }

    pub fn binding(&self) -> &ThumbwheelBinding {
        &self.binding
    }

    fn scroll(&mut self, ev: &Event, sign: f32, config: ThumbScroll) -> Option<(i32, i32)> {
        let touch = self.has_touch && ev.touch;
        if !self.touching && (touch || ev.status == RotationStatus::Start) {
            self.remainder = 0.0;
        }
        let counts = i32::from(ev.rotation);
        let scale = sign * self.native_resolution * WHEEL_UNIT as f32 / self.diverted_resolution
            * config.speed.clamp(0.1, 10.0);
        self.remainder += counts as f32 * scale;
        let whole = self.remainder.trunc() as i32;
        self.remainder -= whole as f32;

        if config.momentum && self.has_touch {
            if touch || self.touching {
                let now = Instant::now();
                // A release report can carry the final counts of the flick.
                self.motion.observe(now, counts);
                if !touch {
                    let velocity = self.motion.velocity(now);
                    let flick = velocity.abs() >= self.diverted_resolution;
                    self.motion.release(now, if flick { velocity * scale } else { 0.0 });
                }
            } else if counts != 0 {
                // Untouched motion cancels a coast and cannot seed the next flick.
                self.motion = Motion::default();
            }
        }
        self.touching = touch;
        tracing::trace!(
            elapsed_us = self.started.elapsed().as_micros() as u64, raw = ev.rotation,
            status = ?ev.status, touch, axis = ?config.axis, emitted = whole,
            coasting = self.motion.deadline().is_some(), "thumbwheel"
        );
        config.axis.delta(whole)
    }

    pub fn coast_deadline(&self) -> Option<Instant> {
        self.motion.deadline()
    }

    pub fn coast_tick(&mut self) -> Option<(i32, i32)> {
        let ThumbwheelBinding::Scroll(ThumbScroll { axis, .. }) = self.binding else { return None };
        let emitted = self.motion.tick(Instant::now());
        tracing::trace!(?axis, emitted, "thumbwheel coast");
        axis.delta(emitted)
    }

    pub fn event(&mut self, ev: &Event) -> Vec<ThumbOutput> {
        let mut out = Vec::new();
        if ev.single_tap {
            out.push(ThumbOutput::Tap);
        }
        let sign = if self.invert { -self.direction } else { self.direction };
        let units = ev.rotation as f32 * sign;
        match &self.binding {
            ThumbwheelBinding::Default => {}
            ThumbwheelBinding::Scroll(config) => {
                if let Some((v, h)) = self.scroll(ev, sign, *config) {
                    out.push(ThumbOutput::Scroll(v, h));
                }
            }
            ThumbwheelBinding::Zoom { .. } if ev.rotation == 0 => {
                if ev.status == RotationStatus::Stop {
                    out.push(ThumbOutput::ZoomEnd);
                }
            }
            ThumbwheelBinding::Zoom { speed } => {
                let turns = units / self.diverted_resolution;
                out.push(ThumbOutput::Zoom(2f32.powf(turns * ZOOM_DOUBLINGS_PER_TURN * speed.clamp(0.1, 10.0))));
            }
            ThumbwheelBinding::Actions { step_degrees, .. } => {
                if ev.status == RotationStatus::Start {
                    self.acc = 0.0;
                }
                let step = (step_degrees.clamp(3.0, 180.0) / 360.0 * self.diverted_resolution).max(1.0);
                self.acc += units;
                while self.acc.abs() >= step {
                    let dir = if self.acc > 0.0 { Direction::Right } else { Direction::Left };
                    out.push(ThumbOutput::Step(dir));
                    self.acc -= step * self.acc.signum();
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::Action;

    fn scroll(speed: f32) -> ThumbwheelBinding {
        ThumbwheelBinding::Scroll(ThumbScroll { speed, ..Default::default() })
    }

    fn info() -> ThumbwheelInfo {
        ThumbwheelInfo {
            native_resolution: 18,
            diverted_resolution: 120,
            default_direction: -1,
            has_timestamp: true,
            has_touch: true,
            has_proximity: true,
            has_single_tap: true,
        }
    }

    fn ev(rotation: i16, status: RotationStatus) -> Event {
        Event { rotation, timestamp: 0, status, touch: true, proximity: true, single_tap: false }
    }

    fn trial() -> ThumbwheelTracker {
        let binding = ThumbwheelBinding::Scroll(ThumbScroll {
            speed: 0.25,
            axis: ScrollAxis::Vertical,
            momentum: true,
            ..Default::default()
        });
        ThumbwheelTracker::new(binding, &ThumbwheelInfo { native_resolution: 20, ..info() })
    }

    #[tokio::test(start_paused = true)]
    async fn precision_hold_and_reversal_do_not_coast() {
        use RotationStatus::*;
        let release = Event { touch: false, ..ev(0, Stop) };
        let mut t = trial();
        assert_eq!(t.event(&ev(-1, Start)), [ThumbOutput::Scroll(5, 0)]);
        t.event(&release);
        assert!(t.coast_deadline().is_none());
        assert_eq!(t.event(&ev(-24, Active)), [ThumbOutput::Scroll(120, 0)]);
        t.event(&ev(0, Stop));
        assert!(t.coast_deadline().is_none());
        tokio::time::advance(std::time::Duration::from_secs(3)).await;
        t.event(&release);
        assert!(t.coast_deadline().is_none());
        t.event(&ev(-24, Start));
        assert_eq!(t.event(&ev(1, Active)), [ThumbOutput::Scroll(-5, 0)]);
        t.event(&release);
        assert!(t.coast_deadline().is_none());
    }

    #[test]
    fn momentum_requires_an_observed_touch() {
        let mut t = trial();
        for status in [RotationStatus::Start, RotationStatus::Stop] {
            t.event(&Event { touch: false, ..ev(24, status) });
            assert!(t.coast_deadline().is_none());
        }
        t.event(&ev(0, RotationStatus::Inactive));
        t.event(&Event { touch: false, ..ev(0, RotationStatus::Inactive) });
        assert!(t.coast_deadline().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn flick_decays_and_stops_on_contact_or_stall() {
        use RotationStatus::*;
        let mut t = trial().inverted(true);
        for status in [Stop, Inactive] {
            t.event(&ev(-8, Start));
            t.event(&Event { touch: false, ..ev(-4, status) });
            // Real MX Master 4 reports can repeat the released state.
            let deadline = t.coast_deadline().unwrap();
            t.event(&Event { touch: false, ..ev(0, Inactive) });
            assert_eq!(t.coast_deadline(), Some(deadline));
            tokio::time::sleep_until(t.coast_deadline().unwrap()).await;
            let (v, h) = t.coast_tick().unwrap();
            assert!(v < 0 && h == 0);
            t.event(&ev(0, Inactive));
            assert!(t.coast_deadline().is_none());
        }
        let release = Event { touch: false, ..ev(0, Stop) };
        t.event(&ev(-24, Active));
        t.event(&release);
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        assert_eq!(t.coast_tick(), None);
        assert!(t.coast_deadline().is_none());

        t.event(&ev(-24, Active));
        t.event(&release);
        let mut total = 0;
        for _ in 0..200 {
            let Some(deadline) = t.coast_deadline() else { break };
            tokio::time::sleep_until(deadline).await;
            total += t.coast_tick().unwrap_or_default().0;
        }
        assert!(t.coast_deadline().is_none());
        // GTK friction gives 1500 / 4 units, less the final five-unit coast cutoff.
        assert!((-375..=-370).contains(&total));
    }

    #[test]
    fn scroll_matches_native_speed() {
        let mut t = ThumbwheelTracker::new(scroll(1.0), &info());
        // A full turn in diverted units is 120; natively that is 18 notches.
        let mut total = 0;
        for _ in 0..12 {
            for o in t.event(&ev(-10, RotationStatus::Active)) {
                if let ThumbOutput::Scroll(0, v) = o {
                    total += v;
                }
            }
        }
        assert_eq!(total, 18 * 120);
    }

    #[test]
    fn every_count_has_the_same_weight_through_reversals_and_release() {
        use RotationStatus::*;
        let mut t = trial();
        for n in [1, 30, -30, 1, -1] {
            assert_eq!(t.event(&ev(n, Active)), [ThumbOutput::Scroll(-5 * i32::from(n), 0)]);
        }
        let release = Event { touch: false, ..ev(3, Stop) };
        assert_eq!(t.event(&release), [ThumbOutput::Scroll(-15, 0)]);
    }

    #[test]
    fn keeps_fractions_until_release() {
        use RotationStatus::*;
        let mut t = ThumbwheelTracker::new(scroll(0.25), &info());
        assert_eq!(t.event(&ev(-1, Start)), [ThumbOutput::Scroll(0, 4)]);
        assert!(t.event(&ev(0, Stop)).is_empty());
        assert_eq!(t.event(&ev(-1, Start)), [ThumbOutput::Scroll(0, 5)]);
        assert_eq!(t.event(&ev(-1, Active)), [ThumbOutput::Scroll(0, 4)]);
        assert!(t.event(&Event { touch: false, ..ev(0, Inactive) }).is_empty());
        assert_eq!(t.event(&ev(-1, Start)), [ThumbOutput::Scroll(0, 4)]);
    }

    #[test]
    fn no_touch_uses_rotation_sessions() {
        for has_touch in [false, true] {
            let mut t = ThumbwheelTracker::new(scroll(0.25), &ThumbwheelInfo { has_touch, ..info() });
            let start = Event { touch: !has_touch, ..ev(-1, RotationStatus::Start) };
            for _ in 0..2 {
                assert_eq!(t.event(&start), [ThumbOutput::Scroll(0, 4)]);
            }
        }
    }

    #[test]
    fn action_steps() {
        let binding = ThumbwheelBinding::Actions {
            left: Action::Builtin { id: "volume-down".into() },
            right: Action::Builtin { id: "volume-up".into() },
            step_degrees: 30.0,
        };
        let mut t = ThumbwheelTracker::new(binding, &info());
        // 30 degrees = 10 diverted units. Rotation -25 with direction -1 is +25 (right).
        let out = t.event(&ev(-25, RotationStatus::Start));
        assert_eq!(out, vec![ThumbOutput::Step(Direction::Right), ThumbOutput::Step(Direction::Right)]);
        let out = t.event(&ev(-5, RotationStatus::Active));
        assert_eq!(out, vec![ThumbOutput::Step(Direction::Right)]);
    }

    #[test]
    fn zoom_doubles_every_third_of_a_turn() {
        let mut t = ThumbwheelTracker::new(ThumbwheelBinding::Zoom { speed: 1.0 }, &info());
        let mut zoom = 1.0;
        // Rotation -10 with direction -1 is to the right: zoom in.
        for _ in 0..4 {
            for o in t.event(&ev(-10, RotationStatus::Active)) {
                if let ThumbOutput::Zoom(f) = o {
                    zoom *= f;
                }
            }
        }
        assert!((zoom - 2.0).abs() < 1e-3, "{zoom}");
        let out = t.event(&ev(10, RotationStatus::Active));
        assert!(matches!(out[..], [ThumbOutput::Zoom(f)] if f < 1.0), "{out:?}");
        assert_eq!(t.event(&ev(0, RotationStatus::Stop)), vec![ThumbOutput::ZoomEnd]);
    }

    #[test]
    fn inverted_swaps_direction() {
        let mut t = ThumbwheelTracker::new(scroll(1.0), &info()).inverted(true);
        let out = t.event(&ev(-10, RotationStatus::Active));
        assert!(matches!(out[0], ThumbOutput::Scroll(0, v) if v < 0));
    }

    #[test]
    fn tap() {
        let mut t = ThumbwheelTracker::new(ThumbwheelBinding::Default, &info());
        let mut e = ev(0, RotationStatus::Inactive);
        e.single_tap = true;
        assert_eq!(t.event(&e), vec![ThumbOutput::Tap]);
    }
}
