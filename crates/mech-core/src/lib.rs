//! Shared types and sysfs readers for mechctl (daemon/CLI) and mechgui.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

/// Default daemon socket.
pub const SOCKET_PATH: &str = "/run/mechctl.sock";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub fans: Vec<Fan>,
    pub temps: Vec<Temp>,
    pub battery: Option<Battery>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fan {
    pub label: String,
    pub rpm: u32,
    /// Duty 0-255 where the driver exposes it.
    pub pwm: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Temp {
    /// hwmon device name, e.g. "k10temp".
    pub source: String,
    pub label: String,
    pub celsius: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Battery {
    pub percent: u8,
    pub status: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
}

fn read_trim(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

/// Read fans, temperatures and battery from a sysfs root (`/sys` normally).
pub fn read_status(sys: &Path) -> Status {
    let mut st = Status::default();
    let mut dirs: Vec<PathBuf> = fs::read_dir(sys.join("class/hwmon"))
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    dirs.sort();
    for dir in dirs {
        let Some(name) = read_trim(&dir.join("name")) else { continue };
        for i in 1..=8 {
            if let Some(rpm) = read_trim(&dir.join(format!("fan{i}_input"))).and_then(|v| v.parse().ok()) {
                let label = read_trim(&dir.join(format!("fan{i}_label"))).unwrap_or(format!("fan{i}"));
                let pwm = read_trim(&dir.join(format!("pwm{i}"))).and_then(|v| v.parse().ok());
                st.fans.push(Fan { label, rpm, pwm });
            }
        }
        for i in 1..=8 {
            if let Some(m) = read_trim(&dir.join(format!("temp{i}_input"))).and_then(|v| v.parse::<i64>().ok()) {
                let label = read_trim(&dir.join(format!("temp{i}_label"))).unwrap_or(format!("temp{i}"));
                st.temps.push(Temp { source: name.clone(), label, celsius: m as f32 / 1000.0 });
            }
        }
    }
    let bat = sys.join("class/power_supply/BAT0");
    if let (Some(c), Some(s)) = (read_trim(&bat.join("capacity")), read_trim(&bat.join("status"))) {
        if let Ok(percent) = c.parse() {
            st.battery = Some(Battery { percent, status: s });
        }
    }
    st
}

/// Ask the daemon for status over its socket.
pub fn query_daemon(socket: &Path) -> std::io::Result<Status> {
    let mut s = UnixStream::connect(socket)?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
    writeln!(s, "{}", serde_json::to_string(&Request::Status).unwrap())?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line)?;
    serde_json::from_str(&line).map_err(std::io::Error::other)
}

/// Daemon if reachable, else a direct sysfs read.
pub fn status_any(socket: &Path) -> Status {
    query_daemon(socket).unwrap_or_else(|_| read_status(Path::new("/sys")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(p: &Path, v: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, v).unwrap();
    }

    #[test]
    fn reads_fans_temps_battery() {
        let t = tempfile::tempdir().unwrap();
        let h = t.path().join("class/hwmon/hwmon0");
        w(&h.join("name"), "uniwill\n");
        w(&h.join("fan1_input"), "1955\n");
        w(&h.join("fan1_label"), "Main\n");
        w(&h.join("pwm1"), "63\n");
        w(&h.join("fan2_input"), "0\n");
        w(&h.join("temp1_input"), "37000\n");
        w(&h.join("temp1_label"), "CPU\n");
        let b = t.path().join("class/power_supply/BAT0");
        w(&b.join("capacity"), "93\n");
        w(&b.join("status"), "Not charging\n");
        let s = read_status(t.path());
        assert_eq!(s.fans.len(), 2);
        assert_eq!(s.fans[0], Fan { label: "Main".into(), rpm: 1955, pwm: Some(63) });
        assert_eq!(s.fans[1].label, "fan2");
        assert_eq!(s.temps[0].celsius, 37.0);
        assert_eq!(s.battery.unwrap().percent, 93);
    }

    #[test]
    fn empty_sysfs_is_empty_status() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(read_status(t.path()), Status::default());
    }
}
