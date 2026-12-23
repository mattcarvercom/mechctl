//! mechgui: tray icon (right-click to pick power/fan profiles) plus a window.

#[macro_use]
mod i18n;
mod backend;
mod health;
mod icon;
mod notify;
mod settings;
mod update;

use health::{Fix, Setup};
use iced::futures::channel::{mpsc, oneshot};
use iced::futures::{SinkExt, StreamExt};
use iced::widget::{Column, button, canvas, column, container, progress_bar, row, scrollable, text};
use iced::{Alignment, Border, Color, Element, Font, Length, Rectangle, Renderer, Subscription, Task, Theme, font, mouse};
use iced::{Pixels, Point, window};
use ksni::blocking::{Handle, TrayMethods};
use mech_core::{Request, SOCKET_PATH, Status, set_profile, status_any};
use settings::{CHART_RANGES, Settings, UpdateCheck};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

// ---- look ------------------------------------------------------------------
// Dark surfaces with one indigo accent and tight 4 px corners, after
// mechrevo.com (accent #5e5ae4, Manrope type).

const BG: Color = Color::from_rgb(0.055, 0.059, 0.078);
const CARD: Color = Color::from_rgb(0.082, 0.090, 0.125);
const CARD_HI: Color = Color::from_rgb(0.118, 0.129, 0.176);
const LINE: Color = Color::from_rgb(0.145, 0.157, 0.224);
const TEXT: Color = Color::from_rgb(0.914, 0.914, 0.945);
const MUTED: Color = Color::from_rgb(0.545, 0.557, 0.647);
const ACCENT: Color = Color::from_rgb(0.369, 0.353, 0.894); // #5e5ae4
const ACCENT_HI: Color = Color::from_rgb(0.51, 0.49, 0.96);
const GOOD: Color = Color::from_rgb(0.18, 0.62, 0.42);
const WARM: Color = Color::from_rgb(0.88, 0.325, 0.239);
/// Chart line and gauge colors of the three temperatures.
const T_CPU: Color = WARM;
const T_IGPU: Color = Color::from_rgb(0.22, 0.74, 0.80);
const T_SSD: Color = Color::from_rgb(0.93, 0.76, 0.28);
const RADIUS: f32 = 4.0;

const MANROPE: Font = Font::with_name("Manrope");
const BOLD: Font = Font {
    weight: font::Weight::Bold,
    ..MANROPE
};
const SEMI: Font = Font {
    weight: font::Weight::Semibold,
    ..MANROPE
};

fn app_theme() -> Theme {
    Theme::custom(
        "MechRevo Control".to_string(),
        iced::theme::Palette {
            background: BG,
            text: TEXT,
            primary: ACCENT,
            success: GOOD,
            warning: Color::from_rgb(0.9, 0.64, 0.24),
            danger: WARM,
        },
    )
}

fn card_style(_: &Theme) -> container::Style {
    container::Style {
        background: Some(CARD.into()),
        border: Border {
            color: LINE,
            width: 1.0,
            radius: RADIUS.into(),
        },
        text_color: Some(TEXT),
        ..Default::default()
    }
}

fn root_style(_: &Theme) -> container::Style {
    container::Style {
        background: Some(BG.into()),
        text_color: Some(TEXT),
        ..Default::default()
    }
}

/// The frameless mini window: the page background with a hairline edge so it reads against whatever is behind it.
fn mini_style(_: &Theme) -> container::Style {
    container::Style {
        background: Some(BG.into()),
        text_color: Some(TEXT),
        border: Border {
            color: LINE,
            width: 1.0,
            radius: RADIUS.into(),
        },
        ..Default::default()
    }
}

fn seg_style(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let (bg, fg, edge) = match (selected, status) {
            (true, button::Status::Hovered) => (ACCENT_HI, Color::WHITE, ACCENT_HI),
            (true, _) => (ACCENT, Color::WHITE, ACCENT),
            (false, button::Status::Hovered) => (CARD_HI, TEXT, ACCENT),
            (false, button::Status::Disabled) => (CARD, MUTED, LINE),
            (false, _) => (CARD, TEXT, LINE),
        };
        button::Style {
            background: Some(bg.into()),
            text_color: fg,
            border: Border {
                color: edge,
                width: 1.0,
                radius: RADIUS.into(),
            },
            ..Default::default()
        }
    }
}

fn bar_style(color: Color) -> impl Fn(&Theme) -> progress_bar::Style {
    move |_| progress_bar::Style {
        background: CARD_HI.into(),
        bar: color.into(),
        border: Border {
            radius: 2.0.into(),
            ..Default::default()
        },
    }
}

// ---- events from the tray thread -------------------------------------------

#[derive(Debug, Clone)]
enum Event {
    Open,
    /// Tray click: show the window, or hide it if it is showing.
    Toggle,
    Settings,
    Quit,
    About,
    /// A tray action finished (Ok) or failed (Err).
    Done(Result<(), String>),
}

/// Display name. The repository, binaries and unit names stay `mechctl` / `mechgui`.
const APP_NAME: &str = "MechRevo Control";
/// Window app id: must match packaging/mechgui.desktop (file name and StartupWMClass).
const APP_ID: &str = "mechgui";
const APP_EXPANDED: &str = "Mechanical Revolution Control";
const GITHUB_URL: &str = "https://github.com/mattcarvercom";
const VERSION: &str = mech_core::VERSION;

static EVENTS_RX: Mutex<Option<mpsc::UnboundedReceiver<Event>>> = Mutex::new(None);
static EVENTS_TX: OnceLock<mpsc::UnboundedSender<Event>> = OnceLock::new();

fn send(e: Event) {
    if let Some(tx) = EVENTS_TX.get() {
        let _ = tx.unbounded_send(e);
    }
}

/// `None` = off; otherwise on at that percentage.
fn charge_req(limit: Option<u8>, st: &Status) -> Request {
    let keep = st.charge.as_ref().map(|c| c.limit).unwrap_or(80);
    match limit {
        None => Request::SetChargeLimit {
            enabled: false,
            limit: keep,
        },
        Some(l) => Request::SetChargeLimit { enabled: true, limit: l },
    }
}

const CHARGE_CHOICES: [Option<u8>; 5] = [None, Some(60), Some(70), Some(80), Some(90)];

fn charge_label(l: Option<u8>) -> String {
    l.map(|v| format!("{v}%")).unwrap_or_else(|| t!("Off"))
}

/// One entry of the language menu.
#[derive(Clone, PartialEq)]
struct LangChoice {
    code: &'static str,
    name: String,
}

impl std::fmt::Display for LangChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

fn pretty_power(n: &str) -> String {
    match n {
        "power-saver" => t!("Power saver"),
        "balanced" => t!("Balanced"),
        "performance" => t!("Performance"),
        o => i18n::tr(o),
    }
}

/// Run blocking work off the UI thread.
fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Task<T> {
    Task::future(async move {
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.await.expect("worker thread died")
    })
}

// ---- tray ------------------------------------------------------------------

struct MechTray {
    status: Status,
    /// A newer release the user has not dismissed: the icon gets a dot and the menu a line about it.
    update: Option<String>,
}

fn rpm_line(st: &Status) -> String {
    let r: Vec<String> = st.fans.iter().filter_map(|f| f.rpm).map(|r| r.to_string()).collect();
    if r.is_empty() {
        t!("RPM n/a")
    } else {
        format!("{} RPM", r.join(" / "))
    }
}

fn summary(st: &Status) -> String {
    let power = st.power_profile.as_deref().map(pretty_power).unwrap_or_else(|| "?".into());
    let chg = match st.charge.as_ref().filter(|c| c.supported) {
        Some(c) if c.enabled => format!(" · {}", t!("Limit {limit}%", limit = c.limit)),
        _ => String::new(),
    };
    t!(
        "{power} · Fan {fan} · {rpm}{limit}",
        power = power,
        fan = st.fan_profile.as_deref().map_or("?".to_string(), i18n::tr),
        rpm = rpm_line(st),
        limit = chg
    )
}

/// Apply a profile from a tray click without blocking the tray's thread.
fn tray_apply(req: Request) {
    std::thread::spawn(move || {
        let r = set_profile(Path::new(SOCKET_PATH), req).map(|_| ());
        send(Event::Done(r));
    });
}

