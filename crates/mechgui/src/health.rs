//! First-run and health checks: why is the daemon not answering, and what can the window offer to do about it.
//!
//! `diagnose` is pure (it takes what was observed), so every case is unit-tested; `probe` does the observing and is
//! only run while the daemon is missing or the wrong version, never in the normal 1 s poll. The fixes go through
//! `pkexec`, so the desktop's own password dialog appears and nothing here needs root.

use std::path::Path;
use std::process::Command;

/// The one board this has been built and tested on.
/// DMI board_name of the tested laptop (/sys/class/dmi/id/board_name), not just the "X4HP4NAL" part of it.
pub const TESTED_BOARD: &str = "WUJIE Series-X4HP4NAL";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    /// A `mechctl.service` unit file exists.
    pub installed: bool,
    /// systemd ActiveState: active, activating, inactive, failed, ...
    pub active: String,
    /// The unit starts at boot (UnitFileState enabled or similar).
    pub enabled: bool,
    /// systemd Result of the last run: success, exit-code, ...
    pub result: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Module {
    Loaded,
    /// Not loaded, but installed for this kernel (starting the service loads it).
    Available,
    Missing,
}

/// What was observed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inputs {
    pub daemon_version: Option<String>,
    pub gui_version: String,
    pub unit: Unit,
    pub module: Module,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setup {
    /// Daemon answering and the same version as this window.
    Ready,
    /// Daemon answering, but an older or newer build than this window.
    Mismatch(String),
    NotInstalled,
    NeedsModule,
    Stopped {
        enabled: bool,
    },
    Failed {
        result: String,
    },
    Starting,
}

pub fn diagnose(i: &Inputs) -> Setup {
    if let Some(d) = &i.daemon_version {
        return if *d == i.gui_version {
            Setup::Ready
        } else {
            Setup::Mismatch(d.clone())
        };
    }
    if !i.unit.installed {
        return Setup::NotInstalled;
    }
    match i.unit.active.as_str() {
        "active" | "activating" | "reloading" => Setup::Starting,
        "failed" => Setup::Failed {
            result: i.unit.result.clone(),
        },
        _ if i.module == Module::Missing => Setup::NeedsModule,
        _ => Setup::Stopped { enabled: i.unit.enabled },
    }
}

/// `Some(board)` when this is not the tested board (an unreadable board name counts as untested).
pub fn untested_board(board: Option<&str>) -> Option<String> {
    match board.map(str::trim) {
        Some(b) if b == TESTED_BOARD => None,
        Some(b) if !b.is_empty() => Some(b.to_string()),
        _ => Some("unknown".into()),
    }
}

pub fn board_name() -> Option<String> {
    std::fs::read_to_string("/sys/class/dmi/id/board_name").ok()
}

fn parse_show(out: &str) -> Unit {
    let get = |k: &str| {
        out.lines()
            .find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix('=')))
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let file_state = get("UnitFileState");
    Unit {
        installed: get("LoadState") == "loaded",
        active: get("ActiveState"),
        enabled: matches!(file_state.as_str(), "enabled" | "enabled-runtime" | "static" | "alias"),
        result: get("Result"),
    }
}

fn unit_state() -> Unit {
    let out = Command::new("systemctl")
        .args([
            "show",
            "mechctl.service",
            "-p",
            "LoadState",
            "-p",
            "ActiveState",
            "-p",
            "UnitFileState",
            "-p",
            "Result",
        ])
        .output();
    match out {
        Ok(o) => parse_show(&String::from_utf8_lossy(&o.stdout)),
        Err(_) => Unit {
            installed: false,
            active: String::new(),
            enabled: false,
            result: String::new(),
        },
    }
}

fn module_state() -> Module {
    if Path::new("/proc/acpi/call").exists() {
        Module::Loaded
    } else if Command::new("modinfo")
        .args(["-n", "acpi_call"])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        Module::Available
    } else {
        Module::Missing
    }
}

