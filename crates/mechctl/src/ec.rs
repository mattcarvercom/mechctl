//! EC access through the acpi_call module (`\_SB.INOU.ECRR` / `ECRW`).
//!
//! `/proc/acpi/call` is "write a call, then read its result", so two processes
//! would corrupt each other. Every access takes an exclusive flock on a lock file
//! shared with an earlier shell script. Measured cost: 0.1 ms and no EC interrupts
//! per access (unlike the tuxedo_io WMI path, ~40 interrupts per byte).

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::PathBuf;

pub const ACPI_CALL: &str = "/proc/acpi/call";
pub const LOCK_FILE: &str = "/run/acpi_call.lock";

pub trait Ec {
    fn read(&self, reg: u16) -> io::Result<u8>;
    fn write(&self, reg: u16, val: u8) -> io::Result<()>;
}

pub struct AcpiCall {
    call: PathBuf,
    lock: PathBuf,
}

impl Default for AcpiCall {
    fn default() -> Self {
        AcpiCall {
            call: ACPI_CALL.into(),
            lock: LOCK_FILE.into(),
        }
    }
}

/// Parse an `acpi_call` reply such as `0x25` (NULs and whitespace stripped).
pub fn parse_reply(raw: &str) -> io::Result<u8> {
    let s = raw.replace('\0', "");
    let s = s.trim();
    if s.starts_with("Error") || s.is_empty() {
        return Err(io::Error::other(format!(
            "acpi_call: {}",
            if s.is_empty() { "empty reply" } else { s }
        )));
    }
    u8::from_str_radix(s.trim_start_matches("0x"), 16).map_err(|_| io::Error::other(format!("acpi_call: unexpected reply '{s}'")))
}

impl AcpiCall {
    fn exec(&self, cmd: &str) -> io::Result<String> {
        let lock: File = OpenOptions::new().create(true).append(true).open(&self.lock)?;
        // SAFETY: valid fd; the lock is released when `lock` is dropped.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(io::Error::last_os_error());
        }
        OpenOptions::new().write(true).open(&self.call)?.write_all(cmd.as_bytes())?;
        let mut out = String::new();
        let mut f = File::open(&self.call)?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        out.push_str(&String::from_utf8_lossy(&buf));
        Ok(out)
    }
}

impl Ec for AcpiCall {
    fn read(&self, reg: u16) -> io::Result<u8> {
        parse_reply(&self.exec(&format!("\\_SB.INOU.ECRR {reg:#06x}"))?)
    }

    fn write(&self, reg: u16, val: u8) -> io::Result<()> {
        let r = self.exec(&format!("\\_SB.INOU.ECRW {reg:#06x} {val:#04x}"))?;
        if r.replace('\0', "").trim().starts_with("Error") {
            return Err(io::Error::other(format!("acpi_call: {}", r.trim())));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_replies() {
        assert_eq!(parse_reply("0x25\0\0").unwrap(), 0x25);
        assert_eq!(parse_reply("  0xff \n").unwrap(), 0xff);
        assert_eq!(parse_reply("0x0").unwrap(), 0);
        assert!(parse_reply("Error: AE_NOT_FOUND").is_err());
        assert!(parse_reply("").is_err());
        assert!(parse_reply("zz").is_err());
    }
}
