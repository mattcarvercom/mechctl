//! Applies a fan profile to the hardware. Generic over `FanHw` so the safety
//! behaviour can be tested with a mock.

use mech_core::fancurve::Governor;
use mech_core::FanProfile;
use std::io;

pub trait FanHw {
    fn fan_percent(&self, i: usize) -> Option<u8>;
    fn set_percent(&self, pct: u8) -> io::Result<()>;
    /// Give control back to the EC.
    fn auto(&self) -> io::Result<()>;
}

/// Re-send the speed this often, in case the EC reverts it.
const REASSERT_SECS: u64 = 60;

/// What clients are told about fan control, copied out so that reading it never
/// has to wait for the (slow) hardware lock.
#[derive(Debug, Clone, Default)]
pub struct FanInfo {
    pub names: Vec<String>,
    pub active: String,
    pub warnings: Vec<String>,
    pub commanded: Option<u8>,
}

pub struct Controller<H: FanHw> {
    pub hw: H,
    profiles: Vec<FanProfile>,
    active: usize,
    gov: Governor,
    last_sent: Option<u8>,
    last_write_s: u64,
    pub warnings: Vec<String>,
    pub control_temp: Option<f32>,
}

impl<H: FanHw> Controller<H> {
    pub fn new(hw: H, profiles: Vec<FanProfile>, warnings: Vec<String>) -> Self {
        assert!(profiles.first().is_some_and(|p| p.is_auto()), "profile 0 must be Auto");
        Controller { hw, profiles, active: 0, gov: Governor::default(), last_sent: None, last_write_s: 0, warnings, control_temp: None }
    }

    pub fn snapshot(&self) -> FanInfo {
        FanInfo { names: self.names(), active: self.active_name().to_string(), warnings: self.warnings.clone(), commanded: self.commanded() }
    }

    pub fn names(&self) -> Vec<String> {
        self.profiles.iter().map(|p| p.name.clone()).collect()
    }

    /// Speed we last commanded, when under manual control.
    pub fn commanded(&self) -> Option<u8> {
        if self.profiles[self.active].is_auto() { None } else { self.last_sent }
    }

    pub fn active_name(&self) -> &str {
        &self.profiles[self.active].name
    }

    fn fall_back(&mut self, why: String) {
        self.active = 0;
        self.last_sent = None;
        self.gov.reset();
        if let Err(e) = self.hw.auto() {
            self.warnings.push(format!("could not restore EC fan control: {e}"));
        }
        self.warnings.push(format!("{why}; using EC automatic control"));
    }

    pub fn set_profile(&mut self, name: &str, temp: Option<f32>, now_s: u64) -> Result<(), String> {
        let idx = self.profiles.iter().position(|p| p.name == name).ok_or_else(|| format!("unknown fan profile '{name}'"))?;
        if self.profiles[idx].is_auto() {
            self.hw.auto().map_err(|e| format!("could not restore EC fan control: {e}"))?;
            self.active = idx;
            self.last_sent = None;
            self.gov.reset();
            self.warnings.clear();
            return Ok(());
        }
        // Never start manual control blind.
        if temp.is_none() {
            return Err("no temperature reading; refusing to take manual fan control".into());
        }
        self.active = idx;
        self.last_sent = None;
        self.gov.reset();
        self.warnings.clear();
        self.tick(temp, now_s);
        if self.active != idx {
            return Err(self.warnings.last().cloned().unwrap_or_else(|| "fan control failed".into()));
        }
        Ok(())
    }

    /// Run once a second.
    pub fn tick(&mut self, temp: Option<f32>, now_s: u64) {
        self.control_temp = temp;
        let Some(points) = self.profiles[self.active].points.clone() else { return };
        let Some(t) = temp else {
            self.fall_back("temperature unavailable".into());
            return;
        };
        let pct = self.gov.step(&points, t, now_s);
        if self.last_sent != Some(pct) || now_s.saturating_sub(self.last_write_s) >= REASSERT_SECS {
            match self.hw.set_percent(pct) {
                Ok(()) => {
                    self.last_sent = Some(pct);
                    self.last_write_s = now_s;
                }
                Err(e) => self.fall_back(format!("fan write failed: {e}")),
            }
        }
    }

    /// The machine just woke from suspend. The EC may have dropped its custom fan
    /// table, and the driver would not re-create it on its own, so release the
    /// fans and let the next tick set them up again from scratch.
    pub fn resumed(&mut self) {
        if self.profiles[self.active].is_auto() {
            return;
        }
        match self.hw.auto() {
            Ok(()) => {
                self.last_sent = None;
                self.gov.reset();
            }
            Err(e) => self.fall_back(format!("could not re-arm fan control after resume: {e}")),
        }
    }

