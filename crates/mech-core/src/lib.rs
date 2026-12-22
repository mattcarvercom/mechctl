//! Shared types, sysfs readers and the client protocol for mechctl and mechgui.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

/// Version of this build: `0.1.0` for a clean tagged release, `0.1.0+g<hash>[.dirty]`
/// otherwise (see build.rs).
pub const VERSION: &str = env!("MECH_VERSION");

/// Default daemon socket (the daemon's systemd unit has RuntimeDirectory=mechctl).
pub const SOCKET_PATH: &str = "/run/mechctl/mechctl.sock";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// Version of the daemon that produced this, so the GUI can tell it is stale after an upgrade.
    #[serde(default)]
    pub version: Option<String>,
    pub fans: Vec<Fan>,
    pub temps: Vec<Temp>,
    pub battery: Option<Battery>,
    /// True when fan control (tuxedo_io) is available to the daemon.
    #[serde(default)]
    pub fan_control: bool,
    #[serde(default)]
    pub fan_profiles: Vec<String>,
    #[serde(default)]
    pub fan_profile: Option<String>,
    #[serde(default)]
    pub power_profiles: Vec<String>,
    #[serde(default)]
    pub power_profile: Option<String>,
    /// Battery charge limit, when the daemon manages one.
    #[serde(default)]
    pub charge: Option<ChargeStatus>,
    /// Problems the daemon wants shown (fell back to EC control, etc).
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fan {
    pub label: String,
    #[serde(default)]
    pub rpm: Option<u32>,
    /// Current duty in percent where known.
    #[serde(default)]
    pub percent: Option<u8>,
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

/// Battery charge limit as reported by the daemon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChargeStatus {
    pub enabled: bool,
    /// Percent, 60..=100.
    pub limit: u8,
    /// False on an untested BIOS: the daemon never touches the EC then.
    pub supported: bool,
    /// The EC is currently being held in its limit-enforcing state.
    pub holding: bool,
    /// Why it is unsupported or stopped, when it is.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    SetChargeLimit { enabled: bool, limit: u8 },
    SetFanProfile { name: String },
    SetPowerProfile { name: String },
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Response {
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub status: Option<Status>,
}

pub mod hash;

fn read_trim(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

/// hwmon devices worth reading. The others (acpitz, memory, Wi-Fi) are not shown
/// anywhere, and acpitz reads go through the EC and cost interrupts.
const WANTED_HWMON: [&str; 6] = ["k10temp", "coretemp", "amdgpu", "i915", "xe", "nvme"];

/// Read fans (hwmon, when a driver exposes them), temperatures and battery.
/// Fan hwmon devices (e.g. the kernel `uniwill` driver) are always read.
pub fn read_status(sys: &Path) -> Status {
    let mut st = Status::default();
    let mut dirs: Vec<PathBuf> = fs::read_dir(sys.join("class/hwmon"))
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    dirs.sort();
    for dir in dirs {
        let Some(name) = read_trim(&dir.join("name")) else { continue };
        let has_fans = dir.join("fan1_input").exists();
        if !has_fans && !WANTED_HWMON.contains(&name.as_str()) {
            continue;
        }
        for i in 1..=8 {
            if let Some(rpm) = read_trim(&dir.join(format!("fan{i}_input"))).and_then(|v| v.parse().ok()) {
                let label = read_trim(&dir.join(format!("fan{i}_label"))).unwrap_or(format!("fan{i}"));
                // hwmon pwm is 0-255
                let percent = read_trim(&dir.join(format!("pwm{i}")))
                    .and_then(|v| v.parse::<u32>().ok())
                    .map(|p| ((p * 100 + 127) / 255) as u8);
                st.fans.push(Fan {
                    label,
                    rpm: Some(rpm),
                    percent,
                });
            }
        }
        for i in 1..=8 {
            if let Some(m) = read_trim(&dir.join(format!("temp{i}_input"))).and_then(|v| v.parse::<i64>().ok()) {
                let label = read_trim(&dir.join(format!("temp{i}_label"))).unwrap_or(format!("temp{i}"));
                st.temps.push(Temp {
                    source: name.clone(),
                    label,
                    celsius: m as f32 / 1000.0,
                });
            }
        }
    }
    let bat = sys.join("class/power_supply/BAT0");
    if let (Some(c), Some(s)) = (read_trim(&bat.join("capacity")), read_trim(&bat.join("status")))
        && let Ok(percent) = c.parse()
    {
        st.battery = Some(Battery { percent, status: s });
    }
    st
}

/// Send one request to the daemon.
pub fn request(socket: &Path, req: &Request) -> std::io::Result<Response> {
    let mut s = UnixStream::connect(socket)?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    writeln!(s, "{}", serde_json::to_string(req).unwrap())?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line)?;
    serde_json::from_str(&line).map_err(std::io::Error::other)
}

/// Ask the daemon for status.
pub fn query_daemon(socket: &Path) -> std::io::Result<Status> {
    let r = request(socket, &Request::Status)?;
    match (r.status, r.error) {
        (Some(s), _) => Ok(s),
        (_, e) => Err(std::io::Error::other(e.unwrap_or_else(|| "empty reply".into()))),
    }
}

/// Daemon if reachable, else a direct sysfs read (no profile controls then).
pub fn status_any(socket: &Path) -> Status {
    query_daemon(socket).unwrap_or_else(|_| read_status(Path::new("/sys")))
}

/// Change a profile through the daemon. Returns the daemon's error text on failure.
pub fn set_profile(socket: &Path, req: Request) -> Result<Status, String> {
    let r = request(socket, &req).map_err(|e| format!("daemon not reachable: {e}"))?;
    match (r.status, r.error) {
        (_, Some(e)) => Err(e),
        (Some(s), None) => Ok(s),
        _ => Err("empty reply".into()),
    }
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
        assert_eq!(
            s.fans[0],
            Fan {
                label: "Main".into(),
                rpm: Some(1955),
                percent: Some(25)
            }
        );
        assert_eq!(s.fans[1].label, "fan2");
        assert_eq!(s.temps[0].celsius, 37.0);
        assert_eq!(s.battery.unwrap().percent, 93);
    }

    #[test]
    fn unneeded_sensors_are_not_read() {
        let t = tempfile::tempdir().unwrap();
        for (n, name) in [(0, "acpitz"), (1, "k10temp"), (2, "mt7921_phy0"), (3, "spd5118")] {
            let d = t.path().join(format!("class/hwmon/hwmon{n}"));
            w(&d.join("name"), name);
            w(&d.join("temp1_input"), "50000\n");
        }
        let s = read_status(t.path());
        assert_eq!(s.temps.len(), 1);
        assert_eq!(s.temps[0].source, "k10temp");
    }

    #[test]
    fn version_starts_with_the_crate_version() {
        assert!(VERSION.starts_with(env!("CARGO_PKG_VERSION")), "{VERSION}");
        assert!(!VERSION.contains(char::is_whitespace));
    }

    #[test]
    fn empty_sysfs_is_empty_status() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(read_status(t.path()), Status::default());
    }

    #[test]
    fn old_daemon_replies_still_parse() {
        let s: Status = serde_json::from_str(r#"{"fans":[],"temps":[],"battery":null}"#).unwrap();
        assert!(!s.fan_control && s.fan_profiles.is_empty());
    }
}