impl ksni::Tray for MechTray {
    fn id(&self) -> String {
        "mechgui".into()
    }
    fn title(&self) -> String {
        APP_NAME.into()
    }
    fn icon_name(&self) -> String {
        String::new()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let letter = icon::fan_letter(self.status.fan_profile.as_deref());
        let power = self.status.power_profile.as_deref();
        let (bg, level) = (icon::power_color(power), icon::power_level(power));
        [22u32, 32, 48, 64]
            .iter()
            .map(|&s| {
                let mut data = icon::render(s, letter, bg, level);
                if self.update.is_some() {
                    icon::badge(s, &mut data);
                }
                ksni::Icon {
                    width: s as i32,
                    height: s as i32,
                    data,
                }
            })
            .collect()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: APP_NAME.into(),
            description: match &self.update {
                Some(v) => format!("{}\n{}", summary(&self.status), t!("mechctl {v} is available", v = v)),
                None => summary(&self.status),
            },
            icon_name: String::new(),
            icon_pixmap: vec![],
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        send(Event::Toggle);
    }
    /// Middle click. GNOME's AppIndicator extension never calls `Activate` on a single left click (it opens the menu),
    /// so this is the one-click way to show or hide the window there.
    fn secondary_activate(&mut self, _x: i32, _y: i32) {
        send(Event::Toggle);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let st = &self.status;
        let mut v: Vec<ksni::MenuItem<Self>> = vec![
            StandardItem {
                label: summary(st),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
        ];
        if let Some(ver) = &self.update {
            v.insert(
                0,
                StandardItem {
                    label: t!("Update available: {v}. Open to install", v = ver),
                    activate: Box::new(|_| send(Event::Open)),
                    ..Default::default()
                }
                .into(),
            );
            v.insert(1, MenuItem::Separator);
        }
        if st.version.is_none() {
            // no daemon: the window explains why and can fix it
            v.push(
                StandardItem {
                    label: t!("Background service not running: open to set up"),
                    activate: Box::new(|_| send(Event::Open)),
                    ..Default::default()
                }
                .into(),
            );
            v.push(MenuItem::Separator);
        }
        let radio =
            |label: &str, names: Vec<String>, current: Option<String>, mk: fn(String) -> Request, pretty: bool| -> ksni::MenuItem<Self> {
                let selected = current.as_ref().and_then(|c| names.iter().position(|n| n == c)).unwrap_or(0);
                let opts: Vec<RadioItem> = names
                    .iter()
                    .map(|n| RadioItem {
                        label: if pretty { pretty_power(n) } else { i18n::tr(n) },
                        ..Default::default()
                    })
                    .collect();
                let n2 = names.clone();
                SubMenu {
                    label: label.into(),
                    submenu: vec![
                        RadioGroup {
                            selected,
                            select: Box::new(move |_: &mut Self, i| {
                                if let Some(n) = n2.get(i).cloned() {
                                    tray_apply(mk(n));
                                }
                            }),
                            options: opts,
                        }
                        .into(),
                    ],
                    ..Default::default()
                }
                .into()
            };
        if !st.power_profiles.is_empty() {
            v.push(radio(
                &t!("Power profile"),
                st.power_profiles.clone(),
                st.power_profile.clone(),
                |name| Request::SetPowerProfile { name },
                true,
            ));
        }
        if !st.fan_profiles.is_empty() {
            v.push(radio(
                &t!("Fan profile"),
                st.fan_profiles.clone(),
                st.fan_profile.clone(),
                |name| Request::SetFanProfile { name },
                false,
            ));
        }
        if let Some(c) = st.charge.as_ref().filter(|c| c.supported) {
            let current = if c.enabled { Some(c.limit) } else { None };
            let selected = CHARGE_CHOICES.iter().position(|x| *x == current).unwrap_or(0);
            let keep = c.limit;
            v.push(
                SubMenu {
                    label: t!("Battery charge limit"),
                    submenu: vec![
                        RadioGroup {
                            selected,
                            select: Box::new(move |_: &mut Self, i| {
                                let req = match CHARGE_CHOICES.get(i).copied().flatten() {
                                    None => Request::SetChargeLimit {
                                        enabled: false,
                                        limit: keep,
                                    },
                                    Some(l) => Request::SetChargeLimit { enabled: true, limit: l },
                                };
                                tray_apply(req);
                            }),
                            options: CHARGE_CHOICES
                                .iter()
                                .map(|l| RadioItem {
                                    label: charge_label(*l),
                                    ..Default::default()
                                })
                                .collect(),
                        }
                        .into(),
                    ],
                    ..Default::default()
                }
                .into(),
            );
        }
        v.push(MenuItem::Separator);
        v.push(
            StandardItem {
                label: t!("Show window"),
                activate: Box::new(|_| send(Event::Open)),
                ..Default::default()
            }
            .into(),
        );
        v.push(
            StandardItem {
                label: t!("Settings"),
                activate: Box::new(|_| send(Event::Settings)),
                ..Default::default()
            }
            .into(),
        );
        v.push(
            StandardItem {
                label: t!("About"),
                activate: Box::new(|_| send(Event::About)),
                ..Default::default()
            }
            .into(),
        );
        v.push(
            StandardItem {
                label: t!("Quit"),
                activate: Box::new(|_| send(Event::Quit)),
                ..Default::default()
            }
            .into(),
        );
        v
    }
}

// ---- app -------------------------------------------------------------------

/// How much history the chart keeps and shows.
const HISTORY_SECS: f32 = 900.0;

#[derive(Clone, Copy)]
struct Sample {
    at: Instant,
    rpm: [Option<u32>; 2],
    /// CPU, GPU, SSD in °C.
    temp: [Option<f32>; 3],
}

struct App {
    status: Status,
    history: VecDeque<Sample>,
    /// Fastest core now and the current top speed, in kHz.
    cpu_khz: Option<(u32, u32)>,
    /// Where the window is, when the program can know (X11 only).
    pos: Option<Point>,
    window: Option<window::Id>,
    busy: bool,
    error: Option<String>,
    tray: Option<Handle<MechTray>>,
    page: Page,
    /// The small always-on-top style window: just the chart and the heat bars.
    mini: bool,
    settings: Settings,
    update: update::State,
    /// What the window can do about an update on this system (None until looked up).
    how: Option<update::Install>,
    progress: Progress,
    /// A command to offer for copying next to `error`, when the window could not run it itself.
    error_cmd: Option<String>,
    /// The service's last log lines, shown while it is in the failed state.
    journal: Option<String>,
    /// The tray hid the window: closing it must not quit the app.
    hide_next: bool,
    /// Why the daemon is not answering (or `Ready`). Only probed while it is not healthy.
    setup: Setup,
    /// This laptop's board name when it is not the tested one.
    untested: Option<String>,
    probing: bool,
    fixing: bool,
    /// Is the tray started at login? None: no unit to toggle.
    login: Option<bool>,
    /// `--demo-setup`: pin the setup state for screenshots, probing nothing.
    demo: Option<Setup>,
    /// The window size last asked for.
    size: iced::Size,
    /// Whether the open window was sized with room for the update card.
    reserved_update: bool,
    /// One per temperature in `TEMPS`: decides when a reading is worth a notification.
    heat: [notify::HeatWatch; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Main,
    About,
    Settings,
}

/// How far "Install update" has got.
#[derive(Debug, Clone, PartialEq)]
enum Progress {
    Idle,
    Downloading {
        got: u64,
        total: u64,
    },
    /// Past the checksum: the password dialog, then the installer.
    Installing,
    /// Installed; the version.
    Done(String),
    Failed(String),
}

#[derive(Debug, Clone)]
enum Message {
    Tick,
    Got(Box<Status>),
    SetFan(String),
    SetPower(String),
    SetCharge(Option<u8>),
    Applied(Result<Box<Status>, String>),
    Tray(Event),
    Opened(window::Id),
    /// What `health::probe` found out about a daemon that is not answering.
    Probed(Box<(Setup, Option<String>)>),
    /// The setup card's button.
    Fix(Fix),
    Fixed(Result<(), health::FixError>),
    Recheck,
    LoginState(Option<bool>),
    SetLogin(bool),
    LoginSet(Result<(), String>),
    ShowPage(Page),
    ToggleMini,
    /// Press on the frameless mini window: let the compositor move it.
    DragWindow,
    CloseWindow,
    SetRange(u32),
    SetUpdateCheck(UpdateCheck),
    SetNotifyUpdates(bool),
    SetNotifyTemps(bool),
    /// Raise (+) or lower (-) the alert level of temperature `.0` in `TEMPS` by `.1` degrees.
    NudgeLimit(usize, i32),
    /// A notification was handed to the desktop (or could not be).
    Notified,
    /// Escape: back from About or Settings.
    Escape,
    /// Hourly: check for a release if the chosen interval has passed.
    UpdateTick,
    CheckUpdate,
    UpdateChecked(Result<update::Release, String>),
    InstallDetected(update::Install),
    InstallUpdate,
    InstallProgress(u64, u64),
    Downloaded(Result<update::Verified, String>),
    /// `true` installed, `false` the password dialog was closed.
    Installed(Result<bool, String>),
    RestartNow,
    DismissUpdate,
    SetKeepInTray(bool),
    SetOnTop(bool),
    SetLanguage(String),
    Moved(Point),
    Copy(String),
    OpenLink(&'static str),
    OpenUrl(String),
    Closed(window::Id),
    /// `--screenshot`: capture the window's own pixels and exit.
    Shot(window::Screenshot),
    TakeShot,
}

const WINDOW_W: f32 = 560.0;
const MINI_W: f32 = 440.0;
/// Explanation behind the "?" next to Power, with the live CPU speed.
fn power_tip(cpu_khz: Option<(u32, u32)>) -> String {
    let mut t = t!(
        "How hard the laptop may push. It changes the CPU's preference between speed and saving power and, where the laptop supports it, the power limits the firmware applies.\n\nPower saver: cooler and quieter, with a lower top CPU speed.\nBalanced: the everyday default.\nPerformance: the CPU favors speed and the firmware may allow more sustained power, so more heat and fan noise.\n\nThe wattage limits themselves are set by the BIOS and are not readable here."
    );
    if let Some((cur, max)) = cpu_khz {
        t.push_str("\n\n");
        t.push_str(&t!(
            "Right now: the fastest CPU core runs at {cur} GHz, and the profile allows up to {max} GHz.",
            cur = format!("{:.1}", cur as f32 / 1e6),
            max = format!("{:.1}", max as f32 / 1e6)
        ));
    }
    t
}
/// Content bottom measured at 198, plus the 10 px padding and some slack; the warning line when the service is down needs two more lines.
const MINI_H: f32 = 214.0;
const MINI_WARN: f32 = 40.0;

/// Window height that fits the content of each screen, so a short screen is not a short card in a tall empty window.
/// Measured from captures of each screen (content bottom, logical px) plus 24 px of slack; the content still
/// scrolls if a message ever makes it taller.
/// Room kept under the update card's measured height: when this copy cannot update itself the card carries one more sentence.
const UPDATE_CARD_SLACK: f32 = 20.0;

/// The measured height of a screen in the language in use, or the English one.
fn tuned(key: &str, english: f32) -> f32 {
    i18n::height(key).unwrap_or(english)
}

fn height_for(page: Page, setup: &Setup, untested: bool, update_card: bool, login: bool, log: bool) -> f32 {
    // developer switch: `--shot-pad 240` gives the window room to spare, to measure how tall a screen really is
    let pad: f32 = arg_value("--shot-pad").and_then(|v| v.parse().ok()).unwrap_or(24.0);
    let h = match page {
        Page::About => {
            if matches!(setup, Setup::Ready) {
                tuned("about", 546.0)
            } else {
                tuned("about_warn", 571.0)
            }
        }
        // measured with the "Tray at login" row; it is one line (44 px) tall
        Page::Settings => tuned("settings_login", 758.0) - if login { 0.0 } else { 44.0 },
        Page::Main => match setup {
            Setup::Ready => {
                tuned("main_ready", 718.0)
                    + if untested { tuned("untested_main", 44.0) } else { 0.0 }
                    + if update_card {
                        tuned("update_card", 141.0) + UPDATE_CARD_SLACK
                    } else {
                        0.0
                    }
            }
            Setup::Mismatch(_) => {
                tuned("main_mismatch", 857.0)
                    + if untested { tuned("untested_main", 44.0) } else { 0.0 }
                    + if update_card {
                        tuned("update_card", 141.0) + UPDATE_CARD_SLACK
                    } else {
                        0.0
                    }
            }
            Setup::NotInstalled => tuned("not_installed", 284.0),
            other => {
                let base = match other {
                    Setup::Starting => tuned("starting", 251.0),
                    Setup::NeedsModule => tuned("needs_module", 338.0),
                    Setup::Failed { .. } if log => tuned("failed_log", 439.0),
                    _ => tuned("stopped", 268.0), // stopped, failed without a log
                };
                base + if untested { tuned("untested_setup", 129.0) } else { 0.0 }
            }
        },
    };
    (h + pad).max(260.0)
}

fn window_settings(size: iced::Size, on_top: bool, frameless: bool, pos: Option<Point>) -> window::Settings {
    let icon = window::icon::from_rgba(icon::render_app(64), 64, 64).ok();
    window::Settings {
        icon,
        platform_specific: window::settings::PlatformSpecific {
            // Wayland and X11 shells find the dock icon through the .desktop file of this name
            // (packaging/mechgui.desktop).
            application_id: APP_ID.to_string(),
            ..Default::default()
        },
        size,
        position: pos.map_or(window::Position::Default, window::Position::Specific),
        min_size: Some(iced::Size::new(320.0, 200.0)),
        level: level_for(on_top),
        decorations: !frameless,
        ..Default::default()
    }
}

fn level_for(on_top: bool) -> window::Level {
    if on_top {
        window::Level::AlwaysOnTop
    } else {
        window::Level::Normal
    }
}

/// The temperatures worth showing: name, the hwmon sensors that can provide it (first one present wins), gauge
/// maximum, color. AMD laptops have k10temp and amdgpu; Intel ones have coretemp and, on some chips and kernels, an i915 or xe GPU sensor, so a
/// temperature a laptop does not have is simply not shown.
type Sensor = (&'static str, &'static str);
const TEMPS: [(&str, &[Sensor], f32, Color); 3] = [
    ("CPU", &[("k10temp", "Tctl"), ("coretemp", "Package id 0")], 100.0, T_CPU),
    // AMD, then Intel (i915 has no label file, so its sensor is named temp1; xe calls it pkg); neither exists on every chip
    ("GPU", &[("amdgpu", "edge"), ("i915", "temp1"), ("xe", "pkg")], 100.0, T_IGPU),
    ("SSD", &[("nvme", "Composite")], 85.0, T_SSD),
];

fn temps_now(st: &Status) -> [Option<f32>; 3] {
    TEMPS.map(|(_, sensors, _, _)| {
        sensors
            .iter()
            .find_map(|(src, label)| st.temps.iter().find(|t| t.source == *src && t.label == *label))
            .map(|t| t.celsius)
    })
}

/// The fastest core's current clock and the top speed the kernel allows, in kHz (the Power profile moves the top).
fn cpu_speed() -> Option<(u32, u32)> {
    let base = Path::new("/sys/devices/system/cpu");
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p).ok()?.trim().parse::<u32>().ok();
    let mut cur = 0;
    for e in std::fs::read_dir(base).ok()?.flatten() {
        let n = e.file_name();
        let n = n.to_string_lossy();
        if n.starts_with("cpu") && n[3..].bytes().all(|b| b.is_ascii_digit()) && n.len() > 3 {
            cur = cur.max(read(e.path().join("cpufreq/scaling_cur_freq")).unwrap_or(0));
        }
    }
    let max = read(base.join("cpu0/cpufreq/scaling_max_freq"))?;
    (cur > 0).then_some((cur, max))
}

/// Where the chart history waits across a restart of the program (per login, in memory-backed storage).
fn history_path() -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(|d| std::path::Path::new(&d).join("mechgui-history"))
}

fn unix_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// Written just before the program restarts itself (for example to change always on top).
fn save_history(h: &VecDeque<Sample>) {
    let Some(path) = history_path() else { return };
    let now = Instant::now();
    let mut out = format!("{}\n", unix_secs());
    let opt = |v: Option<String>| v.unwrap_or_else(|| "-".to_string());
    for s in h {
        let age = now.saturating_duration_since(s.at).as_secs_f32();
        out.push_str(&format!(
            "{age:.2} {} {} {} {} {}\n",
            opt(s.rpm[0].map(|v| v.to_string())),
            opt(s.rpm[1].map(|v| v.to_string())),
            opt(s.temp[0].map(|v| format!("{v:.1}"))),
            opt(s.temp[1].map(|v| format!("{v:.1}"))),
            opt(s.temp[2].map(|v| format!("{v:.1}"))),
        ));
    }
    let _ = std::fs::write(path, out);
}

/// The history saved by `save_history`, if it is fresh; the file is consumed so it is only ever used once.
fn load_history() -> VecDeque<Sample> {
    let mut h = VecDeque::new();
    let Some(path) = history_path() else { return h };
    let Ok(text) = std::fs::read_to_string(&path) else { return h };
    let _ = std::fs::remove_file(&path);
    let mut lines = text.lines();
    let Some(saved) = lines.next().and_then(|l| l.parse::<f64>().ok()) else {
        return h;
    };
    let gone = (unix_secs() - saved).max(0.0) as f32;
    let now = Instant::now();
    for l in lines {
        let f: Vec<&str> = l.split(' ').collect();
        if f.len() != 6 {
            continue;
        }
        let Some(age) = f[0].parse::<f32>().ok().map(|a| a + gone) else {
            continue;
        };
        if age > HISTORY_SECS {
            continue;
        }
        let Some(at) = now.checked_sub(Duration::from_secs_f32(age)) else {
            continue;
        };
        let n = |i: usize| f[i].parse::<u32>().ok();
        let t = |i: usize| f[i].parse::<f32>().ok();
        h.push_back(Sample {
            at,
            rpm: [n(1), n(2)],
            temp: [t(3), t(4), t(5)],
        });
    }
    h
}

/// The window position of the last run, if this run can use it.
fn saved_position() -> Option<Point> {
    if !backend::can_place_windows() {
        return None;
    }
    Settings::load().window_pos.map(|(x, y)| Point::new(x, y))
}

/// Download and check a release file on a worker thread, reporting progress as it goes.
fn download_task(release: update::Release, asset: update::Asset) -> Task<Message> {
    Task::stream(iced::stream::channel(
        32,
        async move |mut out: iced::futures::channel::mpsc::Sender<Message>| {
            let (tx, mut rx) = mpsc::unbounded::<Message>();
            std::thread::spawn(move || {
                let progress_tx = tx.clone();
                let mut last = 0u64;
                let result = update::fetch_and_verify(&release, &asset, &mut |got, total| {
                    // a report every 128 KiB is plenty for a progress bar
                    if got - last >= 128 * 1024 || (total > 0 && got == total) {
                        last = got;
                        let _ = progress_tx.unbounded_send(Message::InstallProgress(got, total));
                    }
                });
                let _ = tx.unbounded_send(Message::Downloaded(result));
            });
            while let Some(m) = rx.next().await {
                let done = matches!(m, Message::Downloaded(_));
                let _ = out.send(m).await;
                if done {
                    break;
                }
            }
        },
    ))
}

/// Ask for the password and run `mechctl self-update` as root on the checked download. `Ok(false)`: the dialog was
/// closed or not authorised. The download folder is removed afterwards either way.
fn run_installer(v: &update::Verified, method: update::Method) -> Result<bool, String> {
    let out = backend::host_command("pkexec")
        .arg(update::helper_path())
        .args(["self-update", "--kind", method.arg(), "--file"])
        .arg(&v.file)
        .args(["--sha256", &v.sha256])
        .output();
    let _ = std::fs::remove_dir_all(&v.dir);
    let out = out.map_err(|e| e.to_string())?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(126) | Some(127) => Ok(false),
        _ => {
            let mut text = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if text.is_empty() {
                text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            }
            Err(if text.is_empty() { t!("the installer failed") } else { text })
        }
    }
}

