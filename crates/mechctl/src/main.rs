mod charge;
mod daemon;
mod ec;
mod fan;
mod power;
mod selfupdate;

use clap::{Parser, Subcommand};
use mech_core::{Request, SOCKET_PATH, Status, read_status, set_profile, status_any};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(version = mech_core::VERSION, about = "MechRevo Control (Mechanical Revolution Control): power, fan and battery-charge control for Mechrevo (Uniwill EC) laptops")]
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
    /// Show or set the fan profile (Auto = the EC's own control, Max = both fans at 100 %).
    Fan { name: Option<String> },
    /// Show or set the power profile (power-saver, balanced, performance).
    Power { name: Option<String> },
    /// Show or set the battery charge limit: a percentage (60-100), or `off`.
    Charge { value: Option<String> },
    /// Emergency: give the fans back to the EC right now (needs root, no daemon).
    FanAuto,
    /// Release the charge-limit hold on the EC right now (needs root, no daemon).
    /// Run by the unit's ExecStopPost and the suspend hook.
    ChargeRestore,
    /// Install a downloaded release (root; the window runs this through pkexec). The file is copied somewhere only
    /// root can reach and installed only if its SHA-256 is the one given.
    SelfUpdate {
        #[arg(long, value_enum)]
        kind: selfupdate::Kind,
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        sha256: String,
    },
    /// Run the daemon (root).
    Daemon {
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
    if let Some(c) = &st.charge {
        println!(
            "charge limit  {} at {}%{}",
            if c.enabled { "on" } else { "off" },
            c.limit,
            if c.holding { "  (holding)" } else { "" }
        );
    }
    match &st.fan_profile {
        Some(p) => println!("fan profile   {p}   (available: {})", st.fan_profiles.join(", ")),
        None => println!("fan profile   unavailable"),
    }
    match &st.power_profile {
        Some(p) => println!("power profile {p}   (available: {})", st.power_profiles.join(", ")),
        None => println!("power profile unavailable"),
    }
    for w in &st.warnings {
        println!("WARNING: {w}");
    }
}

fn run() -> Result<(), String> {
    let cli = Cli::parse();
    let sock = cli.socket.as_path();
    match cli.cmd {
        Cmd::SelfUpdate { kind, file, sha256 } => selfupdate::run_update(kind, &file, &sha256).map(|()| println!("mechctl: installed")),
        Cmd::Daemon { state } => daemon::run(sock, &state).map_err(|e| e.to_string()),
        Cmd::FanAuto => {
            fan::set_full(&ec::AcpiCall::default(), false).map_err(|e| e.to_string())?;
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
        Cmd::ChargeRestore => {
            let ec = ec::AcpiCall::default();
            charge::Guard::new(Some(charge::EXPECT_BIOS), Default::default()).release(&ec)?;
            println!("charge gate released (if it was held)");
            Ok(())
        }
        Cmd::Charge { value } => charge_cmd(sock, value),
        Cmd::Fan { name } => profile_cmd(
            sock,
            name,
            |n| Request::SetFanProfile { name: n },
            |s| (&s.fan_profile, &s.fan_profiles),
        ),
        Cmd::Power { name } => profile_cmd(
            sock,
            name,
            |n| Request::SetPowerProfile { name: n },
            |s| (&s.power_profile, &s.power_profiles),
        ),
    }
}

fn charge_cmd(sock: &Path, value: Option<String>) -> Result<(), String> {
    let cur = mech_core::query_daemon(sock)
        .map_err(|e| format!("daemon not reachable: {e}"))?
        .charge;
    let st = match value.as_deref() {
        None => cur,
        Some(v) => {
            let limit = cur.as_ref().map(|c| c.limit).unwrap_or(80);
            let req = match v {
                "off" => Request::SetChargeLimit { enabled: false, limit },
                n => Request::SetChargeLimit {
                    enabled: true,
                    limit: n
                        .trim_end_matches('%')
                        .parse()
                        .map_err(|_| format!("'{v}' is not a percentage or 'off'"))?,
                },
            };
            set_profile(sock, req)?.charge
        }
    };
    match st {
        None => println!("charge limit unavailable"),
        Some(c) => println!(
            "{}  limit {}%{}{}",
            if c.enabled { "on" } else { "off" },
            c.limit,
            if c.holding { "  (holding)" } else { "" },
            c.note.map(|n| format!("  [{n}]")).unwrap_or_default()
        ),
    }
    Ok(())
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
