use crate::charge::{self, Guard, Setting};
use crate::ec::{AcpiCall, Ec};
use crate::fan;
use crate::power::Power;
use mech_core::{Fan, Request, Response, Status, read_status};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixDatagram, UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const STATE_FILE: &str = "/var/lib/mechctl/state.json";
const GROUP: &str = "wheel";
const SYS: &str = "/sys";
/// A full status read is reused this long, so a polling GUI and tray are cheap.
const STATUS_TTL: Duration = Duration::from_millis(900);

/// Only the power profile persists. The fan profile always starts on Auto: Max is
/// a deliberate, temporary choice and must not come back after a reboot or a crash.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    power_profile: Option<String>,
    /// Absent in old state files: then the default (on, 80 %) applies, as the old guard did.
    #[serde(default)]
    charge: Option<Setting>,
}

struct Shared<E: Ec> {
    ec: E,
    power: Power,
    state_path: PathBuf,
    /// The fan profile the user asked for. Max is re-asserted if the EC drops it.
    desired: Mutex<String>,
    warnings: Mutex<Vec<String>>,
    cache: Mutex<Option<(Instant, Status)>>,
    charge: Mutex<Guard>,
}

/// (on external power, battery %) with -1 for unreadable.
/// External power is inferred from the battery status rather than `AC0/online`:
/// that sysfs read costs ~11 EC interrupts per read, the battery files ~1.
fn read_power() -> (bool, i32) {
    let rd = |f: &str| {
        std::fs::read_to_string(format!("/sys/class/power_supply/BAT0/{f}"))
            .ok()
            .map(|s| s.trim().to_string())
    };
    let cap = rd("capacity").and_then(|c| c.parse().ok()).unwrap_or(-1);
    let ac = !matches!(rd("status").as_deref(), Some("Discharging") | None);
    (ac, cap)
}

impl<E: Ec> Shared<E> {
    fn save(&self) {
        let s = Saved {
            power_profile: self.power.get(),
            charge: Some(self.charge.lock().unwrap().setting()),
        };
        if let Some(dir) = self.state_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&self.state_path, serde_json::to_string(&s).unwrap()) {
            eprintln!("mechctl: cannot save state: {e}");
        }
    }

    fn build_status(&self) -> Status {
        let mut st = read_status(Path::new(SYS));
        st.version = Some(mech_core::VERSION.to_string());
        // hwmon has no fan driver here, so the EC is the source of truth.
        st.fans.clear();
        match fan::read_fans(&self.ec) {
            Ok(f) => {
                for (i, r) in f.iter().enumerate() {
                    st.fans.push(Fan {
                        label: format!("Fan {}", i + 1),
                        rpm: Some(r.rpm),
                        percent: Some(r.percent),
                    });
                }
            }
            Err(e) => st.warnings.push(format!("cannot read fans: {e}")),
        }
        st.fan_control = true;
        st.fan_profiles = fan::PROFILES.iter().map(|s| s.to_string()).collect();
        st.fan_profile = fan::current_profile(&self.ec).ok().map(String::from);
        st.power_profiles = self.power.profiles();
        st.power_profile = self.power.get();
        st.charge = Some(self.charge.lock().unwrap().status());
        st.warnings.extend(self.warnings.lock().unwrap().iter().cloned());
        st
    }

    fn poll_charge(&self) {
        let (ac, cap) = read_power();
        self.charge.lock().unwrap().tick(&self.ec, ac, cap);
    }

    fn status(&self) -> Status {
        let mut c = self.cache.lock().unwrap();
        if let Some((at, st)) = c.as_ref()
            && at.elapsed() < STATUS_TTL
        {
            return st.clone();
        }
        let st = self.build_status();
        *c = Some((Instant::now(), st.clone()));
        st
    }

    fn handle(&self, req: Request) -> Response {
        let result = match req {
            Request::Status => Ok(()),
            Request::SetFanProfile { name } => fan::apply_profile(&self.ec, &name).map(|_| {
                *self.desired.lock().unwrap() = name;
                self.warnings.lock().unwrap().clear();
            }),
            Request::SetPowerProfile { name } => self.power.set(&name),
            Request::SetChargeLimit { enabled, limit } => {
                let r = self.charge.lock().unwrap().set(&self.ec, Setting { enabled, limit });
                if r.is_ok() {
                    self.poll_charge();
                }
                r
            }
        };
        match result {
            Ok(()) => {
                *self.cache.lock().unwrap() = None;
                Response {
                    error: None,
                    status: Some(self.status()),
                }
            }
            Err(e) => Response {
                error: Some(e),
                status: None,
            },
        }
    }

    /// Once a second: keep a requested Max in force (the EC may drop it across
    /// suspend). Reads are free; a write happens only if the bit went missing.
    fn enforce(&self) {
        if *self.desired.lock().unwrap() != "Max" {
            return;
        }
        match fan::is_full(&self.ec) {
            Ok(true) => {}
            Ok(false) => {
                eprintln!("mechctl: EC dropped full fan mode, re-applying Max");
                if let Err(e) = fan::set_full(&self.ec, true) {
                    self.warnings.lock().unwrap().push(format!("could not re-apply Max: {e}"));
                }
            }
            Err(e) => self.warnings.lock().unwrap().push(format!("cannot check fan mode: {e}")),
        }
    }
}