fn boot() -> (App, Task<Message>) {
    // developer switch: `--lang zh-CN` shows that language whatever the settings say (for screenshots)
    i18n::set(&arg_value("--lang").unwrap_or_else(|| Settings::load().language));
    let status = status_any(Path::new(SOCKET_PATH));
    let tray = MechTray {
        status: status.clone(),
        update: None,
    }
    .spawn()
    .map_err(|e| eprintln!("mechgui: tray unavailable: {e} (GNOME needs an AppIndicator extension)"))
    .ok();
    let tray_only = std::env::args().any(|a| a == "--tray");
    let mut app = App {
        status,
        history: load_history(),
        cpu_khz: None,
        pos: saved_position(),
        window: None,
        busy: false,
        error: None,
        tray,
        page: match arg_value("--page").as_deref() {
            Some("about") => Page::About,
            Some("settings") => Page::Settings,
            _ => Page::Main,
        },
        mini: std::env::args().any(|a| a == "--mini"),
        settings: Settings::load(),
        update: match arg_value("--demo-update") {
            Some(v) => update::State::Available(update::Release {
                url: format!("https://github.com/{}/releases/tag/v{v}", update::REPO),
                // the file names a real release has (nothing is ever fetched from a demo)
                assets: [
                    format!("mechctl-{v}-x86_64-linux.tar.gz"),
                    format!("mechctl_{v}_amd64.deb"),
                    format!("mechctl-{v}-1.x86_64.rpm"),
                    update::SUMS.to_string(),
                ]
                .into_iter()
                .map(|name| update::Asset {
                    url: format!("https://github.com/{}/releases/download/v{v}/{name}", update::REPO),
                    name,
                })
                .collect(),
                version: v,
            }),
            None => update::State::Unknown,
        },
        error_cmd: None,
        journal: None,
        hide_next: false,
        setup: Setup::Ready,
        untested: health::untested_board(health::board_name().as_deref()),
        probing: false,
        fixing: false,
        login: None,
        demo: arg_value("--demo-setup").and_then(|n| demo_setup(&n)),
        size: iced::Size::new(0.0, 0.0),
        reserved_update: false,
        heat: Default::default(),
        how: None,
        progress: Progress::Idle,
    };
    if arg_value("--demo-board").is_some() {
        app.untested = arg_value("--demo-board");
    }
    if let Some(d) = &app.demo {
        app.setup = d.clone();
        if matches!(d, Setup::Failed { .. }) {
            app.journal = health::journal_tail();
        }
    } else if app.status.version.as_deref() != Some(VERSION) {
        // find out now, so the window opens at the right size instead of jumping once the probe returns
        app.setup = health::probe(app.status.version.clone(), VERSION);
        if matches!(app.setup, Setup::Failed { .. }) {
            app.journal = health::journal_tail();
        }
    }
    app.size = app.open_size();
    app.record();
    let task = if tray_only {
        Task::none()
    } else {
        let (id, t) = window::open(window_settings(app.size, app.settings.always_on_top, app.mini, app.pos));
        app.window = Some(id);
        let open = t.map(Message::Opened);
        if arg_value("--screenshot").is_some() {
            // give the window time to draw a few samples first
            let ms = arg_value("--shot-delay")
                .and_then(|v| v.parse::<f64>().ok())
                .map(|s| (s * 1000.0) as u64)
                .unwrap_or(3500);
            open.chain(blocking(move || std::thread::sleep(Duration::from_millis(ms))).map(|_| Message::TakeShot))
        } else {
            open
        }
    };
    // sort out right away whether the daemon is healthy, instead of after the first tick
    // asked at start, not when Settings opens: the page's size depends on it, and a size change means a new window
    app.login = health::login_enabled();
    let login = Task::none();
    // the first scheduled update check; never from the screenshot switches
    let first_check = if arg_value("--screenshot").is_some() {
        Task::none()
    } else {
        Task::done(Message::UpdateTick)
    };
    // developer switch: `--goto settings --goto-delay 3` navigates by itself, to watch the window change size without clicking
    let goto = match arg_value("--goto").as_deref() {
        Some(name @ ("about" | "settings" | "main")) => {
            let page = match name {
                "about" => Page::About,
                "settings" => Page::Settings,
                _ => Page::Main,
            };
            let ms = arg_value("--goto-delay")
                .and_then(|v| v.parse::<f64>().ok())
                .map_or(3000, |s| (s * 1000.0) as u64);
            blocking(move || std::thread::sleep(Duration::from_millis(ms))).map(move |_| Message::ShowPage(page))
        }
        _ => Task::none(),
    };
    // developer switch: `--demo-install idle|managed|unsupported|downloading|installing|done|failed` shows that state
    // (with `--demo-update VERSION`) without installing anything
    let demo_install = arg_value("--demo-install");
    let detect = if demo_install.is_some() {
        Task::none()
    } else {
        blocking(update::detect).map(Message::InstallDetected)
    };
    if let Some(d) = demo_install {
        app.how = Some(match d.as_str() {
            "managed" => update::Install::ManagedBy("pacman"),
            "unsupported" => update::Install::Unsupported,
            _ => update::Install::Update(update::Method::Tarball),
        });
        app.progress = match d.as_str() {
            "downloading" => Progress::Downloading {
                got: 4_200_000,
                total: 10_600_000,
            },
            "installing" => Progress::Installing,
            "done" => Progress::Done("9.9.9".into()),
            "failed" => Progress::Failed(t!(
                "The download does not match the checksum published with the release, so it was discarded."
            )),
            _ => Progress::Idle,
        };
    }
    (app, Task::batch([task, App::fetch(), login, first_check, goto, detect]))
}

impl App {
    fn record(&mut self) {
        let rpm = |i: usize| self.status.fans.get(i).and_then(|f| f.rpm);
        let now = Instant::now();
        let s = Sample {
            at: now,
            rpm: [rpm(0), rpm(1)],
            temp: temps_now(&self.status),
        };
        self.cpu_khz = cpu_speed();
        self.history.push_back(s);
        // keep a little past the edge so the line leaves the chart cleanly
        while self
            .history
            .front()
            .is_some_and(|f| now.duration_since(f.at).as_secs_f32() > HISTORY_SECS + 5.0)
        {
            self.history.pop_front();
        }
    }

    fn sync_tray(&self) {
        if let Some(h) = &self.tray {
            let st = self.status.clone();
            let up = self.update_offer().map(|r| r.version.clone());
            h.update(move |t| {
                t.status = st;
                t.update = up;
            });
        }
    }

    fn fetch() -> Task<Message> {
        blocking(|| Box::new(status_any(Path::new(SOCKET_PATH)))).map(Message::Got)
    }

    /// Is there a newer release the user has not dismissed?
    fn update_offer(&self) -> Option<&update::Release> {
        match &self.update {
            update::State::Available(r) if r.version != self.settings.dismissed_version => Some(r),
            _ => None,
        }
    }

    /// The window size this screen needs (see `height_for`).
    /// Bring the window to the front, opening it if it is hidden.
    /// On Wayland an app cannot raise its own window (there is no activation token from a tray click, so
    /// `gain_focus` is ignored and the window stays behind). A freshly mapped window is placed in front by the
    /// compositor, so there the old window is replaced by a new one, as a resize does.
    fn raise_window(&mut self) -> Task<Message> {
        let open = |app: &mut App| {
            let (id, t) = window::open(window_settings(app.open_size(), app.settings.always_on_top, app.mini, app.pos));
            app.window = Some(id);
            t.map(Message::Opened)
        };
        match self.window {
            None => open(self),
            Some(old) if std::env::var_os("WAYLAND_DISPLAY").is_some() => {
                let t = open(self);
                Task::batch([t, window::close(old)])
            }
            Some(id) => window::gain_focus(id),
        }
    }

    fn wanted_size(&self) -> iced::Size {
        if self.mini {
            let healthy = matches!(self.setup, Setup::Ready | Setup::Mismatch(_));
            let h = if healthy {
                tuned("mini", MINI_H)
            } else {
                tuned("mini_warn", MINI_H + MINI_WARN)
            };
            // developer switch (see height_for): room to spare while measuring
            let extra = arg_value("--shot-pad")
                .and_then(|v| v.parse::<f32>().ok())
                .map_or(0.0, |p| p - 24.0);
            return iced::Size::new(MINI_W, h + extra);
        }
        iced::Size::new(
            WINDOW_W,
            height_for(
                self.page,
                &self.setup,
                self.untested.is_some(),
                self.reserved_update,
                self.login.is_some(),
                self.journal.is_some(),
            ),
        )
    }

    /// Size to open a fresh window at (and remember, so the next check starts from it). An update card that shows up
    /// while a window is open does not resize it (it scrolls); the next window is sized for it.
    fn open_size(&mut self) -> iced::Size {
        self.reserved_update = self.update_offer().is_some();
        self.size = self.wanted_size();
        self.size
    }

    fn update(&mut self, m: Message) -> Task<Message> {
        let task = self.handle(m);
        let want = self.wanted_size();
        match self.window {
            Some(old) if (want.width - self.size.width).abs() > 0.5 || (want.height - self.size.height).abs() > 0.5 => {
                // A live resize never reaches the renderer on Wayland (the compositor stretches the old picture), so a
                // different size means a new window. `self.window` is replaced first, so closing the old one is not "the user
                // closed the window".
                let size = self.open_size();
                let (id, open) = window::open(window_settings(size, self.settings.always_on_top, self.mini, self.pos));
                self.window = Some(id);
                Task::batch([task, open.map(Message::Opened), window::close(old)])
            }
            _ => task,
        }
    }

    /// Can the window install `r` itself on this system?
    fn installable(&self, r: &update::Release) -> bool {
        match self.how {
            Some(update::Install::Update(m)) => update::pick_asset(r, m).is_some(),
            _ => false,
        }
    }

