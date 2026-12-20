//! Fan state, read and set through the EC.
//!
//! What this EC (BIOS N.1.10MRO18) will hold without the host polling it is
//! only its own automatic control ("Auto") and full speed ("Max", `0x0751`
//! bit 6, "full fan mode", both fans at 100 %). See docs/ec-notes.md.

use crate::ec::Ec;
use std::io;

/// Fan mode byte; bit 6 is full fan mode.
pub const REG_MODE: u16 = 0x0751;
pub const FULL_FAN: u8 = 0x40;
/// Big-endian 16-bit tachometer, fan 1 and fan 2.
const RPM_REGS: [u16; 2] = [0x0464, 0x046C];
/// Current duty, 0..=200.
const DUTY_REGS: [u16; 2] = [0x075B, 0x075C];
const DUTY_MAX: u32 = 200;

pub const PROFILES: [&str; 2] = ["Auto", "Max"];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub rpm: u32,
    pub percent: u8,
}

pub fn read_fans(e: &impl Ec) -> io::Result<Vec<Reading>> {
    let mut v = Vec::new();
    for (rpm, duty) in RPM_REGS.iter().zip(DUTY_REGS) {
        let r = ((e.read(*rpm)? as u32) << 8) | e.read(*rpm + 1)? as u32;
        let d = e.read(duty)? as u32;
        v.push(Reading {
            rpm: r,
            percent: (d * 100 / DUTY_MAX).min(100) as u8,
        });
    }
    Ok(v)
}

pub fn is_full(e: &impl Ec) -> io::Result<bool> {
    Ok(e.read(REG_MODE)? & FULL_FAN != 0)
}

pub fn current_profile(e: &impl Ec) -> io::Result<&'static str> {
    Ok(if is_full(e)? { "Max" } else { "Auto" })
}

/// Set or clear full fan mode, touching only that bit, and check it stuck.
pub fn set_full(e: &impl Ec, on: bool) -> io::Result<()> {
    let m = e.read(REG_MODE)?;
    let n = if on { m | FULL_FAN } else { m & !FULL_FAN };
    if n != m {
        e.write(REG_MODE, n)?;
    }
    let after = e.read(REG_MODE)?;
    if after != n {
        return Err(io::Error::other(format!(
            "EC did not accept fan mode {n:#04x} (reads {after:#04x})"
        )));
    }
    Ok(())
}

pub fn apply_profile(e: &impl Ec, name: &str) -> Result<(), String> {
    match name {
        "Auto" => set_full(e, false),
        "Max" => set_full(e, true),
        other => return Err(format!("unknown fan profile '{other}' (available: Auto, Max)")),
    }
    .map_err(|e| e.to_string())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    #[derive(Default)]
    pub struct MockEc {
        pub regs: RefCell<HashMap<u16, u8>>,
        pub writes: RefCell<Vec<(u16, u8)>>,
        pub ignore_writes: bool,
    }

    impl MockEc {
        pub fn with(pairs: &[(u16, u8)]) -> Self {
            let m = MockEc::default();
            m.regs.borrow_mut().extend(pairs.iter().copied());
            m
        }
    }

    impl Ec for MockEc {
        fn read(&self, reg: u16) -> io::Result<u8> {
            Ok(*self.regs.borrow().get(&reg).unwrap_or(&0))
        }
        fn write(&self, reg: u16, val: u8) -> io::Result<()> {
            self.writes.borrow_mut().push((reg, val));
            if !self.ignore_writes {
                self.regs.borrow_mut().insert(reg, val);
            }
            Ok(())
        }
    }

    #[test]
    fn reads_both_fans_big_endian() {
        // fan 1: 0x0D 0x20 = 3360 rpm, duty 100 (50 %); fan 2: 0x0C 0x00 = 3072, duty 200
        let e = MockEc::with(&[
            (0x464, 0x0D),
            (0x465, 0x20),
            (0x75B, 100),
            (0x46C, 0x0C),
            (0x46D, 0x00),
            (0x75C, 200),
        ]);
        let f = read_fans(&e).unwrap();
        assert_eq!(f, vec![Reading { rpm: 3360, percent: 50 }, Reading { rpm: 3072, percent: 100 }]);
    }

    #[test]
    fn stopped_fans_read_zero() {
        let f = read_fans(&MockEc::default()).unwrap();
        assert!(f.iter().all(|r| r.rpm == 0 && r.percent == 0));
    }

    #[test]
    fn max_sets_only_bit_6_and_auto_clears_only_it() {
        let e = MockEc::with(&[(REG_MODE, 0x81)]);
        apply_profile(&e, "Max").unwrap();
        assert_eq!(e.read(REG_MODE).unwrap(), 0xC1, "other bits are preserved");
        assert_eq!(current_profile(&e).unwrap(), "Max");
        apply_profile(&e, "Auto").unwrap();
        assert_eq!(e.read(REG_MODE).unwrap(), 0x81);
        assert_eq!(current_profile(&e).unwrap(), "Auto");
    }

    #[test]
    fn no_write_when_already_in_state() {
        let e = MockEc::with(&[(REG_MODE, 0x40)]);
        apply_profile(&e, "Max").unwrap();
        assert!(e.writes.borrow().is_empty());
    }

    #[test]
    fn a_write_the_ec_ignores_is_an_error() {
        let mut e = MockEc::with(&[(REG_MODE, 0x00)]);
        e.ignore_writes = true;
        let err = apply_profile(&e, "Max").unwrap_err();
        assert!(err.contains("did not accept"), "{err}");
    }

    #[test]
    fn unknown_profile_touches_nothing() {
        let e = MockEc::default();
        assert!(apply_profile(&e, "Silent").unwrap_err().contains("unknown"));
        assert!(e.writes.borrow().is_empty());
    }
}
