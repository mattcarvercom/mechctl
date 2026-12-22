//! Software battery charge limit, ported from an earlier shell script.
//!
//! On BIOS/EC N.1.10MRO18 the EC only runs its charge-limit logic while the EC
//! state byte `0x07c3` is `0x04`. While on AC and charged to within a couple of
//! percent of the limit, hold it at `0x04`; otherwise leave it at the normal
//! `0x07`. Analysis: bios/EC-charge-limit-analysis.md in the mechrevo-wujie-14xa repo.
//!
//! A laptop whose kernel driver already offers the standard battery attribute
//! `charge_control_end_threshold` (the mainline `uniwill-laptop` driver does where it binds) does not need any of
//! that: the limit is written there, the firmware enforces it, and no BIOS has to be validated. That path is
//! used whenever the attribute exists ([`find_threshold`], [`Guard::use_kernel_threshold`]).
//!
//! Safety rules carried over unchanged: only ever write `0x07c3` between `0x07`
//! and `0x04`; refuse any other starting value; never act on an unvalidated BIOS;
//! release on stop, suspend and error; give up after 5 consecutive errors.

use crate::ec::Ec;
use mech_core::ChargeStatus;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const REG_STATE: u16 = 0x07c3;
pub const REG_LIMIT: u16 = 0x07b9;
pub const NORMAL: u8 = 0x07;
pub const HOLD: u8 = 0x04;
/// The only BIOS whose EC semantics were validated.
pub const EXPECT_BIOS: &str = "N.1.10MRO18";
pub const MIN_LIMIT: u8 = 60;
const ENGAGE_MARGIN: i32 = 2;
const RELEASE_MARGIN: i32 = 5;
const MAX_ERRORS: u32 = 5;

/// Pure decision: the state byte we want.
pub fn decide(ac: bool, cap: i32, state: u8, limit: u8) -> u8 {
    let limit = limit as i32;
    if limit >= 100 || !ac {
        return NORMAL;
    }
    if state == HOLD {
        if cap < limit - RELEASE_MARGIN { NORMAL } else { HOLD }
    } else if cap >= limit - ENGAGE_MARGIN {
        HOLD
    } else {
        NORMAL
    }
}

/// What the user chose. Defaults to on at 80 %, which is what the old guard did.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Setting {
    pub enabled: bool,
    pub limit: u8,
}

impl Default for Setting {
    fn default() -> Self {
        Setting { enabled: true, limit: 80 }
    }
}

impl Setting {
    pub fn validate(&self) -> Result<(), String> {
        if (MIN_LIMIT..=100).contains(&self.limit) {
            Ok(())
        } else {
            Err(format!("charge limit must be {MIN_LIMIT}..100, got {}", self.limit))
        }
    }
}