    /// The "Update available" card: the text, then the buttons, or the progress of the install, in a row of fixed
    /// height so the card does not change size as it goes.
    fn update_card<'a>(&self, r: &update::Release) -> Element<'a, Message> {
        let installable = self.installable(r);
        let (kind, color, message) = match &self.progress {
            Progress::Done(v) => (Glyph::Info, TEXT, t!("Updated to {v}. Restart to use the new version.", v = v)),
            Progress::Failed(e) => (Glyph::Error, WARM, e.clone()),
            _ => {
                let base = t!(
                    "MechRevo Control {v} is available (this is {current}).",
                    v = r.version,
                    current = VERSION
                );
                let why = match self.how {
                    Some(update::Install::ManagedBy(m)) => {
                        Some(t!("This copy was installed by {manager}; update it with {manager}.", manager = m))
                    }
                    Some(update::Install::Unsupported) => Some(t!("This copy cannot update itself; open the release page to download it.")),
                    Some(update::Install::Update(_)) if !installable => Some(t!("This release has no installer for this system.")),
                    _ => None,
                };
                (Glyph::Info, TEXT, why.map_or(base.clone(), |w| format!("{base} {w}")))
            }
        };
        let actions: Element<'a, Message> = match &self.progress {
            Progress::Downloading { got, total } => {
                let (frac, label) = if *total > 0 {
                    let f = (*got as f32 / *total as f32).clamp(0.0, 1.0);
                    (f, t!("Downloading... {pct}%", pct = (f * 100.0).round() as u32))
                } else {
                    (0.0, t!("Downloading..."))
                };
                row![
                    progress_bar(0.0..=1.0, frac).length(Length::Fill).girth(6).style(bar_style(ACCENT)),
                    text(label).size(13).color(MUTED),
                ]
                .spacing(12)
                .align_y(Alignment::Center)
                .into()
            }
            Progress::Installing => text(t!("Installing... a password dialog may appear first."))
                .size(13)
                .color(MUTED)
                .into(),
            Progress::Done(_) => primary_button(&t!("Restart now"), Some(Message::RestartNow)),
            _ => {
                let mut r2 = row![].spacing(8);
                if installable {
                    let label = if matches!(self.progress, Progress::Failed(_)) {
                        t!("Try again")
                    } else {
                        t!("Install update")
                    };
                    r2 = r2.push(primary_button(&label, Some(Message::InstallUpdate)));
                }
                r2.push(plain_button(&t!("View release"), Message::OpenUrl(r.url.clone())))
                    .push(plain_button(&t!("Not now"), Message::DismissUpdate))
                    .into()
            }
        };
        let title = if matches!(self.progress, Progress::Done(_)) {
            t!("Update installed")
        } else {
            t!("Update available")
        };
        card_info(
            &title,
            &t!(
                "The download is checked against the checksums published with the release before anything is installed. Installing asks for your password."
            ),
            column![
                notice_text(kind, color, 13, message),
                container(actions).height(Length::Fixed(36.0)).align_y(Alignment::Center),
            ]
            .spacing(10)
            .into(),
        )
    }

    /// "Install update": download the release's file for this system, check it against the release's checksum
    /// list, then (next step, `Downloaded`) hand it to the installer.
    fn begin_install(&mut self) -> Task<Message> {
        if !matches!(self.progress, Progress::Idle | Progress::Failed(_)) {
            return Task::none();
        }
        let (update::State::Available(r), Some(update::Install::Update(method))) = (&self.update, self.how) else {
            return Task::none();
        };
        let Some(asset) = update::pick_asset(r, method).cloned() else {
            self.progress = Progress::Failed(t!("This release has no installer for this system."));
            return Task::none();
        };
        self.progress = Progress::Downloading { got: 0, total: 0 };
        download_task(r.clone(), asset)
    }

    fn start_update_check(&mut self) -> Task<Message> {
        self.update = update::State::Checking;
        self.settings.last_update_check = update::now_secs();
        self.settings.save();
        blocking(|| update::fetch_latest(update::REPO, VERSION)).map(Message::UpdateChecked)
    }

    /// No notifications while posing for a screenshot or showing a demo state.
    fn quiet(&self) -> bool {
        self.demo.is_some() || arg_value("--screenshot").is_some()
    }

    /// Tell the user once about each new release.
    fn announce_update(&mut self) -> Task<Message> {
        let update::State::Available(r) = &self.update else {
            return Task::none();
        };
        if !self.settings.notify_updates
            || self.quiet()
            || r.version == self.settings.notified_version
            || r.version == self.settings.dismissed_version
        {
            return Task::none();
        }
        self.settings.notified_version = r.version.clone();
        self.settings.save();
        let title = t!("mechctl {v} is available", v = r.version);
        let body = t!("You have {cur}. Open mechctl's Settings to update.", cur = VERSION);
        blocking(move || {
            if let Err(e) = notify::send(&title, &body, false) {
                eprintln!("mechgui: cannot show a notification: {e}");
            }
        })
        .map(|_| Message::Notified)
    }

    /// Notify when a temperature has stayed above its level.
    fn check_heat(&mut self) -> Task<Message> {
        if !self.settings.notify_temps || self.quiet() || self.busy {
            return Task::none();
        }
        let now = update::now_secs();
        let readings = temps_now(&self.status);
        let mut tasks = Vec::new();
        for (k, reading) in readings.into_iter().enumerate() {
            let limit = self.settings.temp_limits[k];
            if self.heat[k].step(reading, limit as f32, now) {
                let name = i18n::tr(TEMPS[k].0);
                let title = t!("{name} is running hot", name = name);
                let body = t!(
                    "{name} is at {temp} °C, above your alert level of {limit} °C. Check the vents, or set the fans to Max.",
                    name = name,
                    temp = reading.unwrap_or(0.0).round() as i32,
                    limit = limit
                );
                tasks.push(
                    blocking(move || {
                        if let Err(e) = notify::send(&title, &body, true) {
                            eprintln!("mechgui: cannot show a notification: {e}");
                        }
                    })
                    .map(|_| Message::Notified),
                );
            }
        }
        Task::batch(tasks)
    }

    fn handle(&mut self, m: Message) -> Task<Message> {
        match m {
            Message::Tick => {
                if self.busy {
                    return Task::none();
                }
                Self::fetch()
            }
            Message::Got(st) => {
                if !self.busy {
                    self.status = *st;
                    self.record();
                    self.sync_tray();
                }
                Task::batch([self.check_heat(), self.check_health()])
            }
            Message::Probed(found) => {
                self.probing = false;
                if self.demo.is_none() {
                    // setup and its log arrive together, so the window changes size once
                    (self.setup, self.journal) = *found;
                }
                Task::none()
            }
            Message::Fix(fix) => {
                self.fixing = true;
                self.error = None;
                blocking(move || health::run_fix(fix)).map(Message::Fixed)
            }
            Message::Fixed(r) => {
                self.fixing = false;
                self.error_cmd = None;
                if let Err(e) = r {
                    self.error = Some(e.message);
                    self.error_cmd = e.command;
                }
                Self::fetch()
            }
            Message::Copy(text) => iced::clipboard::write(text),
            Message::Recheck => Self::fetch(),
            Message::LoginState(v) => {
                self.login = v;
                Task::none()
            }
            Message::SetLogin(on) => blocking(move || health::set_login(on)).map(Message::LoginSet),
            Message::LoginSet(r) => {
                if let Err(e) = r {
                    self.error = Some(e);
                }
                blocking(health::login_enabled).map(Message::LoginState)
            }
            Message::SetFan(name) => self.apply(Request::SetFanProfile { name }),
            Message::SetPower(name) => self.apply(Request::SetPowerProfile { name }),
            Message::SetCharge(l) => self.apply(charge_req(l, &self.status)),
            Message::Applied(r) => {
                self.busy = false;
                match r {
                    Ok(st) => {
                        self.status = *st;
                        self.error = None;
                    }
                    Err(e) => self.error = Some(e),
                }
                self.sync_tray();
                Task::none()
            }
            Message::Tray(Event::Open) => self.raise_window(),
            Message::Tray(Event::Toggle) => match self.window {
                Some(id) => {
                    // hiding to the tray is not quitting, whatever "closing the window" is set to do
                    self.hide_next = true;
                    window::close(id)
                }
                None => {
                    let (id, t) = window::open(window_settings(self.open_size(), self.settings.always_on_top, self.mini, self.pos));
                    self.window = Some(id);
                    t.map(Message::Opened)
                }
            },
            Message::Moved(p) => {
                if backend::can_place_windows() {
                    self.pos = Some(p);
                }
                Task::none()
            }
            Message::Tray(Event::Quit) => {
                self.remember_position();
                iced::exit()
            }
            Message::Tray(Event::Done(r)) => {
                match &r {
                    Err(e) => {
                        self.error = Some(e.clone());
                        let _ = backend::host_command("notify-send").args([APP_NAME, e]).spawn();
                    }
                    Ok(()) => self.error = None,
                }
                Self::fetch()
            }
            // X11 window managers ignore "keep above" asked for before the window is on screen,
            // so ask again a moment after it opens
            Message::Opened(id) if self.settings.always_on_top && backend::can_pin() => {
                blocking(|| std::thread::sleep(Duration::from_millis(250))).then(move |_| window::set_level(id, window::Level::AlwaysOnTop))
            }
            Message::Opened(_) => Task::none(),
            Message::ShowPage(page) => {
                self.page = page;
                self.mini = false;
                Task::none()
            }
            Message::Escape => {
                if self.page != Page::Main {
                    self.page = Page::Main;
                }
                Task::none()
            }
            Message::ToggleMini => {
                self.mini = !self.mini;
                self.page = Page::Main;
                // the mini window has no frame (like a media player's): the window is reopened, at its new size, with or without one
                Task::none()
            }
            Message::DragWindow => match self.window {
                Some(id) => window::drag(id),
                None => Task::none(),
            },
            Message::CloseWindow => match self.window {
                Some(id) => window::close(id),
                None => Task::none(),
            },
            Message::SetRange(secs) => {
                self.settings.chart_range_secs = secs;
                self.settings.save();
                Task::none()
            }
            Message::SetUpdateCheck(f) => {
                self.settings.update_check = f;
                self.settings.save();
                Task::none()
            }
            Message::UpdateTick => {
                let checking = matches!(self.update, update::State::Checking);
                if !checking && update::due(self.settings.update_check, self.settings.last_update_check, update::now_secs()) {
                    self.start_update_check()
                } else {
                    Task::none()
                }
            }
            Message::CheckUpdate => {
                if matches!(self.update, update::State::Checking) {
                    Task::none()
                } else {
                    self.start_update_check()
                }
            }
            Message::UpdateChecked(r) => {
                self.update = match r {
                    Ok(rel) if update::is_newer(&rel.version, VERSION) => update::State::Available(rel),
                    Ok(_) => update::State::UpToDate,
                    Err(e) => update::State::Failed(e),
                };
                self.sync_tray();
                self.announce_update()
            }
            Message::SetNotifyUpdates(on) => {
                self.settings.notify_updates = on;
                self.settings.save();
                Task::none()
            }
            Message::SetNotifyTemps(on) => {
                self.settings.notify_temps = on;
                self.settings.save();
                Task::none()
            }
            Message::NudgeLimit(k, by) => {
                if let Some(l) = self.settings.temp_limits.get_mut(k) {
                    *l = l.saturating_add_signed(by).clamp(notify::LIMIT_MIN, notify::LIMIT_MAX);
                    self.settings.save();
                }
                Task::none()
            }
            Message::Notified => Task::none(),
            Message::InstallDetected(how) => {
                self.how = Some(how);
                Task::none()
            }
            Message::InstallUpdate => self.begin_install(),
            Message::InstallProgress(got, total) => {
                if matches!(self.progress, Progress::Downloading { .. }) {
                    self.progress = Progress::Downloading { got, total };
                }
                Task::none()
            }
            Message::Downloaded(Err(e)) => {
                self.progress = Progress::Failed(e);
                Task::none()
            }
            Message::Downloaded(Ok(v)) => {
                let Some(update::Install::Update(method)) = self.how else {
                    self.progress = Progress::Failed(t!("This copy cannot update itself."));
                    return Task::none();
                };
                self.progress = Progress::Installing;
                blocking(move || run_installer(&v, method)).map(Message::Installed)
            }
            Message::Installed(Ok(true)) => {
                if let update::State::Available(r) = &self.update {
                    self.progress = Progress::Done(r.version.clone());
                }
                Task::none()
            }
            // the password dialog was closed: nothing was changed
            Message::Installed(Ok(false)) => {
                self.progress = Progress::Idle;
                Task::none()
            }
            Message::Installed(Err(e)) => {
                self.progress = Progress::Failed(t!("Could not install the update: {error}", error = e));
                Task::none()
            }
            Message::RestartNow => {
                self.remember_position();
                save_history(&self.history);
                if let Some(h) = self.tray.take() {
                    h.shutdown().wait();
                    std::thread::sleep(Duration::from_millis(500));
                }
                let mut extra: Vec<&str> = Vec::new();
                if self.mini {
                    extra.push("--mini");
                }
                backend::restart_same(self.window.is_some(), &extra);
                Task::none()
            }
            Message::DismissUpdate => {
                if let update::State::Available(r) = &self.update {
                    self.settings.dismissed_version = r.version.clone();
                    self.settings.save();
                }
                self.sync_tray();
                Task::none()
            }
            Message::SetLanguage(code) => {
                self.settings.language = code;
                self.settings.save();
                i18n::set(&self.settings.language);
                self.sync_tray(); // the tray menu is built from the same texts
                Task::none()
            }
            Message::SetKeepInTray(b) => {
                self.settings.keep_in_tray = b;
                self.settings.save();
                Task::none()
            }
            Message::SetOnTop(b) => {
                self.settings.always_on_top = b;
                self.settings.save();
                // Wayland cannot do this for a program, so the program restarts as an X11 one (see backend.rs)
                let mut extra: Vec<&str> = Vec::new();
                if self.mini {
                    extra.push("--mini");
                }
                if self.page == Page::Settings {
                    extra.extend(["--goto", "settings", "--goto-delay", "0.4"]);
                }
                if backend::needs_restart(b) {
                    self.remember_position();
                    save_history(&self.history);
                    // The restarted program keeps its process id, so it would register the tray icon under the
                    // same name before the panel has dropped the old one, and the panel would ignore it. Take
                    // the icon down first and give the panel a moment to forget it.
                    if let Some(h) = self.tray.take() {
                        h.shutdown().wait();
                        std::thread::sleep(Duration::from_millis(500));
                    }
                }
                backend::restart_for(b, self.window.is_some(), &extra);
                match self.window {
                    Some(id) => window::set_level(id, level_for(b)),
                    None => Task::none(),
                }
            }
            Message::OpenUrl(url) => {
                // only ever a web page: this comes from a network reply
                if url.starts_with("https://") {
                    let _ = backend::host_command("xdg-open").arg(url).spawn();
                }
                Task::none()
            }
            Message::OpenLink(url) => {
                let _ = backend::host_command("xdg-open").arg(url).spawn();
                Task::none()
            }
            Message::Tray(Event::Settings) => {
                self.page = Page::Settings;
                self.mini = false;
                self.raise_window()
            }
            Message::Tray(Event::About) => {
                self.page = Page::About;
                self.mini = false;
                self.raise_window()
            }
            Message::TakeShot => match self.window {
                Some(id) => window::screenshot(id).map(Message::Shot),
                None => Task::none(),
            },
            Message::Shot(shot) => {
                if let Some(path) = arg_value("--screenshot")
                    && let Err(e) = write_png(&path, shot.size.width, shot.size.height, &shot.rgba)
                {
                    eprintln!("mechgui: cannot write {path}: {e}");
                }
                iced::exit()
            }
            Message::Closed(id) => {
                if self.window == Some(id) {
                    self.window = None;
                    self.remember_position();
                    let hidden = std::mem::take(&mut self.hide_next);
                    // no tray to come back from (or the setting says so): closing the window ends the program
                    let quit = !self.settings.keep_in_tray || self.tray.is_none();
                    if quit && !hidden && arg_value("--screenshot").is_none() {
                        return iced::exit();
                    }
                }
                Task::none()
            }
        }
    }

    /// Keep where the window is for the next start (only known when running as an X11 program).
    fn remember_position(&mut self) {
        if let Some(p) = self.pos {
            self.settings.window_pos = Some((p.x, p.y));
            self.settings.save();
        }
    }

    /// After every status read: if the daemon is not the one this window expects, find out why (once at a time).
    fn check_health(&mut self) -> Task<Message> {
        if let Some(d) = &self.demo {
            self.setup = d.clone();
            return Task::none();
        }
        let daemon = self.status.version.clone();
        if daemon.as_deref() == Some(VERSION) {
            self.setup = Setup::Ready;
            return Task::none();
        }
        if self.probing {
            return Task::none();
        }
        self.probing = true;
        blocking(move || {
            let setup = health::probe(daemon, VERSION);
            let log = matches!(setup, Setup::Failed { .. }).then(health::journal_tail).flatten();
            Box::new((setup, log))
        })
        .map(Message::Probed)
    }

    fn apply(&mut self, req: Request) -> Task<Message> {
        self.busy = true;
        self.error = None;
        blocking(move || set_profile(Path::new(SOCKET_PATH), req).map(Box::new)).map(Message::Applied)
    }

    fn subscription(&self) -> Subscription<Message> {
        // Reads cost the EC nothing, so poll fast while the window is open.
        let every = if self.window.is_some() {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(3)
        };
        Subscription::batch([
            iced::time::every(every).map(|_| Message::Tick),
            window::close_events().map(Message::Closed),
            window::events().filter_map(|(_, e)| match e {
                window::Event::Moved(p) => Some(Message::Moved(p)),
                _ => None,
            }),
            iced::keyboard::listen().filter_map(|e| match e {
                iced::keyboard::Event::KeyPressed {
                    key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
                    ..
                } => Some(Message::Escape),
                _ => None,
            }),
            Subscription::run(tray_events),
        ])
    }

    fn view(&self, _id: window::Id) -> Element<'_, Message> {
        if self.mini {
            return self.mini_view();
        }
        match self.page {
            Page::About => return about_view(&self.setup, self.fixing),
            Page::Settings => return self.settings_view(),
            Page::Main => {}
        }
        let st = &self.status;
        let mut c: Column<Message> = column![].spacing(10).padding(16);

        // header
        let batt = st
            .battery
            .as_ref()
            .map(|b| format!("{}%  {}", b.percent, i18n::tr(&b.status)))
            .unwrap_or_default();
        c = c.push(
            row![
                // the window title already says MechRevo Control: spell it out once here, small
                text(t!("Mechanical Revolution Control")).font(BOLD).size(13).color(MUTED),
                container(text(batt).size(13).color(MUTED))
                    .width(Length::Fill)
                    .align_x(Alignment::End),
                icon_button(Glyph::Gear, &t!("Settings"), Message::ShowPage(Page::Settings), false),
                icon_button(Glyph::Help, &t!("About"), Message::ShowPage(Page::About), false),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );

        if self.busy {
            c = c.push(text(t!("Applying...")).size(13).color(MUTED));
        }
        if let Some(e) = &self.error {
            c = c.push(error_row(e, self.error_cmd.as_deref()));
        }
        if let Some(r) = self.update_offer() {
            c = c.push(self.update_card(r));
        }
        for w in &st.warnings {
            c = c.push(notice_text(Glyph::Warn, AMBER, 13, w));
        }

        // not talking to a healthy daemon: say why, and offer the fix, instead of a window full of dashes
        let healthy = matches!(self.setup, Setup::Ready | Setup::Mismatch(_));
        if let Setup::Mismatch(d) = &self.setup {
            c = c.push(mismatch_card(d, self.fixing));
        }
        if !healthy {
            c = c.push(setup_card(
                &self.setup,
                self.untested.as_deref(),
                self.fixing,
                self.journal.as_deref(),
            ));
        } else if let Some(b) = &self.untested {
            c = c.push(notice_text(
                Glyph::Warn,
                AMBER,
                13,
                t!(
                    "This laptop (board {b}) is not the tested model; fan and charge control may misbehave.",
                    b = b
                ),
            ));
        }

        // controls: one card, three rows
        if healthy {
            let power_tip = power_tip(self.cpu_khz);
            let mut controls: Column<Message> = column![control_row_tip(
                &t!("Power"),
                Some(&power_tip),
                self.choices(&st.power_profiles, st.power_profile.as_deref(), true)
            )]
            .spacing(10);
            controls = controls.push(control_row_tip(
                &t!("Fans"),
                Some(&t!("Auto is the firmware's own fan curve. Max runs both fans at 100%.")),
                self.choices(&st.fan_profiles, st.fan_profile.as_deref(), false),
            ));
            if let Some(ch) = &st.charge {
                let tip = charge_tip(ch, st.battery.as_ref().map(|b| b.percent));
                controls = controls.push(control_row_tip(&t!("Charge limit"), Some(&tip), self.charge_choices(ch)));
            }
            c = c.push(card(&t!("Controls"), controls.into()));
        }

        // fans
        if healthy {
            let mut fans = row![].spacing(12);
            for (i, f) in st.fans.iter().enumerate() {
                let duty = f.percent.unwrap_or(0) as f32;
                let rpm = f.rpm.map(|r| r.to_string()).unwrap_or_else(|| "n/a".into());
                let hot = if f.rpm.unwrap_or(0) > 0 { ACCENT } else { MUTED };
                fans = fans.push(
                    container(
                        column![
                            row![text("●").size(12).color(fan_color(i)), text(i18n::tr(&f.label)).size(13)]
                                .spacing(5)
                                .align_y(Alignment::Center),
                            container(
                                row![text(rpm).font(BOLD).size(34).color(hot), text(" RPM").size(13).color(MUTED)].align_y(Alignment::End)
                            )
                            .width(Length::Fill)
                            .align_x(Alignment::Center),
                            progress_bar(0.0..=100.0, duty)
                                .length(Length::Fill)
                                .girth(6)
                                .style(bar_style(ACCENT)),
                            text(t!("duty {duty}%", duty = format!("{duty:.0}"))).size(12).color(MUTED),
                        ]
                        .spacing(6),
                    )
                    .padding(12)
                    .width(Length::Fill)
                    .style(inner_style),
                );
            }
            if st.fans.is_empty() {
                fans = fans.push(text(t!("Fans not readable (is acpi_call loaded?)")).size(13).color(MUTED));
            }
            c = c.push(card(&t!("Fans"), fans.into()));

            // history
            let chart = canvas(Chart {
                history: self.history.iter().copied().collect(),
                now: Instant::now(),
                range: self.settings.chart_range_secs as f32,
            })
            .width(Length::Fill)
            .height(Length::Fixed(150.0));
            c = c.push(
                container(
                    column![
                        row![
                            text(t!("History")).font(SEMI).size(13).color(MUTED),
                            icon_button_at(
                                Glyph::Mini,
                                &t!("Mini window"),
                                Message::ToggleMini,
                                false,
                                iced::widget::tooltip::Position::Right
                            ),
                            container(self.range_buttons(false)).width(Length::Fill).align_x(Alignment::End),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                        chart,
                    ]
                    .spacing(10),
                )
                .padding(12)
                .width(Length::Fill)
                .style(card_style),
            );
        }

        // temperatures
        if temps_now(st).iter().any(Option::is_some) {
            c = c.push(card(&t!("Temperatures"), temp_rows(st)));
        }

        container(scrollable(c))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(root_style)
            .into()
    }

    /// "2 min | 5 min | 10 min | 15 min": how much history the chart shows.
    fn range_buttons<'a>(&self, short: bool) -> Element<'a, Message> {
        let cur = self.settings.chart_range_secs;
        let mut r = row![].spacing(4);
        for secs in CHART_RANGES {
            r = r.push(
                button(text(range_label(secs, short)).font(SEMI).size(12))
                    .padding([3, 8])
                    .style(seg_style(cur == secs))
                    .on_press(Message::SetRange(secs)),
            );
        }
        r.into()
    }

    /// The small window: the chart and the heat bars, nothing else, for keeping on top of other work.
    fn mini_view(&self) -> Element<'_, Message> {
        let healthy = matches!(self.setup, Setup::Ready | Setup::Mismatch(_));
        let on_top = self.settings.always_on_top;
        let top = row![
            self.range_buttons(true),
            legend_compact(),
            container({
                let mut r = row![].spacing(8);
                if backend::can_pin() {
                    r = r.push(icon_button(Glyph::Pin, &t!("Keep on top"), Message::SetOnTop(!on_top), on_top));
                }
                r.push(icon_button(Glyph::Expand, &t!("Full window"), Message::ToggleMini, false))
                    .push(icon_button(Glyph::Close, &t!("Close"), Message::CloseWindow, false))
            })
            .width(Length::Fill)
            .align_x(Alignment::End),
        ]
        .spacing(14)
        .align_y(Alignment::Center);
        let chart = canvas(Chart {
            history: self.history.iter().copied().collect(),
            now: Instant::now(),
            range: self.settings.chart_range_secs as f32,
        })
        .width(Length::Fill)
        .height(Length::Fixed(120.0));
        let mut c: Column<Message> = column![top, chart, temp_rows(&self.status)].spacing(8).padding(10);
        if !healthy {
            c = c.push(notice_text(
                Glyph::Warn,
                AMBER,
                12,
                t!("Fans: the background service is not running (open the full window to fix it)."),
            ));
        }
        // no title bar here, so any press that is not on a button drags the window
        iced::widget::mouse_area(container(c).width(Length::Fill).height(Length::Fill).style(mini_style))
            .on_press(Message::DragWindow)
            .into()
    }

    /// The language menu: Automatic, then each language under its own name.
    fn language_picker<'a>(&self) -> Element<'a, Message> {
        let mut options = vec![LangChoice {
            code: i18n::AUTO,
            name: t!("Automatic"),
        }];
        options.extend(i18n::LANGS.iter().map(|(code, name, _)| LangChoice {
            code,
            name: (*name).to_string(),
        }));
        let chosen = options.iter().find(|o| o.code == self.settings.language).cloned();
        iced::widget::pick_list(options, chosen, |c: LangChoice| Message::SetLanguage(c.code.to_string()))
            .text_size(14)
            .padding([6, 10])
            .width(Length::Fixed(200.0))
            .into()
    }

    fn settings_view(&self) -> Element<'_, Message> {
        let s = &self.settings;
        let checking = matches!(self.update, update::State::Checking);
        let now = update::now_secs();
        let checked = if s.last_update_check == 0 {
            String::new()
        } else {
            format!(" {}", t!("Checked {when}.", when = ago(s.last_update_check, now)))
        };

        let mut freq = row![].spacing(8);
        for f in UpdateCheck::ALL {
            freq = freq.push(seg_button(&i18n::tr(f.label()), s.update_check == f, Message::SetUpdateCheck(f)));
        }
        let status = match &self.update {
            update::State::Unknown if s.last_update_check == 0 => t!("Not checked yet."),
            update::State::Unknown => t!("Last check {when}.", when = ago(s.last_update_check, now)),
            update::State::Checking => t!("Checking..."),
            update::State::UpToDate => format!("{}{checked}", t!("You have the latest version.")),
            update::State::Available(r) => format!("{}{checked}", t!("Version {v} is available.", v = r.version)),
            update::State::Failed(e) => e.clone(),
        };
        // an install in progress (or finished) says so instead
        let status = match &self.progress {
            Progress::Downloading { got, total } if *total > 0 => {
                t!("Downloading... {pct}%", pct = (*got as f32 * 100.0 / *total as f32).round() as u32)
            }
            Progress::Downloading { .. } => t!("Downloading..."),
            Progress::Installing => t!("Installing... a password dialog may appear first."),
            Progress::Done(v) => t!("Updated to {v}. Restart to use the new version.", v = v),
            Progress::Failed(e) => e.clone(),
            Progress::Idle => status,
        };
        let mut actions = row![if checking {
            primary_button(&t!("Checking..."), None)
        } else {
            plain_button(&t!("Check now"), Message::CheckUpdate)
        }]
        .spacing(8);
        if let update::State::Available(r) = &self.update {
            match &self.progress {
                Progress::Done(_) => actions = actions.push(primary_button(&t!("Restart now"), Some(Message::RestartNow))),
                Progress::Downloading { .. } | Progress::Installing => {}
                _ => {
                    if self.installable(r) {
                        actions = actions.push(primary_button(&t!("Install update"), Some(Message::InstallUpdate)));
                    }
                    actions = actions.push(plain_button(&t!("View release"), Message::OpenUrl(r.url.clone())));
                }
            }
        }
        let updates = card_info_end(
            &t!("Updates"),
            &t!(
                "Looks at GitHub's public release page for a newer version. Nothing about you or this laptop is sent. When one is found, Install update downloads it, checks it against the checksum published with the release, and installs it after you enter your password. A copy installed by a package manager such as pacman is updated by that instead."
            ),
            // the running version, so Settings answers "am I current?" without opening About
            Some(t!("Version {v}", v = VERSION)),
            column![
                control_row_tip(&t!("Check"), None, freq.wrap().into()),
                text(status).size(13).color(MUTED),
                actions
            ]
            .spacing(10)
            .into(),
        );

        let mut window = column![
            control_row_tip(&t!("Language"), Some(&t!("Automatic follows the language your system is set to, and uses English if that is not one of these. The translations are machine-made; if a text reads wrong, English is always the reference.")), self.language_picker()),
            control_row_tip(
                &t!("Closing"),
                Some(&t!("Closing the window hides it and leaves the tray icon running. The title bar's minimize button still minimizes normally: a program cannot redirect that to the tray.")),
                row![
                    seg_button(&t!("Keep in tray"), s.keep_in_tray, Message::SetKeepInTray(true)),
                    seg_button(&t!("Quit"), !s.keep_in_tray, Message::SetKeepInTray(false)),
                ]
                .spacing(8)
                .wrap()
                .into()
            ),
            control_row_tip(
                &t!("Always on top"),
                Some(&if !backend::can_pin() {
                    t!("This desktop does not let a program stay above other windows, and the X11 compatibility layer (XWayland) that would allow it is not available.")
                } else if backend::forced_x11() {
                    t!("Keeps the window above others. This desktop only allows that for X11 programs, so mechgui is running through its X11 compatibility layer (XWayland). Turning this off takes effect at once and mechgui goes back to normal the next time it starts. The window can look a little larger meanwhile.")
                } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                    t!("Keeps the window above others. This desktop only allows that for X11 programs, so turning it on restarts mechgui through its X11 compatibility layer (XWayland). The window can look a little larger.")
                } else {
                    t!("Keeps the window above others.")
                }),
                if backend::can_pin() {
                    row![
                        seg_button(&t!("On"), s.always_on_top, Message::SetOnTop(true)),
                        seg_button(&t!("Off"), !s.always_on_top, Message::SetOnTop(false)),
                    ]
                    .spacing(8)
                    .into()
                } else {
                    text(t!("Not available here")).size(13).color(MUTED).into()
                }
            ),
        ]
        .spacing(10);
        if let Some(on) = self.login {
            window = window.push(control_row_tip(
                &t!("Tray at login"),
                Some(&t!("Shows the tray icon when you log in.")),
                row![
                    seg_button(&t!("On"), on, Message::SetLogin(true)),
                    seg_button(&t!("Off"), !on, Message::SetLogin(false)),
                ]
                .spacing(8)
                .into(),
            ));
        }

        let on_off = |on: bool, msg: fn(bool) -> Message| -> Element<'_, Message> {
            row![seg_button(&t!("On"), on, msg(true)), seg_button(&t!("Off"), !on, msg(false)),]
                .spacing(8)
                .into()
        };
        let mut alerts = column![
            control_row_tip(
                &t!("Updates"),
                Some(&t!("Shows a desktop notification, once, when a newer version of mechctl is found.")),
                on_off(s.notify_updates, Message::SetNotifyUpdates)
            ),
            control_row_tip(
                &t!("Temperatures"),
                Some(&t!("Shows a desktop notification when the CPU, GPU or SSD stays above its level for about 20 seconds. It speaks up once, then waits until the temperature has dropped well below the level, and never more than once every 10 minutes. Off unless you turn it on: a laptop under load is often hot on purpose.")),
                on_off(s.notify_temps, Message::SetNotifyTemps)
            ),
        ]
        .spacing(10);
        for (k, (name, ..)) in TEMPS.iter().enumerate() {
            let step = |label: &str, by: i32| {
                let b = button(text(label.to_string()).font(SEMI).size(14))
                    .padding([8, 14])
                    .style(seg_style(false));
                if s.notify_temps {
                    b.on_press(Message::NudgeLimit(k, by))
                } else {
                    b
                }
            };
            let color = if s.notify_temps { TEXT } else { MUTED };
            alerts = alerts.push(control_row_tip(
                &i18n::tr(name),
                None,
                row![
                    step("-", -5),
                    container(text(format!("{} °C", s.temp_limits[k])).size(14).color(color))
                        .width(Length::Fixed(64.0))
                        .align_x(Alignment::Center),
                    step("+", 5),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .into(),
            ));
        }

        let mut body: Column<Message> = column![
            row![
                text(t!("Settings")).font(BOLD).size(22),
                container(icon_button(Glyph::Back, &t!("Back"), Message::ShowPage(Page::Main), false))
                    .width(Length::Fill)
                    .align_x(Alignment::End),
            ]
            .align_y(Alignment::Center)
        ]
        .spacing(12)
        .padding(16);
        if let Some(e) = &self.error {
            body = body.push(error_row(e, self.error_cmd.as_deref()));
        }
        body = body
            .push(updates)
            .push(card(&t!("Notifications"), alerts.into()))
            .push(card(&t!("Window"), window.into()))
            .push(back_row());
        container(scrollable(body))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(root_style)
            .into()
    }

    fn charge_choices<'a>(&self, ch: &mech_core::ChargeStatus) -> Element<'a, Message> {
        let current = if ch.enabled { Some(ch.limit) } else { None };
        let mut r = row![].spacing(8);
        for l in CHARGE_CHOICES {
            let mut b = button(text(charge_label(l)).font(SEMI).size(14))
                .padding([8, 14])
                .style(seg_style(ch.supported && current == l));
            if !self.busy && ch.supported {
                b = b.on_press(Message::SetCharge(l));
            }
            r = r.push(b);
        }
        r.wrap().into()
    }

    fn choices<'a>(&self, names: &'a [String], active: Option<&str>, power: bool) -> Element<'a, Message> {
        if names.is_empty() {
            return text(t!("unavailable")).size(13).color(MUTED).into();
        }
        let mut r = row![].spacing(8);
        for n in names {
            let label = if power { pretty_power(n) } else { i18n::tr(n) };
            let selected = active == Some(n.as_str());
            let mut b = button(text(label).font(SEMI).size(14)).padding([8, 16]).style(seg_style(selected));
            if !self.busy {
                b = b.on_press(if power {
                    Message::SetPower(n.clone())
                } else {
                    Message::SetFan(n.clone())
                });
            }
            r = r.push(b);
        }
        r.wrap().into()
    }
}

