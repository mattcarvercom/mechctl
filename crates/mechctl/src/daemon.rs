use crate::controller::{Controller, FanHw, FanInfo};
use crate::power::Power;
use crate::tuxedo::TuxedoIo;
use mech_core::{load_profiles, read_status, Fan, Request, Response, Status, TempProbe};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixDatagram, UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PROFILES_FILE: &str = "/etc/mechctl/profiles.toml";
pub const STATE_FILE: &str = "/var/lib/mechctl/state.json";
const GROUP: &str = "wheel";
const SYS: &str = "/sys";

/// How long a full sysfs status read is reused. Keeps a polling GUI or tray from
/// hammering the EC (battery/ACPI reads go through it).
const STATUS_TTL: Duration = Duration::from_secs(2);
/// EC fan-speed readbacks cost ~40 EC interrupts each; do them rarely.
const EC_FAN_TTL: Duration = Duration::from_secs(15);

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    fan_profile: Option<String>,
    power_profile: Option<String>,
}

struct Shared {
    ctl: Mutex<Option<Controller<TuxedoIo>>>,
    power: Power,
    start: Instant,
    warnings: Mutex<Vec<String>>,
    state_path: PathBuf,
    probe: Mutex<TempProbe>,
    cache: Mutex<Option<(Instant, Status)>>,
    ec_fans: Mutex<Option<(Instant, Vec<u8>)>>,
    /// Copy of the controller's state, refreshed after every controller call.
    fan_info: Mutex<Option<FanInfo>>,
    /// Set while a profile is being applied in the background.
    applying: std::sync::atomic::AtomicBool,
}

impl Shared {
    fn now_s(&self) -> u64 {
        self.start.elapsed().as_secs()
    }

    /// Cheap die temperature; re-resolves the hwmon paths once if they went stale.
    fn temp(&self) -> Option<f32> {
        let mut p = self.probe.lock().unwrap();
        if let Some(t) = p.read() {
            return Some(t);
        }
        *p = TempProbe::new(Path::new(SYS));
        p.read()
    }

    /// Run `f` on the controller and refresh the snapshot. May block for as long
    /// as the hardware does (~13 s when a manual profile is first applied).
    fn with_ctl<R>(&self, f: impl FnOnce(&mut Controller<TuxedoIo>) -> R) -> Option<R> {
        let mut g = self.ctl.lock().unwrap();
        let c = g.as_mut()?;
        let r = f(c);
        *self.fan_info.lock().unwrap() = Some(c.snapshot());
        Some(r)
    }

    fn save(&self) {
        let fan = self.fan_info.lock().unwrap().as_ref().map(|i| i.active.clone());
        let s = Saved { fan_profile: fan, power_profile: self.power.get() };
        if let Some(dir) = self.state_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&self.state_path, serde_json::to_string(&s).unwrap()) {
            eprintln!("mechctl: cannot save state: {e}");
        }
    }

    fn base_status(&self) -> Status {
        let mut c = self.cache.lock().unwrap();
        if let Some((at, st)) = c.as_ref() {
            if at.elapsed() < STATUS_TTL {
                return st.clone();
            }
        }
        let st = read_status(Path::new(SYS));
        *c = Some((Instant::now(), st.clone()));
        st
    }

    fn ec_fan_percents(&self, c: &Controller<TuxedoIo>) -> Vec<u8> {
        let mut g = self.ec_fans.lock().unwrap();
        if let Some((at, v)) = g.as_ref() {
            if at.elapsed() < EC_FAN_TTL {
                return v.clone();
            }
        }
        let v: Vec<u8> = (0..2).filter_map(|i| c.hw.fan_percent(i)).collect();
        *g = Some((Instant::now(), v.clone()));
        v
    }

    fn status(&self) -> Status {
        let mut st = self.base_status();
        st.control_temp = self.temp();
        st.power_profiles = self.power.profiles();
        st.power_profile = self.power.get();
        st.warnings = self.warnings.lock().unwrap().clone();
        if let Some(info) = self.fan_info.lock().unwrap().clone() {
            st.fan_control = true;
            st.fan_profiles = info.names;
            st.fan_profile = Some(info.active);
            st.warnings.extend(info.warnings);
            if st.fans.is_empty() {
                // No hwmon fan driver: report the commanded duty under manual
                // control, else a cached EC readback (skipped while the hardware
                // is busy, rather than making the client wait).
                let pcts: Vec<u8> = match info.commanded {
                    Some(p) => vec![p, p],
                    None => match self.ctl.try_lock() {
                        Ok(g) => g.as_ref().map(|c| self.ec_fan_percents(c)).unwrap_or_default(),
                        Err(_) => vec![],
                    },
                };
                for (i, p) in pcts.into_iter().enumerate() {
                    st.fans.push(Fan { label: format!("Fan {}", i + 1), rpm: None, percent: Some(p) });
                }
            }
        }
        if self.applying.load(std::sync::atomic::Ordering::Relaxed) {
            st.warnings.push("applying the saved fan profile...".into());
        }
        st
    }

    fn handle(&self, req: Request) -> Response {
        let result = match req {
            Request::Status => Ok(()),
            Request::SetFanProfile { name } => {
                let temp = self.temp();
                let now = self.now_s();
                self.with_ctl(|c| c.set_profile(&name, temp, now))
                    .unwrap_or_else(|| Err("fan control unavailable (is the tuxedo_io module loaded?)".into()))
            }
            Request::SetPowerProfile { name } => self.power.set(&name),
        };
        match result {
            Ok(()) => {
                *self.ec_fans.lock().unwrap() = None;
                *self.cache.lock().unwrap() = None;
                Response { error: None, status: Some(self.status()) }
            }
            Err(e) => Response { error: Some(e), status: None },
        }
    }
}