/// The kernel's own charge limit attribute of the main battery, if its driver provides one.
pub fn find_threshold(sys: &Path) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(sys.join("class/power_supply"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    dirs.sort();
    dirs.into_iter()
        .find(|d| {
            std::fs::read_to_string(d.join("type")).is_ok_and(|t| t.trim() == "Battery") && d.join("charge_control_end_threshold").exists()
        })
        .map(|d| d.join("charge_control_end_threshold"))
}

pub struct Guard {
    /// Set when the kernel enforces the limit itself (see [`find_threshold`]).
    kernel: Option<PathBuf>,
    setting: Setting,
    unsupported: Option<String>,
    errors: u32,
    /// Set after too many errors; cleared when the user changes the setting.
    fault: Option<String>,
    /// State we just wrote and expect to read back on the next poll.
    expect: Option<u8>,
    note: Option<String>,
    holding: bool,
}

impl Guard {
    pub fn new(bios: Option<&str>, setting: Setting) -> Self {
        let unsupported = match bios {
            Some(EXPECT_BIOS) => None,
            Some(other) => Some(format!(
                "BIOS {other} is not the validated {EXPECT_BIOS}; EC behaviour is unverified, so the charge limit is off"
            )),
            None => Some("BIOS version unreadable; the charge limit is off".to_string()),
        };
        Guard {
            kernel: None,
            setting,
            unsupported,
            errors: 0,
            fault: None,
            expect: None,
            note: None,
            holding: false,
        }
    }

    /// Let the kernel driver enforce the limit through `path` (its `charge_control_end_threshold`).
    /// The BIOS check does not apply: nothing here touches the EC.
    pub fn use_kernel_threshold(&mut self, path: PathBuf) {
        self.kernel = Some(path);
        self.unsupported = None;
    }

    /// The threshold the kernel should hold for the current setting (100 = no limit).
    fn kernel_wanted(&self) -> u8 {
        if self.setting.enabled && self.setting.limit < 100 {
            self.setting.limit
        } else {
            100
        }
    }

    fn write_kernel(&self, path: &Path) -> Result<(), String> {
        let want = self.kernel_wanted();
        let cur = std::fs::read_to_string(path).ok().and_then(|t| t.trim().parse::<u8>().ok());
        if cur != Some(want) {
            std::fs::write(path, format!("{want}\n")).map_err(|e| format!("could not set the charge limit: {e}"))?;
        }
        Ok(())
    }

    pub fn setting(&self) -> Setting {
        self.setting
    }

    pub fn status(&self) -> ChargeStatus {
        ChargeStatus {
            enabled: self.setting.enabled,
            limit: self.setting.limit,
            supported: self.unsupported.is_none(),
            holding: self.holding,
            note: self
                .unsupported
                .clone()
                .or_else(|| self.fault.clone())
                .or_else(|| self.note.clone()),
        }
    }

    /// Put `0x07c3` back to normal, but only if it is currently HOLD (never touch an unknown value).
    pub fn release(&mut self, ec: &impl Ec) -> Result<(), String> {
        self.holding = false;
        if self.kernel.is_some() {
            return Ok(()); // the limit is the firmware's own; it stays across a stop of this program
        }
        self.expect = None;
        let st = ec.read(REG_STATE).map_err(|e| e.to_string())?;
        if st == HOLD {
            ec.write(REG_STATE, NORMAL).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// The machine just woke from suspend (the pre-suspend hook released the gate):
    /// forget anything we were waiting to verify so the next tick re-engages cleanly.
    pub fn resumed(&mut self) {
        self.expect = None;
        self.errors = 0;
        self.note = None;
        self.holding = false;
    }

    /// Apply a new setting from the user.
    pub fn set(&mut self, ec: &impl Ec, s: Setting) -> Result<(), String> {
        s.validate()?;
        if let Some(why) = &self.unsupported {
            return Err(why.clone());
        }
        self.setting = s;
        self.errors = 0;
        self.fault = None;
        self.note = None;
        if let Some(path) = self.kernel.clone() {
            return self.write_kernel(&path);
        }
        if !s.enabled || s.limit >= 100 {
            self.release(ec)?;
        }
        Ok(())
    }

    /// Run every few seconds with the current AC state and charge (`cap` < 0 = unreadable).
    pub fn tick(&mut self, ec: &impl Ec, ac: bool, cap: i32) {
        if let Some(path) = self.kernel.clone() {
            if self.fault.is_none() {
                match self.write_kernel(&path) {
                    Ok(()) => self.errors = 0,
                    Err(e) => self.fail(ec, e),
                }
            }
            // reported, not decided here: the firmware holds the battery at the threshold
            self.holding = self.setting.enabled && self.setting.limit < 100 && ac && cap >= self.setting.limit as i32;
            return;
        }
        if self.unsupported.is_some() {
            return;
        }
        if !self.setting.enabled || self.setting.limit >= 100 {
            if let Err(e) = self.release(ec) {
                self.fail(ec, e);
            }
            return;
        }
        if self.fault.is_some() {
            return;
        }
        match self.step(ec, ac, cap) {
            Ok(()) => self.errors = 0,
            Err(e) => self.fail(ec, e),
        }
    }

    fn step(&mut self, ec: &impl Ec, ac: bool, cap: i32) -> Result<(), String> {
        let io = |e: std::io::Error| e.to_string();
        let st = ec.read(REG_STATE).map_err(io)?;
        if st != NORMAL && st != HOLD {
            // Not ours to change. Not an error: report and wait.
            self.note = Some(format!("EC state {st:#04x} is unexpected; leaving it alone"));
            self.holding = false;
            return Ok(());
        }
        self.note = None;
        if let Some(exp) = self.expect.take()
            && st != exp
        {
            return Err(format!("EC state write did not take effect (wanted {exp:#04x}, reads {st:#04x})"));
        }
        if cap < 0 {
            return Err("battery capacity unreadable".into());
        }
        if ec.read(REG_LIMIT).map_err(io)? & 0x7f != self.setting.limit {
            ec.write(REG_LIMIT, self.setting.limit).map_err(io)?;
        }
        let want = decide(ac, cap, st, self.setting.limit);
        if want != st {
            ec.write(REG_STATE, want).map_err(io)?;
            self.expect = Some(want);
            eprintln!(
                "mechctl: charge limit: ac={} charge={cap}% state {st:#04x} -> {want:#04x}",
                ac as u8
            );
        }
        self.holding = want == HOLD;
        Ok(())
    }

    fn fail(&mut self, ec: &impl Ec, e: String) {
        self.errors += 1;
        eprintln!("mechctl: charge limit error {}/{MAX_ERRORS}: {e}", self.errors);
        let _ = self.release(ec);
        self.note = Some(e.clone());
        if self.errors >= MAX_ERRORS {
            self.fault = Some(format!("stopped after {MAX_ERRORS} errors (last: {e}); toggle it to retry"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fan::tests::MockEc;

    fn fake_sys(tag: &str, with_threshold: bool) -> PathBuf {
        let sys = std::env::temp_dir().join(format!("mechctl-charge-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sys);
        let bat = sys.join("class/power_supply/BAT0");
        std::fs::create_dir_all(&bat).unwrap();
        std::fs::write(bat.join("type"), "Battery\n").unwrap();
        // an AC adapter next to it must never be picked
        let ac = sys.join("class/power_supply/AC0");
        std::fs::create_dir_all(&ac).unwrap();
        std::fs::write(ac.join("type"), "Mains\n").unwrap();
        if with_threshold {
            std::fs::write(bat.join("charge_control_end_threshold"), "100\n").unwrap();
        }
        sys
    }

    #[test]
    fn finds_the_kernel_threshold_only_on_a_battery_that_has_one() {
        let sys = fake_sys("find", true);
        let p = find_threshold(&sys).unwrap();
        assert!(p.ends_with("BAT0/charge_control_end_threshold"));
        let none = fake_sys("none", false);
        assert!(find_threshold(&none).is_none());
        let _ = std::fs::remove_dir_all(sys);
        let _ = std::fs::remove_dir_all(none);
    }

    #[test]
    fn the_kernel_threshold_is_written_without_touching_the_ec() {
        let sys = fake_sys("write", true);
        let path = find_threshold(&sys).unwrap();
        let ec = MockEc::with(&[]); // any EC access would fail: no registers exist
        // an unvalidated BIOS does not matter on this path
        let mut g = Guard::new(Some("something else"), Setting { enabled: true, limit: 80 });
        g.use_kernel_threshold(path.clone());
        assert!(g.status().supported);
        g.tick(&ec, true, 50);
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), "80");
        assert!(!g.status().holding, "below the limit");
        g.tick(&ec, true, 81);
        assert!(g.status().holding, "on AC at the limit the firmware is holding");
        g.set(&ec, Setting { enabled: true, limit: 70 }).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), "70");
        g.set(&ec, Setting { enabled: false, limit: 70 }).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), "100");
        assert!(
            g.set(&ec, Setting { enabled: true, limit: 30 }).is_err(),
            "out of range still refused"
        );
        // the firmware's own limit stays when the program stops
        g.set(&ec, Setting { enabled: true, limit: 80 }).unwrap();
        g.release(&ec).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), "80");
        let _ = std::fs::remove_dir_all(sys);
    }

    #[test]
    fn a_threshold_the_kernel_refuses_is_an_error_not_a_crash() {
        let sys = fake_sys("refuse", true);
        let path = find_threshold(&sys).unwrap();
        let mut g = Guard::new(None, Setting::default());
        g.use_kernel_threshold(path.clone());
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap(); // writing to a directory fails
        let ec = MockEc::with(&[]);
        g.tick(&ec, true, 90);
        assert!(g.status().note.is_some());
        let _ = std::fs::remove_dir_all(sys);
    }

    // The 12 cases of the old guard's test_decide.py.
    #[test]
    fn decide_matches_the_old_guard() {
        let cases: &[(bool, i32, u8, u8, u8, &str)] = &[
            (true, 93, NORMAL, 80, HOLD, "above limit on AC, normal -> engage"),
            (true, 78, NORMAL, 80, HOLD, "exactly limit-2 -> engage"),
            (true, 77, NORMAL, 80, NORMAL, "below limit-2 -> stay normal"),
            (true, 80, HOLD, 80, HOLD, "holding at limit"),
            (true, 75, HOLD, 80, HOLD, "limit-5 exactly -> keep holding"),
            (true, 74, HOLD, 80, NORMAL, "below limit-5 -> release"),
            (false, 93, HOLD, 80, NORMAL, "AC gone -> release immediately"),
            (false, 50, NORMAL, 80, NORMAL, "on battery -> normal"),
            (true, 100, NORMAL, 100, NORMAL, "limit 100 disables"),
            (true, 100, HOLD, 100, NORMAL, "limit 100 releases a held state"),
            (true, 69, NORMAL, 70, HOLD, "limit 70: engage at 68+"),
            (true, 65, NORMAL, 70, NORMAL, "limit 70: 65 is below the engage point"),
        ];
        for (ac, cap, st, lim, want, name) in cases {
            assert_eq!(decide(*ac, *cap, *st, *lim), *want, "{name}");
        }
    }

    fn on() -> Setting {
        Setting { enabled: true, limit: 80 }
    }

    fn guard() -> Guard {
        Guard::new(Some(EXPECT_BIOS), on())
    }

    fn state(ec: &MockEc) -> u8 {
        ec.read(REG_STATE).unwrap()
    }

    #[test]
    fn engages_on_ac_above_limit_and_syncs_the_limit_register() {
        let ec = MockEc::with(&[(REG_STATE, NORMAL), (REG_LIMIT, 0xd0)]);
        let mut g = guard();
        g.tick(&ec, true, 93);
        assert_eq!(state(&ec), HOLD);
        assert_eq!(ec.read(REG_LIMIT).unwrap() & 0x7f, 80);
        assert!(g.status().holding);
        g.tick(&ec, true, 93); // verifies the write on the next poll
        assert!(g.status().note.is_none());
    }

    #[test]
    fn off_battery_releases() {
        let ec = MockEc::with(&[(REG_STATE, HOLD), (REG_LIMIT, 80)]);
        let mut g = guard();
        g.tick(&ec, false, 93);
        assert_eq!(state(&ec), NORMAL);
        assert!(!g.status().holding);
    }

    #[test]
    fn never_acts_on_an_unvalidated_bios() {
        let ec = MockEc::with(&[(REG_STATE, NORMAL)]);
        let mut g = Guard::new(Some("N.1.10MRO19"), on());
        g.tick(&ec, true, 99);
        assert!(ec.writes.borrow().is_empty());
        let s = g.status();
        assert!(!s.supported && s.note.unwrap().contains("not the validated"));
        assert!(g.set(&ec, Setting { enabled: true, limit: 70 }).is_err());
        assert!(ec.writes.borrow().is_empty());
        assert!(!Guard::new(None, on()).status().supported);
    }

    #[test]
    fn an_unknown_state_byte_is_left_alone() {
        let ec = MockEc::with(&[(REG_STATE, 0x26)]);
        let mut g = guard();
        g.tick(&ec, true, 99);
        assert!(ec.writes.borrow().is_empty(), "nothing written: {:?}", ec.writes.borrow());
        assert!(g.status().note.unwrap().contains("unexpected"));
        // and it never counts that as an error
        for _ in 0..10 {
            g.tick(&ec, true, 99);
        }
        assert!(g.status().note.unwrap().contains("unexpected"));
        assert!(g.fault.is_none());
    }

    #[test]
    fn turning_it_off_releases_a_held_state_and_stays_off() {
        let ec = MockEc::with(&[(REG_STATE, HOLD), (REG_LIMIT, 80)]);
        let mut g = guard();
        g.set(&ec, Setting { enabled: false, limit: 80 }).unwrap();
        assert_eq!(state(&ec), NORMAL);
        g.tick(&ec, true, 99);
        assert_eq!(state(&ec), NORMAL, "disabled: never re-engages");
        // limit 100 means off too
        g.set(&ec, Setting { enabled: true, limit: 100 }).unwrap();
        g.tick(&ec, true, 99);
        assert_eq!(state(&ec), NORMAL);
    }

    #[test]
    fn after_resume_it_reengages_without_a_false_error() {
        let ec = MockEc::with(&[(REG_STATE, NORMAL), (REG_LIMIT, 80)]);
        let mut g = guard();
        g.tick(&ec, true, 93); // engages, now waiting to verify HOLD
        ec.regs.borrow_mut().insert(REG_STATE, NORMAL); // the suspend hook released it
        g.resumed();
        g.tick(&ec, true, 93);
        assert_eq!(state(&ec), HOLD);
        assert!(g.status().note.is_none(), "no error was recorded: {:?}", g.status().note);
        assert_eq!(g.errors, 0);
    }

    #[test]
    fn release_only_touches_a_hold() {
        let ec = MockEc::with(&[(REG_STATE, 0x26)]);
        let mut g = guard();
        g.release(&ec).unwrap();
        assert!(ec.writes.borrow().is_empty());
    }

    #[test]
    fn rejects_out_of_range_limits() {
        let ec = MockEc::default();
        let mut g = guard();
        assert!(g.set(&ec, Setting { enabled: true, limit: 59 }).is_err());
        assert!(g.set(&ec, Setting { enabled: true, limit: 101 }).is_err());
        assert_eq!(g.setting(), on(), "a rejected request changes nothing");
    }

    #[test]
    fn a_write_the_ec_ignores_is_an_error_and_releases() {
        let mut ec = MockEc::with(&[(REG_STATE, NORMAL), (REG_LIMIT, 80)]);
        ec.ignore_writes = true;
        let mut g = guard();
        g.tick(&ec, true, 93); // wants HOLD, write ignored
        g.tick(&ec, true, 93); // reads NORMAL, expected HOLD -> error
        assert!(g.status().note.unwrap().contains("did not take effect"));
    }

    #[test]
    fn five_errors_in_a_row_stop_it_until_the_user_retries() {
        let ec = MockEc::with(&[(REG_STATE, NORMAL), (REG_LIMIT, 80)]);
        let mut g = guard();
        for _ in 0..5 {
            g.tick(&ec, true, -1); // capacity unreadable
        }
        let s = g.status();
        assert!(s.note.unwrap().contains("stopped after 5 errors"));
        let n = ec.writes.borrow().len();
        g.tick(&ec, true, 93);
        assert_eq!(ec.writes.borrow().len(), n, "faulted: no more writes");
        g.set(&ec, on()).unwrap(); // toggling clears the fault
        g.tick(&ec, true, 93);
        assert_eq!(state(&ec), HOLD);
    }

    #[test]
    fn tracks_the_hysteresis_over_a_charge_cycle() {
        let ec = MockEc::with(&[(REG_STATE, NORMAL), (REG_LIMIT, 80)]);
        let mut g = guard();
        let mut seen = vec![];
        for cap in [70, 76, 78, 79, 80, 78, 76, 75, 74, 73] {
            g.tick(&ec, true, cap);
            seen.push(state(&ec));
        }
        assert_eq!(seen, vec![NORMAL, NORMAL, HOLD, HOLD, HOLD, HOLD, HOLD, HOLD, NORMAL, NORMAL]);
    }
}