// ---- small widgets -----------------------------------------------------------

fn small_button<'a>(label: &str, msg: Message) -> Element<'a, Message> {
    button(text(label.to_string()).font(SEMI).size(12))
        .padding([4, 10])
        .style(seg_style(false))
        .on_press(msg)
        .into()
}

fn seg_button<'a>(label: &str, selected: bool, msg: Message) -> Element<'a, Message> {
    button(text(label.to_string()).font(SEMI).size(14))
        .padding([8, 16])
        .style(seg_style(selected))
        .on_press(msg)
        .into()
}

/// A small button that runs a fix through the password dialog.
fn fix_button<'a>(label: &str, fix: Fix, fixing: bool) -> Element<'a, Message> {
    if fixing {
        small_button(&t!("Waiting..."), Message::Recheck)
    } else {
        small_button(label, Message::Fix(fix))
    }
}

/// The icon color of each kind of notice.
fn notice_color(kind: Glyph) -> Color {
    match kind {
        Glyph::Error => WARM,
        Glyph::Info => ACCENT_HI,
        _ => AMBER,
    }
}

/// A line of warning, error or info with its icon in front, so notices stand out from plain labels.
fn notice<'a>(kind: Glyph, size: u32, body: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    let icon_px = if size >= 13 { 16.0 } else { 14.0 };
    row![
        canvas(GlyphDraw {
            kind,
            color: notice_color(kind)
        })
        .width(Length::Fixed(icon_px))
        .height(Length::Fixed(icon_px)),
        body.into()
    ]
    .spacing(8)
    .align_y(Alignment::Start)
    .into()
}