/// Look at the system. Spawns `systemctl` and maybe `modinfo`; call it off the UI thread and not every second.
pub fn probe(daemon_version: Option<String>, gui_version: &str) -> Setup {
    diagnose(&Inputs {
        daemon_version,
        gui_version: gui_version.to_string(),
        unit: unit_state(),
        module: module_state(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Distro {
    Arch,
    Debian,
    Fedora,
    Other,
}

fn distro(os_release: &str) -> Distro {
    let ids: String = os_release
        .lines()
        .filter(|l| l.starts_with("ID=") || l.starts_with("ID_LIKE="))
        .map(|l| l.split_once('=').map(|x| x.1).unwrap_or("").trim_matches('"').to_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    let has = |w: &str| ids.split_whitespace().any(|x| x == w);
    if has("arch") || has("cachyos") || has("manjaro") {
        Distro::Arch
    } else if has("debian") || has("ubuntu") {
        Distro::Debian
    } else if has("fedora") || has("rhel") {
        Distro::Fedora
    } else {
        Distro::Other
    }
}

/// How to get the kernel module on this distribution, as words (the window offers a button where it can do it itself).
pub fn module_hint() -> String {
    let os = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    hint_for(&os)
}

fn hint_for(os_release: &str) -> String {
    match distro(os_release) {
        Distro::Arch => "sudo pacman -S acpi_call-dkms".into(),
        Distro::Debian => "sudo apt install acpi-call-dkms".into(),
        Distro::Fedora => "install akmod-acpi_call (RPM Fusion)".into(),
        Distro::Other => "install the acpi_call kernel module (acpi-call-dkms or similar)".into(),
    }
}

/// What the buttons run. All of them ask for the password through the desktop's polkit dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    /// enable at boot and start now
    TurnOn,
    Restart,
    /// install the acpi_call kernel module with the distribution's package manager (None on distributions we do not know)
    InstallModule,
}

/// A failed fix: what to show, and the command to offer for copying when running it ourselves was not possible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixError {
    pub message: String,
    pub command: Option<String>,
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// The package-manager command that installs the kernel module, from /etc/os-release.
pub fn module_install_argv(os_release: &str) -> Option<Vec<String>> {
    match distro(os_release) {
        Distro::Arch => Some(strs(&["pacman", "-S", "--needed", "--noconfirm", "acpi_call-dkms"])),
        Distro::Debian => Some(strs(&["apt-get", "install", "-y", "acpi-call-dkms"])),
        _ => None,
    }
}

impl Fix {
    pub fn argv(self) -> Option<Vec<String>> {
        match self {
            Fix::TurnOn => Some(strs(&["systemctl", "enable", "--now", "mechctl.service"])),
            Fix::Restart => Some(strs(&["systemctl", "restart", "mechctl.service"])),
            Fix::InstallModule => module_install_argv(&std::fs::read_to_string("/etc/os-release").unwrap_or_default()),
        }
    }

    /// The same command as a person would type it.
    pub fn command_text(self) -> String {
        self.argv().map(|a| format!("sudo {}", a.join(" "))).unwrap_or_default()
    }
}

fn pkexec(args: &[String]) -> Result<(), String> {
    let out = crate::backend::host_command("pkexec")
        .args(args)
        .output()
        .map_err(|_| "no-pkexec".to_string())?;
    match out.status.code() {
        Some(0) => Ok(()),
        Some(126) | Some(127) => Ok(()), // dialog dismissed / not authorized: the user chose not to
        _ => {
            let err = String::from_utf8_lossy(&out.stderr);
            let err = err.trim();
            Err(if err.is_empty() {
                "the command failed".into()
            } else {
                err.to_string()
            })
        }
    }
}

/// `Ok(())` also for "the user closed the password dialog" (nothing changed, nothing to report).
pub fn run_fix(fix: Fix) -> Result<(), FixError> {
    let Some(args) = fix.argv() else {
        return Err(FixError {
            message: "This distribution is not one the window knows how to install the module on.".into(),
            command: None,
        });
    };
    pkexec(&args).map_err(|e| {
        if e == "no-pkexec" {
            FixError {
                message: "The password dialog (pkexec) is not installed, so the window cannot do this for you.".into(),
                command: Some(fix.command_text()),
            }
        } else {
            FixError { message: e, command: None }
        }
    })
}

/// The last lines the service logged, if the journal is readable by this user.
pub fn journal_tail() -> Option<String> {
    let o = Command::new("journalctl")
        .args(["-u", "mechctl.service", "-b", "-n", "8", "--no-pager", "-o", "cat"])
        .output()
        .ok()?;
    let t = String::from_utf8_lossy(&o.stdout).trim().to_string();
    (o.status.success() && !t.is_empty()).then_some(t)
}

// ---- start the tray at login -------------------------------------------------

/// `Some(enabled)` if the tray's user unit exists, `None` if there is nothing to toggle (e.g. a plain binary).
pub fn login_enabled() -> Option<bool> {
    let o = Command::new("systemctl")
        .args(["--user", "is-enabled", "mechgui.service"])
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&o.stdout);
    match s.trim() {
        "enabled" | "enabled-runtime" | "alias" => Some(true),
        "disabled" => Some(false),
        _ => None, // static, masked, not-found, ...
    }
}

pub fn set_login(on: bool) -> Result<(), String> {
    let verb = if on { "enable" } else { "disable" };
    let o = Command::new("systemctl")
        .args(["--user", verb, "mechgui.service"])
        .output()
        .map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    if login_enabled() == Some(on) {
        return Ok(());
    }
    // a package enabled it for every user (`systemctl --global enable`); undoing that is a system change, so ask for permission
    if !on {
        pkexec(&strs(&["systemctl", "--global", "disable", "mechgui.service"]))?;
        if login_enabled() == Some(false) {
            return Ok(());
        }
    }
    Err(if on {
        "could not enable the tray at login".into()
    } else {
        "the tray is still enabled at login".into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(active: &str, enabled: bool) -> Unit {
        Unit {
            installed: true,
            active: active.into(),
            enabled,
            result: "success".into(),
        }
    }

    fn inputs(daemon: Option<&str>, unit: Unit, module: Module) -> Inputs {
        Inputs {
            daemon_version: daemon.map(String::from),
            gui_version: "0.1.1".into(),
            unit,
            module,
        }
    }

    #[test]
    fn a_matching_daemon_is_ready_whatever_else() {
        assert_eq!(diagnose(&inputs(Some("0.1.1"), unit("active", true), Module::Loaded)), Setup::Ready);
        // even if the probes would look broken, an answering daemon wins
        let broken = Unit {
            installed: false,
            ..unit("", false)
        };
        assert_eq!(diagnose(&inputs(Some("0.1.1"), broken, Module::Missing)), Setup::Ready);
    }

    #[test]
    fn a_different_daemon_version_is_a_mismatch() {
        assert_eq!(
            diagnose(&inputs(Some("0.1.0"), unit("active", true), Module::Loaded)),
            Setup::Mismatch("0.1.0".into())
        );
    }

    #[test]
    fn no_unit_means_not_installed() {
        let none = Unit {
            installed: false,
            ..unit("inactive", false)
        };
        assert_eq!(diagnose(&inputs(None, none, Module::Loaded)), Setup::NotInstalled);
    }

    #[test]
    fn stopped_reports_whether_it_starts_at_boot() {
        assert_eq!(
            diagnose(&inputs(None, unit("inactive", false), Module::Loaded)),
            Setup::Stopped { enabled: false }
        );
        assert_eq!(
            diagnose(&inputs(None, unit("inactive", true), Module::Available)),
            Setup::Stopped { enabled: true }
        );
    }

    #[test]
    fn a_missing_module_matters_only_when_the_service_is_down() {
        assert_eq!(diagnose(&inputs(None, unit("inactive", true), Module::Missing)), Setup::NeedsModule);
        // a unit that already failed is shown as failed (its result says why), not as a module problem
        assert_eq!(
            diagnose(&inputs(None, unit("failed", true), Module::Missing)),
            Setup::Failed { result: "success".into() }
        );
    }

    #[test]
    fn starting_and_failed() {
        assert_eq!(diagnose(&inputs(None, unit("activating", true), Module::Loaded)), Setup::Starting);
        assert_eq!(diagnose(&inputs(None, unit("active", true), Module::Loaded)), Setup::Starting);
        let mut f = unit("failed", true);
        f.result = "exit-code".into();
        assert_eq!(
            diagnose(&inputs(None, f, Module::Loaded)),
            Setup::Failed {
                result: "exit-code".into()
            }
        );
    }

    #[test]
    fn only_the_tested_board_is_trusted() {
        assert_eq!(untested_board(Some("WUJIE Series-X4HP4NAL\n")), None);
        assert_eq!(untested_board(Some("PF5LWXX")), Some("PF5LWXX".into()));
        assert_eq!(untested_board(Some("  \n")), Some("unknown".into()));
        assert_eq!(untested_board(None), Some("unknown".into()));
    }

    #[test]
    fn parses_systemctl_show() {
        let u = parse_show("LoadState=loaded\nActiveState=inactive\nUnitFileState=enabled\nResult=success\n");
        assert_eq!(u, unit("inactive", true));
        let gone = parse_show("LoadState=not-found\nActiveState=inactive\nUnitFileState=\nResult=success\n");
        assert!(!gone.installed && !gone.enabled);
    }

    #[test]
    fn module_hint_follows_the_distribution() {
        assert!(hint_for("ID=cachyos\nID_LIKE=arch\n").contains("pacman"));
        assert!(hint_for("ID=ubuntu\nID_LIKE=debian\n").contains("apt"));
        assert!(hint_for("ID=fedora\n").contains("akmod"));
        assert!(hint_for("ID=gentoo\n").contains("acpi_call"));
    }

    #[test]
    fn fix_commands_read_naturally() {
        assert_eq!(Fix::TurnOn.command_text(), "sudo systemctl enable --now mechctl.service");
        assert_eq!(Fix::Restart.command_text(), "sudo systemctl restart mechctl.service");
    }

    #[test]
    fn the_module_installs_only_where_the_package_manager_is_known() {
        let arch = module_install_argv("ID=cachyos\nID_LIKE=arch\n").unwrap();
        assert_eq!(arch[0], "pacman");
        assert!(arch.contains(&"--noconfirm".to_string()));
        assert_eq!(module_install_argv("ID=ubuntu\nID_LIKE=debian\n").unwrap()[0], "apt-get");
        assert!(
            module_install_argv("ID=fedora\n").is_none(),
            "no stock package: the window explains instead"
        );
        assert!(module_install_argv("").is_none());
    }
}
