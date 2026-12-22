//! Always on top, on every desktop.
//!
//! On X11 a program can ask to stay above other windows. On Wayland it cannot: the compositor alone
//! decides, and there is no request for it, on GNOME, KDE, sway or any other. Every Wayland desktop
//! also runs X11 programs through XWayland, where the request works. So while "Always on top" is on,
//! mechgui restarts itself as an X11 program (picked by hiding `WAYLAND_DISPLAY` from the toolkit),
//! and when it is off it goes back to native Wayland. If a desktop has no XWayland, the setting is
//! not offered rather than offered and ignored.

use std::os::unix::process::CommandExt;
use std::process::Command;

/// Set on the copy of mechgui that runs as an X11 program on a Wayland desktop.
const FORCED: &str = "MECHGUI_X11";
/// Where `WAYLAND_DISPLAY` went while the toolkit was kept from seeing it.
const SAVED_WAYLAND: &str = "MECHGUI_WAYLAND_DISPLAY";

fn set(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// Running as an X11 program on purpose, on a Wayland desktop.
pub fn forced_x11() -> bool {
    set(FORCED).is_some()
}

/// The desktop session is Wayland (whether or not this copy is using it).
fn wayland_session() -> bool {
    set("WAYLAND_DISPLAY").is_some() || set(SAVED_WAYLAND).is_some()
}

/// Whether "Always on top" can work here: always on an X11 session, and on Wayland only with XWayland.
pub fn can_pin() -> bool {
    !wayland_session() || set("DISPLAY").is_some()
}

/// Which backend `on_top` calls for: true for X11-on-Wayland, false for the session's own.
fn wants_x11(on_top: bool) -> bool {
    on_top && wayland_session() && set("DISPLAY").is_some()
}

/// True if turning the setting to `on_top` needs a restart of the program. Only turning it on does: turning it
/// off keeps the X11 copy running (just no longer on top) until the next start, because a restart would put the
/// window back at the compositor's choice of position.
pub fn needs_restart(on_top: bool) -> bool {
    wants_x11(on_top) && !forced_x11()
}

/// Replace this process with a copy that runs as an X11 program. Only returns on failure.
fn exec_x11(args: &[String]) -> std::io::Error {
    let mut c = Command::new(program_path());
    c.args(args);
    if let Some(w) = set("WAYLAND_DISPLAY") {
        c.env(SAVED_WAYLAND, w);
    }
    c.env(FORCED, "1").env_remove("WAYLAND_DISPLAY");
    c.exec()
}

/// Called first thing in `main`: switch to the backend the saved setting asks for.
pub fn apply_at_startup(on_top: bool) {
    if needs_restart(on_top) {
        let args: Vec<String> = std::env::args().skip(1).collect();
        eprintln!("mechgui: restarting for always-on-top: {}", exec_x11(&args));
    }
}

/// The setting changed while running: restart (keeping the window the user is looking at) if the
/// backend has to change. Returns only if no restart was needed or exec failed.
pub fn restart_for(on_top: bool, show_window: bool, extra: &[&str]) {
    if !needs_restart(on_top) {
        return;
    }
    free_instance_socket();
    let args = restart_args(show_window, extra);
    eprintln!("mechgui: restarting for always-on-top: {}", exec_x11(&args));
}

/// Where this program is on disk. A file that was replaced while running shows up as `... (deleted)`; that suffix
/// is dropped, so the path names the new file.
pub fn program_path() -> std::path::PathBuf {
    let p = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("/usr/local/bin/mechgui"));
    let s = p.to_string_lossy();
    std::path::PathBuf::from(s.strip_suffix(" (deleted)").unwrap_or(&s).to_string())
}

/// The new copy must be able to take over the one-instance socket.
fn free_instance_socket() {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        let _ = std::fs::remove_file(std::path::Path::new(&dir).join("mechgui.sock"));
    }
}

/// The arguments this program was started with, minus the ones a restart replaces: `--tray` goes when a window is
/// open (the restarted copy shows it), and the page and mini flags are given again in `extra`.
fn restart_args(show_window: bool, extra: &[&str]) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--tray" if show_window => {}
            "--mini" | "--goto-delay" | "--goto" => {
                if a != "--mini" {
                    it.next();
                }
            }
            _ => args.push(a),
        }
    }
    args.extend(extra.iter().map(|s| s.to_string()));
    args
}

/// Start the program again from its (possibly just updated) file, same environment. Only returns on failure.
pub fn restart_same(show_window: bool, extra: &[&str]) {
    free_instance_socket();
    let args = restart_args(show_window, extra);
    eprintln!("mechgui: restarting: {}", Command::new(program_path()).args(&args).exec());
}

/// A helper program (browser, polkit, notifications) belongs to the real desktop, not to our X11 detour.
pub fn host_command(program: &str) -> Command {
    let mut c = Command::new(program);
    if let Some(w) = set(SAVED_WAYLAND) {
        c.env("WAYLAND_DISPLAY", w).env_remove(SAVED_WAYLAND).env_remove(FORCED);
    }
    c
}

/// Whether the program can place its own window. Wayland gives it no say and no way to ask where the window
/// is (GNOME centers new windows); as an X11 program it can do both.
pub fn can_place_windows() -> bool {
    forced_x11() || !wayland_session()
}