/// A notice whose text is `text_color` (the icon keeps the color of its kind).
fn notice_text<'a>(kind: Glyph, text_color: Color, size: u32, msg: impl ToString) -> Element<'a, Message> {
    notice(kind, size, text(msg.to_string()).size(size).color(text_color).width(Length::Fill))
}

fn error_row<'a>(e: &str, cmd: Option<&str>) -> Element<'a, Message> {
    let mut r = row![notice_text(Glyph::Error, WARM, 13, e)].spacing(8).align_y(Alignment::Center);
    if let Some(c) = cmd {
        r = r.push(small_button(&t!("Copy command"), Message::Copy(c.to_string())));
    }
    r.into()
}

/// "5 min ago" style text for a Unix time.
fn ago(then: u64, now: u64) -> String {
    let d = now.saturating_sub(then);
    match d {
        0..=89 => t!("just now"),
        90..=3599 => t!("{n} min ago", n = d / 60),
        3600..=86_399 => t!("{n} h ago", n = d / 3600),
        _ => t!("{n} days ago", n = d / 86_400),
    }
}

fn range_label(secs: u32, short: bool) -> String {
    if short {
        t!("{n}m", n = secs / 60)
    } else {
        t!("{n} min", n = secs / 60)
    }
}

fn legend_compact<'a>() -> Element<'a, Message> {
    let one = |i: usize| {
        row![text("●").size(12).color(fan_color(i)), text(t!("Fan {n}", n = i + 1)).size(12)]
            .spacing(5)
            .align_y(Alignment::Center)
    };
    row![one(0), one(1)].spacing(14).into()
}

/// The three temperatures side by side: a colored dot (the chart line), the value, and a small gauge.
fn temp_rows<'a>(st: &Status) -> Element<'a, Message> {
    let now = temps_now(st);
    let mut r = row![].spacing(16);
    for (k, (name, _, max, color)) in TEMPS.iter().enumerate() {
        let v = now[k];
        if v.is_none() {
            continue; // this laptop has no such sensor
        }
        let hot = v.is_some_and(|c| c > max - 12.0);
        let shown = v.map_or("–".to_string(), |c| format!("{c:.0} °C"));
        r = r.push(
            column![
                row![
                    text("●").size(12).color(*color),
                    text(*name).size(13),
                    container(text(shown).size(13).color(if hot { WARM } else { TEXT }))
                        .width(Length::Fill)
                        .align_x(Alignment::End),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
                progress_bar(0.0..=*max, v.unwrap_or(0.0))
                    .length(Length::Fill)
                    .girth(4)
                    .style(bar_style(*color)),
            ]
            .spacing(5)
            .width(Length::FillPortion(1)),
        );
    }
    r.into()
}

// ---- round icon buttons ------------------------------------------------------

#[derive(Clone, Copy)]
enum Glyph {
    Help,
    Gear,
    /// small window: the mini mode
    Mini,
    /// back to the full window
    Expand,
    Pin,
    Close,
    /// an arrow pointing left: back to the main window
    Back,
    /// triangle with an exclamation mark
    Warn,
    /// circle with a cross
    Error,
    /// circle with an i
    Info,
}

struct GlyphDraw {
    kind: Glyph,
    color: Color,
}

impl<Msg> canvas::Program<Msg> for GlyphDraw {
    type State = ();

    fn draw(&self, _: &(), renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        use canvas::Path;
        let mut f = canvas::Frame::new(renderer, bounds.size());
        let c = Point::new(bounds.width / 2.0, bounds.height / 2.0);
        let r = bounds.width.min(bounds.height) / 2.0;
        let line = canvas::Stroke::default().with_color(self.color).with_width(1.5);
        let (x0, y0, x1, y1) = (c.x - r * 0.8, c.y - r * 0.6, c.x + r * 0.8, c.y + r * 0.6);
        match self.kind {
            Glyph::Help => f.fill_text(canvas::Text {
                content: "?".into(),
                position: Point::new(c.x, c.y + 0.5),
                color: self.color,
                size: Pixels(r * 1.9),
                font: BOLD,
                align_x: iced::widget::text::Alignment::Center,
                align_y: iced::alignment::Vertical::Center,
                ..Default::default()
            }),
            Glyph::Gear => {
                let teeth = 8usize;
                let step = std::f32::consts::TAU / teeth as f32;
                let path = Path::new(|b| {
                    for i in 0..teeth * 4 {
                        let base = (i / 4) as f32 * step;
                        // one tooth: valley, rise, top, fall
                        let (ang, rad) = match i % 4 {
                            0 => (base, 0.66),
                            1 => (base + 0.16 * step, 0.98),
                            2 => (base + 0.40 * step, 0.98),
                            _ => (base + 0.56 * step, 0.66),
                        };
                        let p = Point::new(c.x + r * rad * ang.cos(), c.y + r * rad * ang.sin());
                        if i == 0 {
                            b.move_to(p);
                        } else {
                            b.line_to(p);
                        }
                    }
                    b.close();
                });
                f.stroke(&path, line);
                f.stroke(&Path::circle(c, r * 0.3), line);
            }
            Glyph::Mini => {
                f.stroke(&Path::rectangle(Point::new(x0, y0), iced::Size::new(x1 - x0, y1 - y0)), line);
                f.fill_rectangle(Point::new(c.x + r * 0.05, c.y), iced::Size::new(r * 0.6, r * 0.42), self.color);
            }
            Glyph::Expand => {
                f.stroke(&Path::rectangle(Point::new(x0, y0), iced::Size::new(x1 - x0, y1 - y0)), line);
                let i = r * 0.3;
                f.stroke(
                    &Path::rectangle(Point::new(x0 + i, y0 + i), iced::Size::new(x1 - x0 - 2.0 * i, y1 - y0 - 2.0 * i)),
                    line,
                );
            }
            Glyph::Back => {
                let d = r * 0.55;
                f.stroke(&Path::line(Point::new(c.x + d, c.y), Point::new(c.x - d, c.y)), line);
                let head = Path::new(|b| {
                    b.move_to(Point::new(c.x - d * 0.1, c.y - d * 0.9));
                    b.line_to(Point::new(c.x - d, c.y));
                    b.line_to(Point::new(c.x - d * 0.1, c.y + d * 0.9));
                });
                f.stroke(&head, line.with_line_join(canvas::LineJoin::Round));
            }
            Glyph::Close => {
                let d = r * 0.5;
                f.stroke(&Path::line(Point::new(c.x - d, c.y - d), Point::new(c.x + d, c.y + d)), line);
                f.stroke(&Path::line(Point::new(c.x - d, c.y + d), Point::new(c.x + d, c.y - d)), line);
            }
            Glyph::Warn => {
                let tri = Path::new(|b| {
                    b.move_to(Point::new(c.x, c.y - r * 0.88));
                    b.line_to(Point::new(c.x + r * 0.98, c.y + r * 0.74));
                    b.line_to(Point::new(c.x - r * 0.98, c.y + r * 0.74));
                    b.close();
                });
                f.stroke(&tri, line.with_line_join(canvas::LineJoin::Round));
                f.stroke(&Path::line(Point::new(c.x, c.y - r * 0.3), Point::new(c.x, c.y + r * 0.22)), line);
                f.fill(&Path::circle(Point::new(c.x, c.y + r * 0.5), r * 0.09), self.color);
            }
            Glyph::Error => {
                f.stroke(&Path::circle(c, r * 0.88), line);
                let d = r * 0.3;
                f.stroke(&Path::line(Point::new(c.x - d, c.y - d), Point::new(c.x + d, c.y + d)), line);
                f.stroke(&Path::line(Point::new(c.x - d, c.y + d), Point::new(c.x + d, c.y - d)), line);
            }
            Glyph::Info => {
                f.stroke(&Path::circle(c, r * 0.88), line);
                f.fill(&Path::circle(Point::new(c.x, c.y - r * 0.4), r * 0.1), self.color);
                f.stroke(&Path::line(Point::new(c.x, c.y - r * 0.1), Point::new(c.x, c.y + r * 0.42)), line);
            }
            Glyph::Pin => {
                f.fill(&Path::circle(Point::new(c.x, c.y - r * 0.28), r * 0.4), self.color);
                f.stroke(&Path::line(Point::new(c.x, c.y + r * 0.1), Point::new(c.x, c.y + r * 0.85)), line);
            }
        }
        vec![f.into_geometry()]
    }
}

fn round_style(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let (bg, edge) = match status {
            button::Status::Hovered | button::Status::Pressed => (CARD_HI, ACCENT),
            _ if active => (CARD_HI, ACCENT),
            _ => (CARD, LINE),
        };
        button::Style {
            background: Some(bg.into()),
            text_color: TEXT,
            border: Border {
                color: edge,
                width: 1.0,
                radius: 13.0.into(),
            },
            ..Default::default()
        }
    }
}

fn icon_button<'a>(kind: Glyph, tip: &str, msg: Message, active: bool) -> Element<'a, Message> {
    icon_button_at(kind, tip, msg, active, iced::widget::tooltip::Position::Bottom)
}

fn icon_button_at<'a>(kind: Glyph, tip: &str, msg: Message, active: bool, at: iced::widget::tooltip::Position) -> Element<'a, Message> {
    let color = if active { ACCENT_HI } else { MUTED };
    let b = button(
        canvas(GlyphDraw { kind, color })
            .width(Length::Fixed(16.0))
            .height(Length::Fixed(16.0)),
    )
    .padding(5)
    .style(round_style(active))
    .on_press(msg);
    iced::widget::tooltip(b, container(text(tip.to_string()).size(12)).padding([3, 8]).style(card_style), at)
        .gap(6)
        .into()
}

/// Seconds-ago positions of the vertical grid lines for a chart showing `range` seconds.
fn time_ticks(range: f32) -> Vec<f32> {
    let step = if range <= 120.0 {
        30.0
    } else if range <= 300.0 {
        60.0
    } else if range <= 600.0 {
        120.0
    } else {
        180.0
    };
    let mut v = Vec::new();
    let mut t = range;
    while t > 0.5 {
        v.push(t);
        t -= step;
    }
    v.push(0.0);
    v
}

