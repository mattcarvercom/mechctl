use clap::{Parser, Subcommand};
use mech_core::{Request, SOCKET_PATH, query_daemon, read_status, status_any};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(version, about = "Mechrevo (Uniwill) laptop control")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print fans, temperatures and battery.
    Status {
        /// Read sysfs directly instead of asking the daemon.
        #[arg(long)]
        direct: bool,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = SOCKET_PATH)]
        socket: PathBuf,
    },
    /// Run the daemon (read-only API for now).
    Daemon {
        #[arg(long, default_value = SOCKET_PATH)]
        socket: PathBuf,
    },
}

fn serve(mut s: UnixStream) {
    let mut line = String::new();
    if BufReader::new(&s).read_line(&mut line).is_err() {
        return;
    }
    let reply = match serde_json::from_str::<Request>(&line) {
        Ok(Request::Status) => serde_json::to_string(&read_status(Path::new("/sys"))).unwrap(),
        Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
    };
    let _ = writeln!(s, "{reply}");
}

fn daemon(socket: &Path) -> std::io::Result<()> {
    let _ = std::fs::remove_file(socket);
    let l = UnixListener::bind(socket)?;
    // The API is read-only, so any local user may query it.
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o666))?;
    eprintln!("mechctl: listening on {}", socket.display());
    for c in l.incoming().flatten() {
        std::thread::spawn(move || serve(c));
    }
    Ok(())
}

fn main() -> std::io::Result<()> {
    match Cli::parse().cmd {
        Cmd::Daemon { socket } => daemon(&socket),
        Cmd::Status { direct, json, socket } => {
            let st = if direct { read_status(Path::new("/sys")) } else { query_daemon(&socket).or_else(|e| {
                eprintln!("mechctl: daemon not reachable ({e}); reading sysfs directly");
                Ok::<_, std::io::Error>(status_any(&socket))
            })? };
            if json {
                println!("{}", serde_json::to_string_pretty(&st).unwrap());
                return Ok(());
            }
            if st.fans.is_empty() {
                println!("fans: none exposed (load uniwill-laptop to read them)");
            }
            for f in &st.fans {
                let pwm = f.pwm.map(|p| format!("  pwm {p}")).unwrap_or_default();
                println!("fan  {:<10} {:>5} RPM{pwm}", f.label, f.rpm);
            }
            for t in &st.temps {
                println!("temp {:<8} {:<10} {:>5.1} C", t.source, t.label, t.celsius);
            }
            if let Some(b) = st.battery {
                println!("batt {}%  {}", b.percent, b.status);
            }
            Ok(())
        }
    }
}
