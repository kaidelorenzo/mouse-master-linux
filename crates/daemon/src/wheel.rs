//! Main wheel movement while reporting through HID++.

use std::num::NonZeroU8;

use crate::input::WHEEL_UNIT;

#[derive(Debug, PartialEq)]
pub enum WheelOutput {
    Scroll(i32),
    Zoom(f64),
}

#[derive(Default)]
pub struct Wheel {
    precision: bool,
    zooming: bool,
    /// Quarter units carried between reports during precision scrolling.
    remainder: i32,
}

impl Wheel {
    /// Changing speed within a pinch keeps the same gesture alive.
    pub fn set_mode(&mut self, precision: bool, zooming: bool) -> bool {
        if self.precision != precision || self.zooming != zooming {
            self.remainder = 0;
        }
        self.precision = precision;
        std::mem::replace(&mut self.zooming, zooming) && !zooming
    }

    pub fn needs_diversion(&self, hires: bool, step: Option<NonZeroU8>) -> bool {
        self.zooming || self.precision || (hires && step.is_some())
    }

    pub fn motion(&mut self, delta: i16, hires: bool, multiplier: u8, step: Option<NonZeroU8>) -> Option<WheelOutput> {
        if delta == 0 {
            return None;
        }
        let divisor = if hires { i32::from(multiplier.max(1)) } else { 1 };
        if self.zooming {
            // Scale the exponent so four precision steps equal one normal step.
            let notches = f64::from(delta) / f64::from(divisor);
            let distance = if self.precision { notches / 4.0 } else { notches };
            return Some(WheelOutput::Zoom(1.1_f64.powf(distance.clamp(-10.0, 10.0))));
        }

        let delta = i32::from(delta);
        let mut units = match (hires, step) {
            (true, Some(step)) => delta * i32::from(step.get()),
            _ => delta * WHEEL_UNIT / divisor,
        };
        if self.precision {
            let total = units + self.remainder;
            self.remainder = total % 4;
            units = total / 4;
        }
        (units != 0).then_some(WheelOutput::Scroll(units))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precision_scales_zoom_without_rounding_away_single_counts() {
        let mut wheel = Wheel::default();
        let step = NonZeroU8::new(1);
        for hires in [true, false] {
            for delta in [-1, 1] {
                assert!(!wheel.set_mode(false, true));
                let Some(WheelOutput::Zoom(normal)) = wheel.motion(delta, hires, 15, step) else { panic!() };
                assert!(!wheel.set_mode(true, true));
                let Some(WheelOutput::Zoom(fine)) = wheel.motion(delta, hires, 15, step) else { panic!() };
                assert_ne!(fine, 1.0);
                assert!((fine.powi(4) - normal).abs() < 1e-12);
            }
        }
        assert!(wheel.set_mode(true, false));
        assert_eq!(wheel.motion(1, false, 15, step), Some(WheelOutput::Scroll(30)));
    }

    #[test]
    fn fractional_precision_survives_reversals_and_unrelated_button_events() {
        let mut wheel = Wheel::default();
        let step = NonZeroU8::new(1);
        wheel.set_mode(true, false);
        assert_eq!(wheel.motion(3, true, 15, step), None);
        wheel.set_mode(true, false);
        assert_eq!(wheel.motion(-1, true, 15, step), None);
        assert_eq!(wheel.motion(2, true, 15, step), Some(WheelOutput::Scroll(1)));
        assert_eq!(wheel.motion(-4, true, 15, step), Some(WheelOutput::Scroll(-1)));
    }

    #[test]
    fn zoom_ends_once_and_restores_custom_distance() {
        let mut wheel = Wheel::default();
        let step = NonZeroU8::new(5);
        assert!(!wheel.needs_diversion(false, step));
        assert!(wheel.needs_diversion(true, step));
        wheel.set_mode(false, true);
        assert!(wheel.needs_diversion(false, None));
        assert_eq!(wheel.motion(15, true, 15, step), Some(WheelOutput::Zoom(1.1)));
        assert!(wheel.set_mode(false, false));
        assert_eq!(wheel.motion(1, true, 15, step), Some(WheelOutput::Scroll(5)));
        assert!(!wheel.set_mode(false, false));
        assert!(!wheel.needs_diversion(true, None));
    }
}