fn link_style(_: &Theme, status: button::Status) -> button::Style {
    let color = if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        ACCENT_HI
    } else {
        ACCENT
    };
    button::Style {
        background: None,
        text_color: color,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: RADIUS.into(),
        },
        ..Default::default()
    }
}

/// Empty when the daemon is the same build as this window.
const INSTALL_URL: &str = "https://github.com/mattcarvercom/mechctl#install";
const AMBER: Color = Color::from_rgb(0.9, 0.64, 0.24);

/// `--demo-setup NAME`: a fixed setup state for screenshots.
fn demo_setup(name: &str) -> Option<Setup> {
    Some(match name {
        "ready" => Setup::Ready,
        "mismatch" => Setup::Mismatch("0.1.0".into()),
        "not-installed" => Setup::NotInstalled,
        "needs-module" => Setup::NeedsModule,
        "stopped" => Setup::Stopped { enabled: false },
        "stopped-enabled" => Setup::Stopped { enabled: true },
        "failed" => Setup::Failed {
            result: "exit-code".into(),
        },
        "starting" => Setup::Starting,
        _ => return None,
    })
}

fn primary_button<'a>(label: &str, msg: Option<Message>) -> Element<'a, Message> {
    let b = button(text(label.to_string()).font(SEMI).size(14))
        .padding([8, 16])
        .style(seg_style(true));
    match msg {
        Some(m) => b.on_press(m).into(),
        None => b.into(),
    }
}

fn plain_button<'a>(label: &str, msg: Message) -> Element<'a, Message> {
    button(text(label.to_string()).font(SEMI).size(14))
        .padding([8, 16])
        .style(seg_style(false))
        .on_press(msg)
        .into()
}

/// The window's answer to "the background service is not working": what is wrong, in plain words, and a button.
fn setup_card<'a>(setup: &Setup, untested: Option<&str>, fixing: bool, journal: Option<&str>) -> Element<'a, Message> {
    let mut body: Column<Message> = column![].spacing(10);
    let wait = |label: &str, fix: Fix| {
        if fixing {
            primary_button(&t!("Waiting..."), None)
        } else {
            primary_button(label, Some(Message::Fix(fix)))
        }
    };
    let on_label = if untested.is_some() {
        t!("Turn it on anyway")
    } else {
        t!("Turn it on")
    };
    let title: String;
    match setup {
        Setup::NotInstalled => {
            title = t!("The background service is not installed");
            body = body
                .push(notice_text(Glyph::Info, TEXT, 13, t!("MechRevo Control reads the fans and changes profiles through a small system service (mechctl). Install the package for your system, or run packaging/install.sh from the release download.")))
                .push(plain_button(&t!("Installation instructions"), Message::OpenLink(INSTALL_URL)));
        }
        Setup::NeedsModule => {
            title = t!("A kernel module is missing");
            body = body.push(notice_text(Glyph::Warn, TEXT, 13, t!("The service talks to the laptop's embedded controller through the acpi_call kernel module, and it is not installed for this kernel.")));
            if Fix::InstallModule.argv().is_some() {
                body = body.push(wait(&t!("Install it"), Fix::InstallModule)).push(
                    text(t!("This uses your package manager and can take a minute while the module builds."))
                        .size(12)
                        .color(MUTED),
                );
            } else {
                let hint = health::module_hint();
                body = body
                    .push(text(hint.clone()).size(13).color(ACCENT_HI))
                    .push(small_button(&t!("Copy"), Message::Copy(hint)));
            }
            body = body.push(plain_button(&t!("Check again"), Message::Recheck));
        }
        Setup::Stopped { enabled } => {
            title = t!("The background service is not running");
            let why = if *enabled {
                t!("It is set to start at boot, but is not running right now.")
            } else {
                t!("It is also not set to start at boot.")
            };
            body = body
                .push(notice_text(
                    Glyph::Warn,
                    AMBER,
                    13,
                    t!("Without it this window cannot show fan speeds or change profiles. {why}", why = why),
                ))
                .push(wait(&on_label, Fix::TurnOn));
        }
        Setup::Failed { result } => {
            title = t!("The background service stopped with an error");
            body = body.push(notice_text(
                Glyph::Error,
                TEXT,
                13,
                t!(
                    "Its last run ended with: {result}. Turning it on again usually fixes this.",
                    result = result
                ),
            ));
            if let Some(j) = journal {
                body = body
                    .push(
                        container(text(j.to_string()).size(11).color(MUTED))
                            .padding(8)
                            .width(Length::Fill)
                            .style(inner_style),
                    )
                    .push(small_button(&t!("Copy log"), Message::Copy(j.to_string())));
            }
            body = body.push(wait(&t!("Try again"), Fix::TurnOn));
        }
        Setup::Starting => {
            title = t!("The background service is starting");
            body = body
                .push(notice_text(
                    Glyph::Info,
                    MUTED,
                    13,
                    t!("It should answer in a few seconds. If this stays, restart it."),
                ))
                .push(wait(&t!("Restart it"), Fix::Restart));
        }
        Setup::Ready | Setup::Mismatch(_) => return column![].into(),
    }
    let mut out: Column<Message> = column![card(&title, body.into())].spacing(10);
    if let Some(b) = untested.filter(|_| !matches!(setup, Setup::NotInstalled)) {
        out = out.push(card(
            &t!("This model has not been tested"),
            column![notice_text(
                Glyph::Warn,
                AMBER,
                13,
                t!(
                    "MechRevo Control was built and tested on the Wujie 14XA (board {tested}). This laptop reports board \"{b}\". The service writes to the embedded controller, whose layout differs between models, so turn it on only if you accept that.",
                    tested = health::TESTED_BOARD,
                    b = b
                )
            )]
            .into(),
        ));
    }
    out.into()
}

/// The daemon is running, but is not the build this window came with (an update did not restart it).
fn mismatch_card<'a>(daemon: &str, fixing: bool) -> Element<'a, Message> {
    let btn = if fixing {
        primary_button(&t!("Waiting for permission..."), None)
    } else {
        primary_button(&t!("Restart the service"), Some(Message::Fix(Fix::Restart)))
    };
    card(
        &t!("Update almost finished"),
        column![
            notice_text(
                Glyph::Info,
                TEXT,
                13,
                t!(
                    "The background service is still version {daemon}; this window is {current}. Restart the service to finish updating.",
                    daemon = daemon,
                    current = VERSION
                )
            ),
            btn
        ]
        .spacing(10)
        .into(),
    )
}

/// The Back button at the bottom, on the right where a dialog's confirm/cancel buttons sit.
fn back_row<'a>() -> Element<'a, Message> {
    container(plain_button(&t!("Back"), Message::ShowPage(Page::Main)))
        .width(Length::Fill)
        .align_x(Alignment::End)
        .into()
}

fn about_view<'a>(setup: &Setup, fixing: bool) -> Element<'a, Message> {
    let mut title = column![
        text(APP_NAME).font(BOLD).size(30),
        text(t!("Mechanical Revolution Control")).size(14).color(MUTED),
        text(t!("Version {v}", v = VERSION)).size(13).color(MUTED),
    ]
    .spacing(2);
    // only take up room when there is something to say, and say it with a button
    match setup {
        Setup::Ready => {}
        Setup::Mismatch(d) => {
            title = title.push(
                row![
                    notice(
                        Glyph::Warn,
                        12,
                        text(t!("The background service is {d}.", d = d)).size(12).color(AMBER)
                    ),
                    fix_button(&t!("Restart it"), Fix::Restart, fixing),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            );
        }
        _ => {
            title = title.push(
                row![
                    notice(
                        Glyph::Warn,
                        12,
                        text(t!("The background service is not running.")).size(12).color(AMBER)
                    ),
                    fix_button(&t!("Turn it on"), Fix::TurnOn, fixing),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            );
        }
    }
    let body = column![
        row![title, container(icon_button(Glyph::Back, &t!("Back"), Message::ShowPage(Page::Main), false)).width(Length::Fill).align_x(Alignment::End)],
        text(t!("Power, fan and battery-charge control for Mechrevo (Uniwill EC) laptops. Written in Rust, built and tested on the Wujie 14XA (AMD Ryzen 7 H 255)."))
            .size(14),
        card(
            &t!("Author"),
            column![
                text("mattcarvercom").font(SEMI).size(16),
                button(text("github.com/mattcarvercom").size(14))
                    .padding([4, 0])
                    .style(link_style)
                    .on_press(Message::OpenLink(GITHUB_URL)),
            ]
            .spacing(4)
            .into()
        ),
        card(
            &t!("What it controls"),
            column![
                text(t!("Power profile: through power-profiles-daemon.")).size(13),
                text(t!("Fans: the firmware's Auto curve, or Max (both fans 100%).")).size(13),
                text(t!("Battery charge limit: holds the battery near 60 to 90% on AC.")).size(13),
            ]
            .spacing(4)
            .into()
        ),
        card(
            &t!("License and credits"),
            column![
                text("Apache-2.0.").size(13),
                text(t!("Typeface: Manrope, SIL Open Font License 1.1, by the Manrope Project Authors."))
                    .size(13)
                    .color(MUTED),
                text(t!("Colour accent after mechrevo.com. Not affiliated with Mechrevo."))
                    .size(13)
                    .color(MUTED)
            ]
            .spacing(4)
            .into()
        ),
        back_row(),
    ]
    .spacing(12)
    .padding(16);
    container(scrollable(body))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(root_style)
        .into()
}

/// What the charge limit does right now, for the "?" next to it.
fn charge_tip(ch: &mech_core::ChargeStatus, battery: Option<u8>) -> String {
    if !ch.supported {
        return ch
            .note
            .clone()
            .unwrap_or_else(|| t!("The charge limit is unavailable on this laptop."));
    }
    if !ch.enabled {
        return t!("No limit: the battery charges all the way to 100% when plugged in.");
    }
    let l = ch.limit;
    let mut t = t!(
        "Stops charging near {l}% while plugged in. If the battery is already above {l}%, it is not drained to get there: plugged in, the laptop runs from the charger and the battery stays where it is. It only comes down toward {l}% when you unplug and use it.",
        l = l
    );
    if ch.holding {
        t.push_str(&format!(" {}", t!("Holding at {pct}% now.", pct = battery.unwrap_or(l))));
    }
    if let Some(n) = &ch.note {
        t.push(' ');
        t.push_str(n);
    }
    t
}

/// A small round "?" that explains itself on hover, so explanations do not crowd the page.
fn info_icon<'a>(tip: &str) -> Element<'a, Message> {
    let dot = container(
        canvas(GlyphDraw {
            kind: Glyph::Help,
            color: MUTED,
        })
        .width(Length::Fixed(12.0))
        .height(Length::Fixed(12.0)),
    )
    .padding(2)
    .style(|_| container::Style {
        background: Some(CARD_HI.into()),
        border: Border {
            color: LINE,
            width: 1.0,
            radius: 9.0.into(),
        },
        ..Default::default()
    });
    iced::widget::tooltip(
        dot,
        container(text(tip.to_string()).size(12))
            .padding([6, 10])
            .max_width(300)
            .style(card_style),
        iced::widget::tooltip::Position::Right,
    )
    .gap(6)
    .into()
}

/// Like `control_row`, with an optional explanation behind a "?" next to the label.
fn control_row_tip<'a>(label: &str, tip: Option<&str>, body: Element<'a, Message>) -> Element<'a, Message> {
    let mut l = row![text(label.to_string()).size(13).color(MUTED)]
        .spacing(6)
        .align_y(Alignment::Center);
    if let Some(t) = tip {
        l = l.push(info_icon(t));
    }
    row![container(l).width(Length::Fixed(132.0)), body]
        .spacing(10)
        .align_y(Alignment::Center)
        .into()
}

/// A card whose title carries a "?" with the explanation.
fn card_info<'a>(title: &str, tip: &str, body: Element<'a, Message>) -> Element<'a, Message> {
    card_info_end(title, tip, None, body)
}

/// `card_info` with a short muted note at the right end of the title row.
fn card_info_end<'a>(title: &str, tip: &str, end: Option<String>, body: Element<'a, Message>) -> Element<'a, Message> {
    let mut head = row![text(title.to_string()).font(SEMI).size(13).color(MUTED), info_icon(tip)]
        .spacing(6)
        .align_y(Alignment::Center);
    if let Some(e) = end {
        // a fixed height, so this row is no taller than the plain title row
        head = head
            .push(container(text("")).width(Length::Fill))
            .push(text(e).size(13).color(MUTED))
            .height(Length::Fixed(16.0));
    }
    container(column![head, body].spacing(10))
        .padding(12)
        .width(Length::Fill)
        .style(card_style)
        .into()
}

fn inner_style(_: &Theme) -> container::Style {
    container::Style {
        background: Some(BG.into()),
        border: Border {
            color: LINE,
            width: 1.0,
            radius: RADIUS.into(),
        },
        ..Default::default()
    }
}

fn card<'a>(title: &str, body: Element<'a, Message>) -> Element<'a, Message> {
    container(column![text(title.to_string()).font(SEMI).size(13).color(MUTED), body].spacing(10))
        .padding(12)
        .width(Length::Fill)
        .style(card_style)
        .into()
}

/// Chart line and card-title color of fan `i`.
fn fan_color(i: usize) -> Color {
    if i == 0 { ACCENT } else { ACCENT_HI }
}

// ---- history chart ----------------------------------------------------------

struct Chart {
    history: Vec<Sample>,
    now: Instant,
    /// Seconds of history shown across the width.
    range: f32,
}

/// Left axis (fan RPM) and right axis (CPU temperature), both drawn with four intervals
/// so that one set of grid lines serves both.
const RPM_MAX: f32 = 8000.0;
const T_MIN: f32 = 20.0;
const T_MAX: f32 = 100.0;
const MARGIN_L: f32 = 46.0;
const MARGIN_R: f32 = 40.0;
const MARGIN_T: f32 = 8.0;
const MARGIN_B: f32 = 20.0;

impl<Msg> canvas::Program<Msg> for Chart {
    type State = ();

