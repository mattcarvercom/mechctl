//! Fan access through the tuxedo_io kernel module (Uniwill interface).
//!
//! ioctl numbers were generated from the real tuxedo_io_ioctl.h with gcc
//! (see `tests::ioctl_numbers_match_the_driver_header`).

use crate::controller::FanHw;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;

pub const DEVICE: &str = "/dev/tuxedo_io";

const R_HWCHECK_UW: u64 = 0x8008ec06;
const R_UW_FANSPEED: u64 = 0x8008ef10;
const R_UW_FANSPEED2: u64 = 0x8008ef11;
const W_UW_FANSPEED: u64 = 0x4008f010;
const W_UW_FANSPEED2: u64 = 0x4008f011;
const W_UW_FANAUTO: u64 = 0x0000f014;

/// The Uniwill EC takes fan speed as 0..=0xc8.
const RAW_MAX: u32 = 200;

pub struct TuxedoIo {
    f: File,
}

impl TuxedoIo {
    /// Open the device and check that this is a Uniwill machine.
    pub fn open() -> io::Result<Self> {
        let f = OpenOptions::new().read(true).write(true).open(DEVICE)?;
        let io = TuxedoIo { f };
        match io.read(R_HWCHECK_UW)? {
            1 => Ok(io),
            v => Err(io::Error::other(format!("not a Uniwill machine (hwcheck returned {v})"))),
        }
    }

    fn read(&self, req: u64) -> io::Result<i32> {
        let mut v: i32 = 0;
        // SAFETY: valid fd and a pointer to a live i32; the driver copies 4 bytes out.
        let r = unsafe { libc::ioctl(self.f.as_raw_fd(), req as libc::c_ulong, &mut v as *mut i32) };
        if r < 0 { Err(io::Error::last_os_error()) } else { Ok(v) }
    }

    fn write(&self, req: u64, v: i32) -> io::Result<()> {
        let r = unsafe { libc::ioctl(self.f.as_raw_fd(), req as libc::c_ulong, &v as *const i32) };
        if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
}

pub fn pct_to_raw(pct: u8) -> i32 {
    ((pct.min(100) as u32 * RAW_MAX + 50) / 100) as i32
}

pub fn raw_to_pct(raw: i32) -> u8 {
    ((raw.clamp(0, RAW_MAX as i32) as u32 * 100 + RAW_MAX / 2) / RAW_MAX) as u8
}

impl FanHw for TuxedoIo {
    fn fan_percent(&self, i: usize) -> Option<u8> {
        let req = if i == 0 { R_UW_FANSPEED } else { R_UW_FANSPEED2 };
        self.read(req).ok().map(raw_to_pct)
    }

    fn set_percent(&self, pct: u8) -> io::Result<()> {
        let raw = pct_to_raw(pct);
        self.write(W_UW_FANSPEED, raw)?;
        self.write(W_UW_FANSPEED2, raw)
    }

    fn auto(&self) -> io::Result<()> {
        // _IO(): no argument
        let r = unsafe { libc::ioctl(self.f.as_raw_fd(), W_UW_FANAUTO as libc::c_ulong, 0) };
        if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_raw_round_trip() {
        assert_eq!(pct_to_raw(0), 0);
        assert_eq!(pct_to_raw(100), 200);
        assert_eq!(pct_to_raw(25), 50);
        assert_eq!(pct_to_raw(250), 200, "clamped");
        for p in 0..=100u8 {
            assert_eq!(raw_to_pct(pct_to_raw(p)), p);
        }
        assert_eq!(raw_to_pct(-5), 0);
        assert_eq!(raw_to_pct(999), 100);
    }

    #[test]
    fn ioctl_numbers_match_the_driver_header() {
        // Values printed by a C program including tuxedo_io_ioctl.h (x86_64).
        // _IOR = 2<<30, _IOW = 1<<30, size 8 (the header uses int32_t*), type 0xEF/0xF0.
        let ior = |ty: u64, nr: u64| (2u64 << 30) | (8 << 16) | (ty << 8) | nr;
        let iow = |ty: u64, nr: u64| (1u64 << 30) | (8 << 16) | (ty << 8) | nr;
        assert_eq!(R_UW_FANSPEED, ior(0xEF, 0x10));
        assert_eq!(R_UW_FANSPEED2, ior(0xEF, 0x11));
        assert_eq!(R_HWCHECK_UW, ior(0xEC, 0x06));
        assert_eq!(W_UW_FANSPEED, iow(0xF0, 0x10));
        assert_eq!(W_UW_FANSPEED2, iow(0xF0, 0x11));
        assert_eq!(W_UW_FANAUTO, (0xF0 << 8) | 0x14);
    }
}