fn serve<E: Ec + Send + Sync + 'static>(sh: Arc<Shared<E>>, mut s: UnixStream) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    if BufReader::new(&s).read_line(&mut line).is_err() {
        return;
    }
    let (reply, changed) = match serde_json::from_str::<Request>(&line) {
        Ok(r) => {
            let changed = !matches!(r, Request::Status);
            (sh.handle(r), changed)
        }
        Err(e) => (
            Response {
                error: Some(format!("bad request: {e}")),
                status: None,
            },
            false,
        ),
    };
    if changed && reply.error.is_none() {
        sh.save();
    }
    let _ = writeln!(s, "{}", serde_json::to_string(&reply).unwrap());
}

/// Minimal sd_notify (READY/WATCHDOG), no libsystemd needed.
fn notify(msg: &str) {
    let Ok(path) = std::env::var("NOTIFY_SOCKET") else { return };
    let Ok(sock) = UnixDatagram::unbound() else { return };
    if let Some(name) = path.strip_prefix('@') {
        use std::os::linux::net::SocketAddrExt;
        if let Ok(addr) = std::os::unix::net::SocketAddr::from_abstract_name(name) {
            let _ = sock.send_to_addr(msg.as_bytes(), &addr);
        }
    } else {
        let _ = sock.send_to(msg.as_bytes(), path);
    }
}

fn clock(id: libc::clockid_t) -> f64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: valid pointer to a timespec.
    unsafe { libc::clock_gettime(id, &mut ts) };
    ts.tv_sec as f64 + ts.tv_nsec as f64 / 1e9
}

/// Total time this boot has spent suspended: CLOCK_BOOTTIME runs in suspend and
/// CLOCK_MONOTONIC does not, so this grows when we wake up.
fn suspended_secs() -> f64 {
    clock(libc::CLOCK_BOOTTIME) - clock(libc::CLOCK_MONOTONIC)
}

fn secure_socket(socket: &Path) {
    use nix::unistd::{Group, chown};
    match Group::from_name(GROUP) {
        Ok(Some(g)) => {
            let _ = chown(socket, None, Some(g.gid));
            let _ = std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o660));
        }
        _ => {
            eprintln!("mechctl: group '{GROUP}' not found; socket is root-only");
            let _ = std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600));
        }
    }
}