    fn draw(&self, _: &(), renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        use iced::widget::text::Alignment as Align;
        let mut f = canvas::Frame::new(renderer, bounds.size());
        let (w, h) = (bounds.width, bounds.height);
        let (x0, x1, y0, y1) = (MARGIN_L, w - MARGIN_R, MARGIN_T, h - MARGIN_B);
        f.fill_rectangle(Point::new(x0, y0), iced::Size::new(x1 - x0, y1 - y0), BG);

        let label = |f: &mut canvas::Frame, text: String, at: Point, color: Color, align: Align, v: iced::alignment::Vertical| {
            f.fill_text(canvas::Text {
                content: text,
                position: at,
                color,
                size: Pixels(11.0),
                font: MANROPE,
                align_x: align,
                align_y: v,
                ..Default::default()
            });
        };
        let grid = canvas::Stroke::default().with_color(LINE).with_width(1.0);

        // horizontal grid + both value axes
        for i in 0..=4 {
            let frac = i as f32 / 4.0;
            let y = y1 - (y1 - y0) * frac;
            f.stroke(&canvas::Path::line(Point::new(x0, y), Point::new(x1, y)), grid);
            label(
                &mut f,
                format!("{:.0}", RPM_MAX * frac),
                Point::new(x0 - 6.0, y),
                ACCENT_HI,
                Align::Right,
                iced::alignment::Vertical::Center,
            );
            label(
                &mut f,
                format!("{:.0}°", T_MIN + (T_MAX - T_MIN) * frac),
                Point::new(x1 + 6.0, y),
                WARM,
                Align::Left,
                iced::alignment::Vertical::Center,
            );
        }

        // vertical grid + time axis, in seconds before now
        let x_at = |age: f32| x0 + (x1 - x0) * (1.0 - age / self.range);
        for age in time_ticks(self.range) {
            let x = x_at(age);
            f.stroke(&canvas::Path::line(Point::new(x, y0), Point::new(x, y1)), grid);
            let text = if age == 0.0 {
                t!("now")
            } else {
                format!("-{}:{:02}", (age as u32) / 60, (age as u32) % 60)
            };
            let align = if age == self.range {
                Align::Left
            } else if age == 0.0 {
                Align::Right
            } else {
                Align::Center
            };
            label(&mut f, text, Point::new(x, y1 + 4.0), MUTED, align, iced::alignment::Vertical::Top);
        }

        // series, positioned by when each sample was taken
        let age = |s: &Sample| self.now.saturating_duration_since(s.at).as_secs_f32();
        let series = |f: &mut canvas::Frame, pts: Vec<Point>, color: Color| {
            if pts.len() < 2 {
                return;
            }
            let path = canvas::Path::new(|b| {
                b.move_to(pts[0]);
                for p in &pts[1..] {
                    b.line_to(*p);
                }
            });
            f.stroke(&path, canvas::Stroke::default().with_color(color).with_width(2.0));
        };
        let in_range = |s: &&Sample| age(s) <= self.range;
        for (k, color) in [(0usize, ACCENT), (1, ACCENT_HI)] {
            let pts = self
                .history
                .iter()
                .filter(in_range)
                .filter_map(|s| s.rpm[k].map(|r| Point::new(x_at(age(s)), y1 - (y1 - y0) * (r as f32 / RPM_MAX).clamp(0.0, 1.0))))
                .collect();
            series(&mut f, pts, color);
        }
        for (k, (.., color)) in TEMPS.iter().enumerate() {
            let pts = self
                .history
                .iter()
                .filter(in_range)
                .filter_map(|s| {
                    s.temp[k].map(|t| Point::new(x_at(age(s)), y1 - (y1 - y0) * ((t - T_MIN) / (T_MAX - T_MIN)).clamp(0.0, 1.0)))
                })
                .collect();
            series(&mut f, pts, *color);
        }
        vec![f.into_geometry()]
    }
}

fn arg_value(flag: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == flag).and_then(|i| a.get(i + 1).cloned())
}

fn write_png(path: &str, w: u32, h: u32, rgba: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(rgba)?;
    Ok(())
}

/// `--dump-app-icon DIR`: write the application icon (PNGs and the SVG) for packaging/icons.
fn dump_app_icon(dir: &str) -> Result<(), Box<dyn std::error::Error>> {
    for size in [16u32, 22, 24, 32, 48, 64, 128, 256, 512] {
        let d = format!("{dir}/hicolor/{size}x{size}/apps");
        std::fs::create_dir_all(&d)?;
        write_png(&format!("{d}/{APP_ID}.png"), size, size, &icon::render_app(size))?;
    }
    let d = format!("{dir}/hicolor/scalable/apps");
    std::fs::create_dir_all(&d)?;
    std::fs::write(format!("{d}/{APP_ID}.svg"), icon::app_icon_svg())?;
    Ok(())
}

/// One window/tray per login: a second `mechgui` (for example from the application launcher) asks
/// the running one to show its window and exits. Returns true if this process should carry on.
fn become_single_instance() -> bool {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return true;
    };
    let path = std::path::Path::new(&dir).join("mechgui.sock");
    if let Ok(mut s) = UnixStream::connect(&path) {
        let _ = s.write_all(b"open\n");
        return false;
    }
    let _ = std::fs::remove_file(&path); // stale socket from a crashed instance
    match UnixListener::bind(&path) {
        Ok(l) => {
            std::thread::spawn(move || {
                for c in l.incoming().flatten() {
                    let mut line = String::new();
                    if BufReader::new(c).read_line(&mut line).is_ok() && line.trim() == "open" {
                        send(Event::Open);
                    }
                }
            });
            true
        }
        Err(_) => true,
    }
}

/// `--dump-icons FILE`: a contact sheet of the tray tiles (rows: power profiles, columns: fan letters).
fn dump_icons(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let letters = ['A', 'M', 'S', 'B', 'P', 'C'];
    let powers = [Some("power-saver"), Some("balanced"), Some("performance"), None];
    let (cell, pad) = (64u32, 12u32);
    // one more row than there are powers: Balanced again, with the update dot
    let rows = powers.len() + 1;
    let (w, h) = (pad + letters.len() as u32 * (cell + pad), pad + rows as u32 * (cell + pad));
    let mut img = vec![0u8; (w * h * 4) as usize];
    for px in img.chunks_mut(4) {
        px.copy_from_slice(&[0x2b, 0x2d, 0x38, 0xff]); // a panel-ish grey so transparency is visible
    }
    for r in 0..rows {
        let p = &powers[r.min(powers.len() - 1).min(if r == powers.len() { 1 } else { r })];
        for (c, l) in letters.iter().enumerate() {
            let mut tile = icon::render(cell, *l, icon::power_color(*p), icon::power_level(*p));
            if r == powers.len() {
                icon::badge(cell, &mut tile);
            }
            let (x0, y0) = (pad + c as u32 * (cell + pad), pad + r as u32 * (cell + pad));
            for y in 0..cell {
                for x in 0..cell {
                    let t = ((y * cell + x) * 4) as usize;
                    let a = tile[t] as u32;
                    let d = (((y0 + y) * w + x0 + x) * 4) as usize;
                    for k in 0..3 {
                        img[d + k] = ((tile[t + 1 + k] as u32 * a + img[d + k] as u32 * (255 - a)) / 255) as u8;
                    }
                }
            }
        }
    }
    write_png(path, w, h, &img)
}

fn tray_events() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(32, async |mut out: iced::futures::channel::mpsc::Sender<Message>| {
        let rx = EVENTS_RX.lock().unwrap().take();
        let Some(mut rx) = rx else {
            return std::future::pending::<()>().await;
        };
        while let Some(e) = rx.next().await {
            let _ = out.send(Message::Tray(e)).await;
        }
    })
}

fn main() -> iced::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("{APP_NAME} {VERSION}");
        return Ok(());
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "{APP_NAME} ({APP_EXPANDED}) {VERSION}\n\nUsage: mechgui [--tray]\n\n  --tray       start with only the tray icon (no window)\n  --version    print the version and exit\n  --help       print this help and exit\n\nA second mechgui asks the running one to show its window and exits.\nDeveloper switches: --screenshot FILE [--shot-delay SECS] [--shot-pad PX] [--lang CODE] [--page about|settings] [--mini] [--demo-update VERSION] [--demo-setup STATE] [--demo-board NAME], --dump-icons FILE, --dump-app-icon DIR\n  (--demo-setup: ready, mismatch, not-installed, needs-module, stopped, stopped-enabled, failed, starting)"
        );
        return Ok(());
    }
    if let Some(p) = arg_value("--dump-icons") {
        dump_icons(&p).expect("write icon sheet");
        return Ok(());
    }
    if let Some(p) = arg_value("--dump-app-icon") {
        dump_app_icon(&p).expect("write app icon");
        return Ok(());
    }
    // developer switch: show one of each notification and exit (to see them on this desktop)
    if args.iter().any(|a| a == "--test-notify") {
        for (summary, body, urgent) in [
            (
                t!("mechctl {v} is available", v = "9.9.9"),
                t!("You have {cur}. Open mechctl's Settings to update.", cur = VERSION),
                false,
            ),
            (
                t!("{name} is running hot", name = "CPU"),
                t!(
                    "{name} is at {temp} °C, above your alert level of {limit} °C. Check the vents, or set the fans to Max.",
                    name = "CPU",
                    temp = 96,
                    limit = 90
                ),
                true,
            ),
        ] {
            println!(
                "{summary}: {}",
                notify::send(&summary, &body, urgent).map_or_else(|e| e, |_| "sent".into())
            );
        }
        // stay on the bus a while, as the tray does, so the desktop does not drop them with the sender
        std::thread::sleep(Duration::from_secs(15));
        return Ok(());
    }
    if arg_value("--screenshot").is_none() {
        backend::apply_at_startup(Settings::load().always_on_top);
    }
    let (tx, rx) = mpsc::unbounded();
    let _ = EVENTS_TX.set(tx);
    *EVENTS_RX.lock().unwrap() = Some(rx);
    // the developer capture switches must be able to run next to the real instance
    if arg_value("--screenshot").is_none() && !become_single_instance() {
        return Ok(());
    }
    iced::daemon(boot, App::update, App::view)
        .title(|_: &App, _| APP_NAME.to_string())
        .subscription(App::subscription)
        .theme(|_: &App, _| app_theme())
        .font(include_bytes!("../assets/fonts/Manrope-regular.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/Manrope-medium.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/Manrope-semibold.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/Manrope-bold.ttf").as_slice())
        .default_font(MANROPE)
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chart_ticks_follow_the_range() {
        assert_eq!(time_ticks(120.0), vec![120.0, 90.0, 60.0, 30.0, 0.0]);
        assert_eq!(time_ticks(300.0), vec![300.0, 240.0, 180.0, 120.0, 60.0, 0.0]);
        assert_eq!(time_ticks(900.0), vec![900.0, 720.0, 540.0, 360.0, 180.0, 0.0]);
        for r in CHART_RANGES {
            let t = time_ticks(r as f32);
            assert_eq!(t[0], r as f32);
            assert_eq!(*t.last().unwrap(), 0.0);
        }
    }

    #[test]
    fn history_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("mechgui-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // SAFETY: only this test touches the variable
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &dir) };
        let now = Instant::now();
        let mut h = VecDeque::new();
        for k in 0..3u64 {
            h.push_back(Sample {
                at: now - Duration::from_secs(10 * (3 - k)),
                rpm: [Some(2000 + k as u32), None],
                temp: [Some(40.0 + k as f32), None, Some(31.0)],
            });
        }
        save_history(&h);
        let back = load_history();
        assert_eq!(back.len(), 3);
        assert_eq!(back[2].rpm, [Some(2002), None]);
        assert_eq!(back[0].temp, [Some(40.0), None, Some(31.0)]);
        assert!(load_history().is_empty(), "the file is used once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn intel_and_amd_sensors_are_both_read() {
        let t = |source: &str, label: &str, celsius: f32| mech_core::Temp {
            source: source.into(),
            label: label.into(),
            celsius,
        };
        let intel = Status {
            temps: vec![t("coretemp", "Package id 0", 61.0), t("nvme", "Composite", 33.0)],
            ..Default::default()
        };
        assert_eq!(temps_now(&intel), [Some(61.0), None, Some(33.0)]);
        let arc = Status {
            temps: vec![t("coretemp", "Package id 0", 60.0), t("i915", "temp1", 48.0)],
            ..Default::default()
        };
        assert_eq!(temps_now(&arc), [Some(60.0), Some(48.0), None]);
        let xe = Status {
            temps: vec![t("xe", "pkg", 52.0)],
            ..Default::default()
        };
        assert_eq!(temps_now(&xe), [None, Some(52.0), None]);
        let amd = Status {
            temps: vec![t("k10temp", "Tctl", 50.0), t("amdgpu", "edge", 40.0), t("nvme", "Composite", 30.0)],
            ..Default::default()
        };
        assert_eq!(temps_now(&amd), [Some(50.0), Some(40.0), Some(30.0)]);
    }

    #[test]
    fn ages_read_naturally() {
        assert_eq!(ago(1000, 1030), "just now");
        assert_eq!(ago(1000, 1000 + 600), "10 min ago");
        assert_eq!(ago(1000, 1000 + 7200), "2 h ago");
        assert_eq!(ago(1000, 1000 + 3 * 86_400), "3 days ago");
        assert_eq!(ago(5000, 1000), "just now", "a clock set back is not a negative age");
    }

    #[test]
    fn history_is_kept_for_the_longest_range() {
        assert_eq!(HISTORY_SECS, *CHART_RANGES.iter().max().unwrap() as f32);
    }

    #[test]
    fn the_charge_note_says_the_laptop_runs_from_the_charger() {
        let ch = |enabled, holding| mech_core::ChargeStatus {
            enabled,
            limit: 80,
            supported: true,
            holding,
            note: None,
        };
        let on = charge_tip(&ch(true, true), Some(100));
        assert!(on.contains("runs from the charger"), "{on}");
        assert!(on.contains("not drained"), "{on}");
        assert!(on.contains("Holding at 100%"), "{on}");
        assert!(charge_tip(&ch(false, false), Some(100)).contains("100%"));
        let off = mech_core::ChargeStatus {
            supported: false,
            note: Some("not on this BIOS".into()),
            ..ch(true, false)
        };
        assert_eq!(charge_tip(&off, None), "not on this BIOS");
    }
}
