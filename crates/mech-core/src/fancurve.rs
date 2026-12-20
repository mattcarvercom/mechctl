//! Fan profiles, curve interpolation and the control governor.
//!
//! Pure logic only (no hardware access) so it can be unit tested. The daemon
//! feeds temperatures in and writes the returned percentage to the EC.

use serde::{Deserialize, Serialize};

/// Fall this far below a curve point before the fan is allowed to slow down.
pub const HYSTERESIS_C: f32 = 3.0;
/// Minimum seconds between slow-downs.
pub const HOLD_SECS: u64 = 10;
/// At or above this the fans are forced to at least 80 %.
pub const WARN_C: f32 = 85.0;
/// At or above this the fans are forced to 100 %.
pub const CRIT_C: f32 = 92.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FanProfile {
    pub name: String,
    /// (temperature C, fan percent) points, ascending by temperature.
    /// `None` means the EC's own automatic control.
    pub points: Option<Vec<(f32, u8)>>,
}

impl FanProfile {
    pub fn is_auto(&self) -> bool {
        self.points.is_none()
    }

    /// Validate a user-supplied profile.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("profile name is empty".into());
        }
        let Some(p) = &self.points else { return Ok(()) };
        if p.is_empty() {
            return Err(format!("{}: no curve points", self.name));
        }
        for w in p.windows(2) {
            if w[1].0 <= w[0].0 {
                return Err(format!("{}: temperatures must strictly increase", self.name));
            }
        }
        if p.iter().any(|&(_, pct)| pct > 100) {
            return Err(format!("{}: percent above 100", self.name));
        }
        Ok(())
    }
}

/// Built-in profiles. "Auto" hands control back to the EC.
pub fn builtin_profiles() -> Vec<FanProfile> {
    let p = |name: &str, pts: &[(f32, u8)]| FanProfile { name: name.into(), points: Some(pts.to_vec()) };
    vec![
        FanProfile { name: "Auto".into(), points: None },
        p("Silent", &[(0.0, 0), (55.0, 0), (60.0, 25), (70.0, 35), (80.0, 60), (88.0, 85), (95.0, 100)]),
        p("Balanced", &[(0.0, 0), (45.0, 0), (50.0, 25), (60.0, 35), (70.0, 50), (80.0, 75), (90.0, 100)]),
        p("Performance", &[(0.0, 25), (40.0, 25), (55.0, 40), (65.0, 60), (75.0, 85), (85.0, 100)]),
        p("Max", &[(0.0, 100)]),
    ]
}

/// Linear interpolation, clamped to the first/last point.
pub fn interpolate(points: &[(f32, u8)], t: f32) -> u8 {
    let Some(first) = points.first() else { return 100 };
    if t <= first.0 {
        return first.1;
    }
    for w in points.windows(2) {
        let (t0, p0) = (w[0].0, w[0].1 as f32);
        let (t1, p1) = (w[1].0, w[1].1 as f32);
        if t <= t1 {
            let f = (t - t0) / (t1 - t0);
            return (p0 + f * (p1 - p0)).round().clamp(0.0, 100.0) as u8;
        }
    }
    points.last().map(|p| p.1).unwrap_or(100)
}

/// Floor imposed regardless of the profile.
pub fn safety_floor(temp: f32) -> u8 {
    if temp >= CRIT_C {
        100
    } else if temp >= WARN_C {
        80
    } else {
        0
    }
}

/// Turns temperature samples into a fan percentage with hysteresis:
/// speeds up immediately, slows down only after `HOLD_SECS` and only once the
/// temperature is `HYSTERESIS_C` below the point that would justify the speed.
#[derive(Debug, Default)]
pub struct Governor {
    current: u8,
    last_change_s: u64,
    started: bool,
}

impl Governor {
    pub fn reset(&mut self) {
        *self = Governor::default();
    }

    pub fn current(&self) -> u8 {
        self.current
    }

