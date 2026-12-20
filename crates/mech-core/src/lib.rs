//! Shared types, sysfs readers and the client protocol for mechctl and mechgui.

pub mod fancurve;

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

pub use fancurve::FanProfile;

/// Default daemon socket (the daemon's systemd unit has RuntimeDirectory=mechctl).
pub const SOCKET_PATH: &str = "/run/mechctl/mechctl.sock";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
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
    /// Temperature the fan governor is acting on, when it is.
    #[serde(default)]
    pub control_temp: Option<f32>,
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

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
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

fn read_trim(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

/// Read fans (hwmon, when a driver exposes them), temperatures and battery.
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
                // hwmon pwm is 0-255
                let percent = read_trim(&dir.join(format!("pwm{i}")))
                    .and_then(|v| v.parse::<u32>().ok())
                    .map(|p| ((p * 100 + 127) / 255) as u8);
                st.fans.push(Fan { label, rpm: Some(rpm), percent });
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

/// Highest of the CPU/iGPU die temperatures, the input the fan governor uses.
pub fn control_temp(st: &Status) -> Option<f32> {
    st.temps
        .iter()
        .filter(|t| (t.source == "k10temp" && t.label == "Tctl") || (t.source == "amdgpu" && t.label == "edge"))
        .map(|t| t.celsius)
        .fold(None, |a: Option<f32>, v| Some(a.map_or(v, |x| x.max(v))))
}

/// Reads the die temperatures the fan governor needs, and nothing else.
///
/// Reading `k10temp`/`amdgpu` hwmon files is nearly free, unlike `tuxedo_io`
/// EC reads (about 40 EC interrupts each, which is what made TCC audibly tick),
/// ACPI thermal zones or AC state. Paths are resolved once.
#[derive(Debug, Default)]
pub struct TempProbe {
    files: Vec<PathBuf>,
}

impl TempProbe {
    pub fn new(sys: &Path) -> Self {
        let mut files = Vec::new();
        let mut dirs: Vec<PathBuf> = fs::read_dir(sys.join("class/hwmon")).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        dirs.sort();
        for dir in dirs {
            let name = read_trim(&dir.join("name")).unwrap_or_default();
            let label = read_trim(&dir.join("temp1_label")).unwrap_or_default();
            if (name == "k10temp" && label == "Tctl") || (name == "amdgpu" && label == "edge") {
                files.push(dir.join("temp1_input"));
            }
        }
        TempProbe { files }
    }

    /// Hottest of the sources, or None if none can be read.
    pub fn read(&self) -> Option<f32> {
        self.files
            .iter()
            .filter_map(|f| read_trim(f).and_then(|v| v.parse::<i64>().ok()))
            .map(|m| m as f32 / 1000.0)
            .fold(None, |a: Option<f32>, v| Some(a.map_or(v, |x| x.max(v))))
    }
}

/// Send one request to the daemon.
pub fn request(socket: &Path, req: &Request) -> std::io::Result<Response> {
    let mut s = UnixStream::connect(socket)?;
    // The first manual fan request makes the driver write ~100 EC bytes (~13 s).
    let wait = if matches!(req, Request::Status) { 5 } else { 60 };
    s.set_read_timeout(Some(std::time::Duration::from_secs(wait)))?;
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

#[derive(Debug, Default, Deserialize)]
struct ConfigFile {
    #[serde(default)]
    fan_profile: Vec<FanProfile>,
}

/// Built-in fan profiles plus any from a TOML file:
///
/// ```toml
/// [[fan_profile]]
/// name = "Quiet"
/// points = [[0, 0], [60, 0], [75, 40], [90, 100]]
/// ```
///
/// A file profile with the name of a built-in replaces it. Invalid profiles are
/// skipped and reported in the returned warnings.
pub fn load_profiles(path: &Path) -> (Vec<FanProfile>, Vec<String>) {
    let mut profiles = fancurve::builtin_profiles();
    let mut warnings = Vec::new();
    let Ok(text) = fs::read_to_string(path) else { return (profiles, warnings) };
    match toml::from_str::<ConfigFile>(&text) {
        Err(e) => warnings.push(format!("{}: {e}", path.display())),
        Ok(cfg) => {
            for p in cfg.fan_profile {
                if let Err(e) = p.validate() {
                    warnings.push(format!("ignored profile: {e}"));
                    continue;
                }
                match profiles.iter_mut().find(|b| b.name == p.name) {
                    Some(slot) if slot.is_auto() => warnings.push("the Auto profile cannot be replaced".into()),
                    Some(slot) => *slot = p,
                    None => profiles.push(p),
                }
            }
        }
    }
    (profiles, warnings)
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
        assert_eq!(s.fans[0], Fan { label: "Main".into(), rpm: Some(1955), percent: Some(25) });
        assert_eq!(s.fans[1].label, "fan2");
        assert_eq!(s.temps[0].celsius, 37.0);
        assert_eq!(s.battery.unwrap().percent, 93);
    }

    #[test]
    fn empty_sysfs_is_empty_status() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(read_status(t.path()), Status::default());
    }

    #[test]
    fn control_temp_is_hottest_die_sensor() {
        let mut s = Status::default();
        let t = |source: &str, label: &str, c| Temp { source: source.into(), label: label.into(), celsius: c };
        s.temps = vec![t("acpitz", "temp1", 99.0), t("k10temp", "Tctl", 55.0), t("amdgpu", "edge", 61.0), t("nvme", "Composite", 90.0)];
        assert_eq!(control_temp(&s), Some(61.0), "acpitz and nvme must not drive the fans");
        s.temps.clear();
        assert_eq!(control_temp(&s), None);
    }

    #[test]
    fn temp_probe_uses_only_die_sensors_and_takes_the_hottest() {
        let t = tempfile::tempdir().unwrap();
        let hw = |n: u32, name: &str, label: &str, milli: &str| {
            let d = t.path().join(format!("class/hwmon/hwmon{n}"));
            w(&d.join("name"), name);
            w(&d.join("temp1_label"), label);
            w(&d.join("temp1_input"), milli);
        };
        hw(0, "acpitz", "temp1", "99000");
        hw(1, "k10temp", "Tctl", "55000");
        hw(2, "amdgpu", "edge", "61500");
        hw(3, "nvme", "Composite", "90000");
        let p = TempProbe::new(t.path());
        assert_eq!(p.read(), Some(61.5));
        assert_eq!(TempProbe::new(&t.path().join("nowhere")).read(), None);
    }

    #[test]
    fn old_daemon_replies_still_parse() {
        let s: Status = serde_json::from_str(r#"{"fans":[],"temps":[],"battery":null}"#).unwrap();
        assert!(!s.fan_control && s.fan_profiles.is_empty());
    }

    #[test]
    fn config_overrides_adds_and_rejects() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("p.toml");
        fs::write(
            &f,
            r#"
[[fan_profile]]
name = "Silent"
points = [[0, 0], [70, 30], [90, 100]]
[[fan_profile]]
name = "Mine"
points = [[0, 20], [80, 100]]
[[fan_profile]]
name = "Bad"
points = [[50, 10], [40, 20]]
[[fan_profile]]
name = "Auto"
points = [[0, 0]]
"#,
        )
        .unwrap();
        let (p, warn) = load_profiles(&f);
        assert_eq!(p.iter().find(|x| x.name == "Silent").unwrap().points.as_ref().unwrap()[1], (70.0, 30));
        assert!(p.iter().any(|x| x.name == "Mine"));
        assert!(!p.iter().any(|x| x.name == "Bad"));
        assert!(p[0].is_auto(), "Auto stays EC-controlled");
        assert_eq!(warn.len(), 2, "{warn:?}");
    }

    #[test]
    fn missing_or_broken_config_keeps_builtins() {
        let t = tempfile::tempdir().unwrap();
        let (p, w) = load_profiles(&t.path().join("none.toml"));
        assert_eq!(p.len(), fancurve::builtin_profiles().len());
        assert!(w.is_empty());
        let f = t.path().join("bad.toml");
        fs::write(&f, "not [valid").unwrap();
        let (p, w) = load_profiles(&f);
        assert_eq!(p.len(), fancurve::builtin_profiles().len());
        assert_eq!(w.len(), 1);
    }
}