fn serve(sh: Arc<Shared>, mut s: UnixStream) {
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
        Err(e) => (Response { error: Some(format!("bad request: {e}")), status: None }, false),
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

/// Total time this boot has spent suspended.
fn suspended_secs() -> f64 {
    clock(libc::CLOCK_BOOTTIME) - clock(libc::CLOCK_MONOTONIC)
}

fn secure_socket(socket: &Path) {
    use nix::unistd::{chown, Group};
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

pub fn run(socket: &Path, profiles_file: &Path, state_path: &Path) -> std::io::Result<()> {
    let (profiles, mut warnings) = load_profiles(profiles_file);
    let ctl = match TuxedoIo::open() {
        Ok(hw) => {
            // Start from a known state: EC in charge.
            let _ = hw.auto();
            Some(Controller::new(hw, profiles, std::mem::take(&mut warnings)))
        }
        Err(e) => {
            warnings.push(format!("fan control disabled: {e}"));
            None
        }
    };
    let power = Power::detect();
    eprintln!("mechctl: power backend {}, fan control {}", power.backend(), if ctl.is_some() { "available" } else { "unavailable" });
    let sh = Arc::new(Shared {
        ctl: Mutex::new(ctl),
        power,
        start: Instant::now(),
        warnings: Mutex::new(warnings),
        state_path: state_path.to_path_buf(),
        probe: Mutex::new(TempProbe::new(Path::new(SYS))),
        cache: Mutex::new(None),
        ec_fans: Mutex::new(None),
        fan_info: Mutex::new(None),
        applying: std::sync::atomic::AtomicBool::new(false),
    });
    sh.with_ctl(|_| ());

    // Shut down cleanly: fans back to the EC.
    {
        let sh = sh.clone();
        let sock = socket.to_path_buf();
        std::thread::spawn(move || {
            let mut sigs = signal_hook::iterator::Signals::new([signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT]).unwrap();
            if sigs.forever().next().is_some() {
                sh.with_ctl(|c| c.shutdown());
                let _ = std::fs::remove_file(&sock);
                eprintln!("mechctl: stopped, fans returned to EC control");
                std::process::exit(0);
            }
        });
    }

    // Control loop; also feeds the systemd watchdog so a hang gets us killed and
    // the unit's ExecStopPost returns the fans to the EC. It only reads cheap
    // hwmon temperatures and writes the EC when the target speed changes.
    {
        let sh = sh.clone();
        std::thread::spawn(move || {
            let mut slept = suspended_secs();
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let temp = sh.temp();
                let now = sh.now_s();
                // CLOCK_BOOTTIME keeps running in suspend and CLOCK_MONOTONIC does
                // not, so their difference growing means we just woke up.
                let s = suspended_secs();
                let woke = s > slept + 3.0;
                slept = s;
                sh.with_ctl(|c| {
                    if woke {
                        eprintln!("mechctl: resume detected, re-arming fan control");
                        c.resumed();
                    }
                    c.tick(temp, now);
                });
                notify("WATCHDOG=1");
            }
        });
    }

    let _ = std::fs::remove_file(socket);
    let l = UnixListener::bind(socket)?;
    secure_socket(socket);
    notify("READY=1");
    eprintln!("mechctl: listening on {}", socket.display());
    // Restore what the user last chose, in the background: applying a manual fan
    // profile takes ~13 s and the socket should be up meanwhile.
    {
        let sh = sh.clone();
        let state_path = state_path.to_path_buf();
        std::thread::spawn(move || {
            let Some(saved) = std::fs::read_to_string(&state_path).ok().and_then(|t| serde_json::from_str::<Saved>(&t).ok()) else { return };
            if let Some(p) = saved.power_profile {
                if let Err(e) = sh.power.set(&p) {
                    sh.warnings.lock().unwrap().push(format!("could not restore power profile: {e}"));
                }
            }
            if let Some(f) = saved.fan_profile {
                sh.applying.store(true, std::sync::atomic::Ordering::Relaxed);
                let temp = sh.temp();
                let now = sh.now_s();
                sh.with_ctl(|c| {
                    if let Err(e) = c.set_profile(&f, temp, now) {
                        c.warnings.push(format!("could not restore fan profile '{f}': {e}"));
                    }
                });
                sh.applying.store(false, std::sync::atomic::Ordering::Relaxed);
            }
        });
    }

    for c in l.incoming().flatten() {
        let sh = sh.clone();
        std::thread::spawn(move || serve(sh, c));
    }
    Ok(())
}