    /// Hand the fans back to the EC (call on exit).
    pub fn shutdown(&mut self) {
        let _ = self.hw.auto();
        self.active = 0;
        self.last_sent = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mech_core::fancurve::builtin_profiles;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Clone, Default)]
    struct Mock {
        log: Rc<RefCell<Vec<String>>>,
        fail_writes: Rc<RefCell<bool>>,
        fail_auto: Rc<RefCell<bool>>,
    }

    impl FanHw for Mock {
        fn fan_percent(&self, _: usize) -> Option<u8> {
            None
        }
        fn set_percent(&self, pct: u8) -> io::Result<()> {
            if *self.fail_writes.borrow() {
                return Err(io::Error::other("boom"));
            }
            self.log.borrow_mut().push(format!("set {pct}"));
            Ok(())
        }
        fn auto(&self) -> io::Result<()> {
            if *self.fail_auto.borrow() {
                return Err(io::Error::other("auto boom"));
            }
            self.log.borrow_mut().push("auto".into());
            Ok(())
        }
    }

    fn ctl() -> (Controller<Mock>, Mock) {
        let m = Mock::default();
        (Controller::new(m.clone(), builtin_profiles(), vec![]), m)
    }

    #[test]
    fn starts_on_auto_and_never_writes_a_speed() {
        let (mut c, m) = ctl();
        for s in 0..5 {
            c.tick(Some(90.0), s);
        }
        assert_eq!(c.active_name(), "Auto");
        assert!(m.log.borrow().is_empty());
    }

    #[test]
    fn manual_profile_writes_only_on_change_and_reasserts() {
        let (mut c, m) = ctl();
        c.set_profile("Balanced", Some(40.0), 0).unwrap();
        assert_eq!(*m.log.borrow(), vec!["set 0"]);
        for s in 1..10 {
            c.tick(Some(40.0), s);
        }
        assert_eq!(m.log.borrow().len(), 1, "no rewrites while unchanged");
        c.tick(Some(40.0), 61);
        assert_eq!(m.log.borrow().len(), 2, "re-asserted after 60 s");
    }

    #[test]
    fn refuses_manual_control_without_a_temperature() {
        let (mut c, m) = ctl();
        assert!(c.set_profile("Balanced", None, 0).is_err());
        assert_eq!(c.active_name(), "Auto");
        assert!(m.log.borrow().is_empty());
    }

    #[test]
    fn losing_the_temperature_falls_back_to_ec() {
        let (mut c, m) = ctl();
        c.set_profile("Silent", Some(50.0), 0).unwrap();
        c.tick(None, 1);
        assert_eq!(c.active_name(), "Auto");
        assert_eq!(m.log.borrow().last().unwrap(), "auto");
        assert!(c.warnings.iter().any(|w| w.contains("temperature unavailable")));
    }

    #[test]
    fn write_failure_falls_back_to_ec_and_reports() {
        let (mut c, m) = ctl();
        c.set_profile("Silent", Some(50.0), 0).unwrap();
        *m.fail_writes.borrow_mut() = true;
        c.tick(Some(80.0), 1);
        assert_eq!(c.active_name(), "Auto");
        assert!(c.warnings.iter().any(|w| w.contains("fan write failed")));
        assert_eq!(m.log.borrow().last().unwrap(), "auto");
    }

    #[test]
    fn failed_switch_reports_an_error_and_stays_on_auto() {
        let (mut c, m) = ctl();
        *m.fail_writes.borrow_mut() = true;
        let e = c.set_profile("Balanced", Some(50.0), 0).unwrap_err();
        assert!(e.contains("fan write failed"), "{e}");
        assert_eq!(c.active_name(), "Auto");
    }

    #[test]
    fn hot_machine_gets_full_speed_whatever_the_profile() {
        let (mut c, m) = ctl();
        c.set_profile("Silent", Some(50.0), 0).unwrap();
        c.tick(Some(93.0), 1);
        assert_eq!(m.log.borrow().last().unwrap(), "set 100");
    }

    #[test]
    fn unknown_profile_is_an_error_and_changes_nothing() {
        let (mut c, m) = ctl();
        assert!(c.set_profile("Nope", Some(40.0), 0).unwrap_err().contains("unknown"));
        assert!(m.log.borrow().is_empty());
    }

    #[test]
    fn resume_rearms_manual_control_but_leaves_auto_alone() {
        let (mut c, m) = ctl();
        c.resumed();
        assert!(m.log.borrow().is_empty(), "nothing to do on Auto");
        c.set_profile("Balanced", Some(55.0), 0).unwrap();
        m.log.borrow_mut().clear();
        c.resumed();
        assert_eq!(*m.log.borrow(), vec!["auto"]);
        c.tick(Some(55.0), 1);
        assert_eq!(m.log.borrow().len(), 2, "speed written again on the next tick");
        assert_eq!(c.active_name(), "Balanced");
    }

    #[test]
    fn shutdown_hands_back_to_the_ec() {
        let (mut c, m) = ctl();
        c.set_profile("Max", Some(40.0), 0).unwrap();
        c.shutdown();
        assert_eq!(m.log.borrow().last().unwrap(), "auto");
        assert_eq!(c.active_name(), "Auto");
    }

    #[test]
    fn switching_back_to_auto_reports_hardware_failure() {
        let (mut c, m) = ctl();
        c.set_profile("Max", Some(40.0), 0).unwrap();
        *m.fail_auto.borrow_mut() = true;
        assert!(c.set_profile("Auto", Some(40.0), 1).is_err());
        assert_eq!(c.active_name(), "Max", "still manual, because the EC did not take control back");
    }
}
