//! Power profiles: power-profiles-daemon (what GNOME's quick settings use) when
//! it is running, else the kernel's ACPI platform_profile directly.
//! Names are PPD's: power-saver, balanced, performance.

use std::collections::HashMap;
use std::fs;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedValue;

const BUS: &str = "net.hadess.PowerProfiles";
const PATH: &str = "/net/hadess/PowerProfiles";
const SYSFS: &str = "/sys/firmware/acpi/platform_profile";

pub enum Power {
    Ppd(Connection),
    Sysfs,
    None,
}

/// platform_profile name -> PPD name.
pub fn sysfs_to_ppd(n: &str) -> &str {
    match n {
        "low-power" | "quiet" => "power-saver",
        "balanced" => "balanced",
        "performance" => "performance",
        other => other,
    }
}

pub fn ppd_to_sysfs(n: &str, choices: &[String]) -> Option<String> {
    let want: &[&str] = match n {
        "power-saver" => &["low-power", "quiet"],
        "balanced" => &["balanced"],
        "performance" => &["performance"],
        _ => return None,
    };
    choices.iter().find(|c| want.contains(&c.as_str())).cloned()
}

fn ppd_proxy(c: &Connection) -> zbus::Result<Proxy<'_>> {
    Proxy::new(c, BUS, PATH, BUS)
}

fn sysfs_choices() -> Vec<String> {
    fs::read_to_string(format!("{SYSFS}_choices"))
        .map(|s| s.split_whitespace().map(String::from).collect())
        .unwrap_or_default()
}

impl Power {
    pub fn detect() -> Power {
        if let Ok(c) = Connection::system()
            && ppd_proxy(&c).and_then(|p| p.get_property::<String>("ActiveProfile")).is_ok()
        {
            return Power::Ppd(c);
        }
        if fs::metadata(SYSFS).is_ok() { Power::Sysfs } else { Power::None }
    }

    pub fn backend(&self) -> &'static str {
        match self {
            Power::Ppd(_) => "power-profiles-daemon",
            Power::Sysfs => "platform_profile",
            Power::None => "none",
        }
    }

    pub fn profiles(&self) -> Vec<String> {
        match self {
            Power::Ppd(c) => ppd_proxy(c)
                .and_then(|p| p.get_property::<Vec<HashMap<String, OwnedValue>>>("Profiles"))
                .map(|v| {
                    v.iter()
                        .filter_map(|m| m.get("Profile").and_then(|x| String::try_from(x.clone()).ok()))
                        .collect::<Vec<_>>()
                })
                .map(|mut v| {
                    // PPD lists best first; show saver, balanced, performance.
                    v.sort_by_key(|n| ["power-saver", "balanced", "performance"].iter().position(|x| x == n).unwrap_or(9));
                    v
                })
                .unwrap_or_default(),
            Power::Sysfs => sysfs_choices().iter().map(|n| sysfs_to_ppd(n).to_string()).collect(),
            Power::None => vec![],
        }
    }

    pub fn get(&self) -> Option<String> {
        match self {
            Power::Ppd(c) => ppd_proxy(c).and_then(|p| p.get_property::<String>("ActiveProfile")).ok(),
            Power::Sysfs => fs::read_to_string(SYSFS).ok().map(|s| sysfs_to_ppd(s.trim()).to_string()),
            Power::None => None,
        }
    }

    pub fn set(&self, name: &str) -> Result<(), String> {
        if !self.profiles().iter().any(|p| p == name) {
            return Err(format!("unknown power profile '{name}'"));
        }
        match self {
            Power::Ppd(c) => {
                let p = ppd_proxy(c).map_err(|e| format!("power-profiles-daemon: {e}"))?;
                p.set_property("ActiveProfile", name.to_string())
                    .map_err(|e| explain_ppd_error(&e.to_string()))
            }
            Power::Sysfs => {
                let sys = ppd_to_sysfs(name, &sysfs_choices()).ok_or("profile not supported by this platform")?;
                fs::write(SYSFS, sys).map_err(|e| format!("platform_profile: {e}"))
            }
            Power::None => Err("no power profile backend available".into()),
        }
    }
}

/// power-profiles-daemon's own wording, except for the one failure users can act on: it cannot switch a profile on
/// while CPU boost is off (the BIOS can disable it, and so can a udev rule or a tool such as TLP), and says only
/// "Error writing .../boost: Invalid argument".
fn explain_ppd_error(raw: &str) -> String {
    if raw.contains("/boost") && raw.contains("Invalid argument") {
        "CPU boost is switched off, so this profile cannot be turned on. The BIOS can disable boost, and so can a udev rule or a \
         tool such as TLP that turns it off on battery; switch it on and try again (power-profiles-daemon: it could not write the CPU's boost setting)."
            .to_string()
    } else {
        format!("power-profiles-daemon: {raw}")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_boost_write_failure_is_explained_and_other_errors_pass_through() {
        let raw =
            "Failed to activate CPU driver 'amd_pstate': Error writing '/sys/devices/system/cpu/cpufreq/policy11/boost': Invalid argument";
        let msg = super::explain_ppd_error(raw);
        assert!(msg.starts_with("CPU boost is switched off"), "{msg}");
        assert_eq!(super::explain_ppd_error("something else"), "power-profiles-daemon: something else");
    }

    use super::*;

    #[test]
    fn names_map_between_kernel_and_ppd() {
        assert_eq!(sysfs_to_ppd("low-power"), "power-saver");
        assert_eq!(sysfs_to_ppd("quiet"), "power-saver");
        assert_eq!(sysfs_to_ppd("balanced"), "balanced");
        let c: Vec<String> = ["low-power", "balanced", "performance"].map(String::from).to_vec();
        assert_eq!(ppd_to_sysfs("power-saver", &c).as_deref(), Some("low-power"));
        assert_eq!(ppd_to_sysfs("performance", &c).as_deref(), Some("performance"));
        assert_eq!(ppd_to_sysfs("turbo", &c), None);
        assert_eq!(ppd_to_sysfs("power-saver", &["balanced".to_string()]), None);
    }
}