    pub fn step(&mut self, points: &[(f32, u8)], temp: f32, now_s: u64) -> u8 {
        let floor = safety_floor(temp);
        let want = interpolate(points, temp).max(floor);
        if !self.started {
            self.started = true;
            self.current = want;
            self.last_change_s = now_s;
            return self.current;
        }
        if want > self.current {
            self.current = want;
            self.last_change_s = now_s;
        } else if now_s.saturating_sub(self.last_change_s) >= HOLD_SECS {
            let down = interpolate(points, temp + HYSTERESIS_C).max(floor);
            if down < self.current {
                self.current = down;
                self.last_change_s = now_s;
            }
        }
        // The floor always wins, even inside the hold window.
        self.current = self.current.max(floor);
        self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &[(f32, u8)] = &[(40.0, 0), (60.0, 40), (80.0, 100)];

    #[test]
    fn interpolates_and_clamps() {
        assert_eq!(interpolate(P, 20.0), 0);
        assert_eq!(interpolate(P, 50.0), 20);
        assert_eq!(interpolate(P, 70.0), 70);
        assert_eq!(interpolate(P, 120.0), 100);
        assert_eq!(interpolate(&[], 50.0), 100, "an empty curve fails safe to full speed");
    }

    #[test]
    fn builtins_are_valid_and_end_safe() {
        for p in builtin_profiles() {
            p.validate().unwrap_or_else(|e| panic!("{e}"));
            if let Some(pts) = &p.points {
                assert_eq!(interpolate(pts, 100.0), 100, "{} must reach 100% by 100 C", p.name);
            }
        }
        assert!(builtin_profiles()[0].is_auto());
    }

    #[test]
    fn validation_rejects_bad_curves() {
        let bad = |pts: Vec<(f32, u8)>| FanProfile { name: "x".into(), points: Some(pts) }.validate().is_err();
        assert!(bad(vec![]));
        assert!(bad(vec![(50.0, 10), (50.0, 20)]));
        assert!(bad(vec![(60.0, 10), (50.0, 20)]));
        assert!(bad(vec![(50.0, 101)]));
    }

    #[test]
    fn speeds_up_immediately_slows_down_slowly() {
        let mut g = Governor::default();
        assert_eq!(g.step(P, 40.0, 0), 0);
        assert_eq!(g.step(P, 70.0, 1), 70, "ramp up at once");
        // cools right away, but the hold window keeps the speed
        assert_eq!(g.step(P, 40.0, 5), 70);
        // after the hold, it drops to what temp+hysteresis justifies
        assert_eq!(g.step(P, 40.0, 12), interpolate(P, 43.0));
    }

    #[test]
    fn hysteresis_prevents_hunting_at_a_boundary() {
        let mut g = Governor::default();
        g.step(P, 60.0, 0); // 40 %
        // wobbling 59..61 must not change the speed every second
        let mut changes = 0;
        let mut last = g.current();
        for (i, t) in [61.0, 59.0, 61.0, 59.0, 61.0, 59.0].iter().enumerate() {
            let v = g.step(P, *t, 1 + i as u64);
            if v != last {
                changes += 1;
                last = v;
            }
        }
        assert!(changes <= 1, "changed {changes} times");
    }

    #[test]
    fn safety_floor_beats_every_profile() {
        let quiet: &[(f32, u8)] = &[(0.0, 0)];
        let mut g = Governor::default();
        assert_eq!(g.step(quiet, 50.0, 0), 0);
        assert_eq!(g.step(quiet, 86.0, 1), 80);
        assert_eq!(g.step(quiet, 93.0, 2), 100);
        // cooling inside the hold window cannot undercut the floor
        assert_eq!(g.step(quiet, 86.0, 3), 100, "hold window keeps the higher speed");
        // and after the hold it may drop, but never below the 80% floor
        assert_eq!(g.step(quiet, 86.0, 20), 80);
    }
}
