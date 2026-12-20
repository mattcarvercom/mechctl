mod controller;
mod daemon;
mod power;
mod tuxedo;

use clap::{Parser, Subcommand};
use controller::FanHw;
use mech_core::{Request, SOCKET_PATH, Status, read_status, set_profile, status_any};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(version, about = "Mechrevo (Uniwill) laptop control")]
struct Cli {
    /// Daemon socket.
    #[arg(long, global = true, default_value = SOCKET_PATH)]
    socket: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print fans, temperatures, profiles and battery.
    Status {
        /// Read sysfs directly instead of asking the daemon.
        #[arg(long)]
        direct: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show or set the fan profile (e.g. Auto, Silent, Balanced, Performance, Max).
    Fan { name: Option<String> },
    /// Show or set the power profile (power-saver, balanced, performance).
    Power { name: Option<String> },
    /// Emergency: give the fans back to the EC right now (needs root, no daemon).
    FanAuto,
    /// Run the daemon (root).
    Daemon {
        #[arg(long, default_value = daemon::PROFILES_FILE)]
        profiles: PathBuf,
        #[arg(long, default_value = daemon::STATE_FILE)]
        state: PathBuf,
    },
}

fn print_status(st: &Status) {
    if st.fans.is_empty() {
        println!("fans: not readable");
    }
    for f in &st.fans {
        let rpm = f.rpm.map(|r| format!("{r:>5} RPM")).unwrap_or_default();
        let pct = f.percent.map(|p| format!("{p:>3} %")).unwrap_or_default();
        println!("fan  {:<10} {rpm} {pct}", f.label);
    }
    for t in &st.temps {
        println!("temp {:<8} {:<10} {:>5.1} C", t.source, t.label, t.celsius);
    }
    if let Some(b) = &st.battery {
        println!("batt {}%  {}", b.percent, b.status);
    }
    match &st.fan_profile {
        Some(p) => println!("fan profile   {p}   (available: {})", st.fan_profiles.join(", ")),
        None => println!("fan profile   unavailable"),
    }
    match &st.power_profile {
        Some(p) => println!("power profile {p}   (available: {})", st.power_profiles.join(", ")),
        None => println!("power profile unavailable"),
    }
    if let Some(t) = st.control_temp {
        println!("control temp  {t:.0} C");
    }
    for w in &st.warnings {
        println!("WARNING: {w}");
    }
}

fn run() -> Result<(), String> {
    let cli = Cli::parse();
    let sock = cli.socket.as_path();
    match cli.cmd {
        Cmd::Daemon { profiles, state } => daemon::run(sock, &profiles, &state).map_err(|e| e.to_string()),
        Cmd::FanAuto => {
            let io = tuxedo::TuxedoIo::open().map_err(|e| format!("{}: {e}", tuxedo::DEVICE))?;
            io.auto().map_err(|e| e.to_string())?;
            println!("fans returned to EC control");
            Ok(())
        }
        Cmd::Status { direct, json } => {
            let st = if direct { read_status(Path::new("/sys")) } else { status_any(sock) };
            if json {
                println!("{}", serde_json::to_string_pretty(&st).unwrap());
            } else {
                print_status(&st);
            }
            Ok(())
        }
        Cmd::Fan { name } => profile_cmd(sock, name, |n| Request::SetFanProfile { name: n }, |s| (&s.fan_profile, &s.fan_profiles)),
        Cmd::Power { name } => profile_cmd(sock, name, |n| Request::SetPowerProfile { name: n }, |s| (&s.power_profile, &s.power_profiles)),
    }
}

fn profile_cmd(
    sock: &Path,
    name: Option<String>,
    req: impl Fn(String) -> Request,
    pick: impl Fn(&Status) -> (&Option<String>, &Vec<String>),
) -> Result<(), String> {
    let st = match name {
        Some(n) => set_profile(sock, req(n))?,
        None => mech_core::query_daemon(sock).map_err(|e| format!("daemon not reachable: {e}"))?,
    };
    let (cur, all) = pick(&st);
    println!("{}   (available: {})", cur.as_deref().unwrap_or("unavailable"), all.join(", "));
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("mechctl: {e}");
        std::process::exit(1);
    }
}