pub fn run(socket: &Path, state_path: &Path) -> std::io::Result<()> {
    let ec = AcpiCall::default();
    let mut warnings = Vec::new();
    // Start from a known state: the EC in charge of the fans.
    if let Err(e) = fan::set_full(&ec, false) {
        warnings.push(format!("fan control unavailable: {e} (is the acpi_call module loaded?)"));
    }
    let power = Power::detect();
    eprintln!("mechctl {}: power backend {}", mech_core::VERSION, power.backend());
    let saved: Saved = std::fs::read_to_string(state_path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let bios = std::fs::read_to_string("/sys/class/dmi/id/bios_version")
        .ok()
        .map(|s| s.trim().to_string());
    let mut guard = Guard::new(bios.as_deref(), saved.charge.filter(|c| c.validate().is_ok()).unwrap_or_default());
    if let Some(p) = charge::find_threshold(Path::new("/sys")) {
        eprintln!("mechctl: charge limit through the kernel driver ({})", p.display());
        guard.use_kernel_threshold(p);
    }
    if let Some(why) = guard.status().note {
        eprintln!("mechctl: {why}");
    }
    let sh = Arc::new(Shared {
        ec,
        power,
        state_path: state_path.to_path_buf(),
        desired: Mutex::new("Auto".into()),
        warnings: Mutex::new(warnings),
        cache: Mutex::new(None),
        charge: Mutex::new(guard),
    });
    sh.poll_charge();

    // Restore the power profile the user last chose.
    if let Some(p) = saved.power_profile
        && let Err(e) = sh.power.set(&p)
    {
        sh.warnings.lock().unwrap().push(format!("could not restore power profile: {e}"));
    }

    // Shut down cleanly: fans back to the EC.
    {
        let sh = sh.clone();
        let sock = socket.to_path_buf();
        std::thread::spawn(move || {
            let mut sigs = signal_hook::iterator::Signals::new([signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT]).unwrap();
            if sigs.forever().next().is_some() {
                let _ = fan::set_full(&sh.ec, false);
                let _ = sh.charge.lock().unwrap().release(&sh.ec);
                let _ = std::fs::remove_file(&sock);
                eprintln!("mechctl: stopped, fans and charge gate returned to the EC");
                std::process::exit(0);
            }
        });
    }

    // Watchdog feed and Max enforcement.
    {
        let sh = sh.clone();
        std::thread::spawn(move || {
            let mut n = 0u32;
            let mut slept = suspended_secs();
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let now = suspended_secs();
                let woke = now > slept + 3.0;
                slept = now;
                if woke {
                    eprintln!("mechctl: resume detected");
                    sh.charge.lock().unwrap().resumed();
                    sh.poll_charge();
                    *sh.cache.lock().unwrap() = None;
                }
                sh.enforce();
                n += 1;
                if n.is_multiple_of(10) {
                    sh.poll_charge();
                }
                notify("WATCHDOG=1");
            }
        });
    }

    let _ = std::fs::remove_file(socket);
    let l = UnixListener::bind(socket)?;
    secure_socket(socket);
    notify("READY=1");
    eprintln!("mechctl: listening on {}", socket.display());
    for c in l.incoming().flatten() {
        let sh = sh.clone();
        std::thread::spawn(move || serve(sh, c));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::charge;
    use crate::fan::tests::MockEc;

    fn shared(ec: MockEc) -> Shared<MockEc> {
        Shared {
            ec,
            power: Power::None,
            state_path: "/nonexistent/state.json".into(),
            desired: Mutex::new("Auto".into()),
            warnings: Mutex::new(vec![]),
            cache: Mutex::new(None),
            charge: Mutex::new(Guard::new(Some(charge::EXPECT_BIOS), Setting::default())),
        }
    }

    #[test]
    fn status_reports_real_rpm_for_both_fans_and_the_profile() {
        let sh = shared(MockEc::with(&[
            (0x464, 0x0C),
            (0x465, 0x80),
            (0x75B, 100),
            (0x46C, 0x0B),
            (0x46D, 0xB8),
            (0x75C, 90),
            (fan::REG_MODE, 0x40),
        ]));
        let st = sh.build_status();
        assert_eq!(st.fans.len(), 2);
        assert_eq!(st.fans[0].rpm, Some(3200));
        assert_eq!(st.fans[1].rpm, Some(3000));
        assert_eq!(st.fans[1].percent, Some(45));
        assert_eq!(st.fan_profile.as_deref(), Some("Max"));
        assert_eq!(st.fan_profiles, vec!["Auto", "Max"]);
    }

    #[test]
    fn setting_a_profile_changes_the_ec_and_remembers_it() {
        let sh = shared(MockEc::default());
        let r = sh.handle(Request::SetFanProfile { name: "Max".into() });
        assert!(r.error.is_none(), "{:?}", r.error);
        assert_eq!(*sh.desired.lock().unwrap(), "Max");
        assert_eq!(r.status.unwrap().fan_profile.as_deref(), Some("Max"));
        let r = sh.handle(Request::SetFanProfile { name: "Silent".into() });
        assert!(r.error.unwrap().contains("unknown"));
        assert_eq!(*sh.desired.lock().unwrap(), "Max", "a rejected request changes nothing");
    }

    #[test]
    fn max_is_reapplied_if_the_ec_drops_it_but_auto_is_left_alone() {
        let sh = shared(MockEc::with(&[(fan::REG_MODE, 0x00)]));
        sh.enforce();
        assert!(sh.ec.writes.borrow().is_empty(), "Auto: never fights the EC");
        *sh.desired.lock().unwrap() = "Max".into();
        sh.enforce();
        assert_eq!(fan::current_profile(&sh.ec).unwrap(), "Max");
        let n = sh.ec.writes.borrow().len();
        sh.enforce();
        assert_eq!(sh.ec.writes.borrow().len(), n, "no write when it is already set");
    }

    #[test]
    fn charge_limit_can_be_toggled_and_is_reported() {
        let sh = shared(MockEc::with(&[(charge::REG_STATE, charge::HOLD), (charge::REG_LIMIT, 80)]));
        let r = sh.handle(Request::SetChargeLimit { enabled: false, limit: 80 });
        assert!(r.error.is_none(), "{:?}", r.error);
        let c = r.status.unwrap().charge.unwrap();
        assert!(!c.enabled && !c.holding && c.supported);
        assert_eq!(
            sh.ec.read(charge::REG_STATE).unwrap(),
            charge::NORMAL,
            "turning it off released the hold"
        );
        let bad = sh.handle(Request::SetChargeLimit { enabled: true, limit: 30 });
        assert!(bad.error.unwrap().contains("60..100"));
        assert!(!sh.charge.lock().unwrap().setting().enabled, "a rejected request changes nothing");
    }

    #[test]
    fn old_state_files_without_a_charge_entry_still_load() {
        let s: Saved = serde_json::from_str(r#"{"power_profile":"balanced"}"#).unwrap();
        assert!(s.charge.is_none());
        assert_eq!(Setting::default(), Setting { enabled: true, limit: 80 });
    }

    #[test]
    fn status_is_cached_between_polls() {
        let sh = shared(MockEc::with(&[(0x75B, 40)]));
        let a = sh.status();
        sh.ec.regs.borrow_mut().insert(0x75B, 160);
        assert_eq!(sh.status().fans[0].percent, a.fans[0].percent, "served from cache");
    }
}
