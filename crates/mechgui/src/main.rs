//! mechgui: tray icon (right-click to pick power/fan profiles) plus a window.

mod health;
mod icon;

use health::{Fix, Setup};
use iced::futures::channel::{mpsc, oneshot};
use iced::futures::{SinkExt, StreamExt};
use iced::widget::{Column, button, canvas, column, container, progress_bar, row, scrollable, text};
use iced::{Alignment, Border, Color, Element, Font, Length, Rectangle, Renderer, Subscription, Task, Theme, font, mouse};
use iced::{Pixels, Point, window};
use ksni::blocking::{Handle, TrayMethods};
use mech_core::{Request, SOCKET_PATH, Status, set_profile, status_any};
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
    l.map(|v| format!("{v}%")).unwrap_or_else(|| "Off".into())
}

fn pretty_power(n: &str) -> String {
    match n {
        "power-saver" => "Power saver".into(),
        "balanced" => "Balanced".into(),
        "performance" => "Performance".into(),
        o => o.into(),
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
}

fn rpm_line(st: &Status) -> String {
    let r: Vec<String> = st.fans.iter().filter_map(|f| f.rpm).map(|r| r.to_string()).collect();
    if r.is_empty() {
        "RPM n/a".into()
    } else {
        format!("{} RPM", r.join(" / "))
    }
}

fn summary(st: &Status) -> String {
    let power = st.power_profile.as_deref().map(pretty_power).unwrap_or_else(|| "?".into());
    let chg = match st.charge.as_ref().filter(|c| c.supported) {
        Some(c) if c.enabled => format!(" · Limit {}%", c.limit),
        _ => String::new(),
    };
    format!(
        "{} · Fan {} · {}{}",
        power,
        st.fan_profile.as_deref().unwrap_or("?"),
        rpm_line(st),
        chg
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
            .map(|&s| ksni::Icon {
                width: s as i32,
                height: s as i32,
                data: icon::render(s, letter, bg, level),
            })
            .collect()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: APP_NAME.into(),
            description: summary(&self.status),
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
        if st.version.is_none() {
            // no daemon: the window explains why and can fix it
            v.push(
                StandardItem {
                    label: "Background service not running: open to set up".into(),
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
                        label: if pretty { pretty_power(n) } else { n.clone() },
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
                "Power profile",
                st.power_profiles.clone(),
                st.power_profile.clone(),
                |name| Request::SetPowerProfile { name },
                true,
            ));
        }
        if !st.fan_profiles.is_empty() {
            v.push(radio(
                "Fan profile",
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
                    label: "Battery charge limit".into(),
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
                label: "Show window".into(),
                activate: Box::new(|_| send(Event::Open)),
                ..Default::default()
            }
            .into(),
        );
        v.push(
            StandardItem {
                label: "About".into(),
                activate: Box::new(|_| send(Event::About)),
                ..Default::default()
            }
            .into(),
        );
        v.push(
            StandardItem {
                label: "Quit".into(),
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
const HISTORY_SECS: f32 = 120.0;

#[derive(Clone, Copy)]
struct Sample {
    at: Instant,
    rpm: [Option<u32>; 2],
    cpu: Option<f32>,
}

struct App {
    status: Status,
    history: VecDeque<Sample>,
    window: Option<window::Id>,
    busy: bool,
    error: Option<String>,
    tray: Option<Handle<MechTray>>,
    about: bool,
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
    /// The window height last asked for.
    height: f32,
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
    Opened,
    /// What `health::probe` found out about a daemon that is not answering.
    Probed(Box<Setup>),
    /// The setup card's button.
    Fix(Fix),
    Fixed(Result<(), String>),
    Recheck,
    LoginState(Option<bool>),
    SetLogin(bool),
    LoginSet(Result<(), String>),
    ShowAbout(bool),
    OpenLink(&'static str),
    Closed(window::Id),
    /// `--screenshot`: capture the window's own pixels and exit.
    Shot(window::Screenshot),
    TakeShot,
}

const WINDOW_W: f32 = 560.0;

/// Window height that fits the content of each screen, so a short screen is not a short card in a tall empty window.
/// Measured from captures of each screen (content bottom, logical px) plus 24 px of slack; the content still
/// scrolls if a message ever makes it taller.
fn height_for(setup: &Setup, about: bool, login: bool, untested: bool) -> f32 {
    const PAD: f32 = 24.0;
    let h = if about {
        // About, with the Startup card when the tray has a unit to toggle
        564.0 + if login { 121.0 } else { 0.0 }
    } else {
        match setup {
            Setup::Ready => 835.0 + if untested { 43.0 } else { 0.0 },
            Setup::Mismatch(_) => 973.0 + if untested { 43.0 } else { 0.0 },
            Setup::NotInstalled => 341.0,
            other => {
                let base = match other {
                    Setup::Starting => 307.0,
                    Setup::NeedsModule => 378.0,
                    _ => 324.0, // stopped, failed
                };
                base + if untested { 129.0 } else { 0.0 }
            }
        }
    };
    (h + PAD).max(320.0)
}

fn window_settings(height: f32) -> window::Settings {
    let icon = window::icon::from_rgba(icon::render_app(64), 64, 64).ok();
    window::Settings {
        icon,
        platform_specific: window::settings::PlatformSpecific {
            // Wayland and X11 shells find the dock icon through the .desktop file of this name
            // (packaging/mechgui.desktop).
            application_id: APP_ID.to_string(),
            ..Default::default()
        },
        size: iced::Size::new(WINDOW_W, height),
        min_size: Some(iced::Size::new(480.0, 300.0)),
        ..Default::default()
    }
}

fn cpu_temp(st: &Status) -> Option<f32> {
    st.temps
        .iter()
        .find(|t| t.source == "k10temp" && t.label == "Tctl")
        .map(|t| t.celsius)
}

fn boot() -> (App, Task<Message>) {
    let status = status_any(Path::new(SOCKET_PATH));
    let tray = MechTray { status: status.clone() }
        .spawn()
        .map_err(|e| eprintln!("mechgui: tray unavailable: {e} (GNOME needs an AppIndicator extension)"))
        .ok();
    let tray_only = std::env::args().any(|a| a == "--tray");
    let mut app = App {
        status,
        history: VecDeque::new(),
        window: None,
        busy: false,
        error: None,
        tray,
        about: arg_value("--page").as_deref() == Some("about"),
        setup: Setup::Ready,
        untested: health::untested_board(health::board_name().as_deref()),
        probing: false,
        fixing: false,
        login: None,
        demo: arg_value("--demo-setup").and_then(|n| demo_setup(&n)),
        height: 0.0,
    };
    if arg_value("--demo-board").is_some() {
        app.untested = arg_value("--demo-board");
    }
    if let Some(d) = &app.demo {
        app.setup = d.clone();
    } else if app.status.version.as_deref() != Some(VERSION) {
        // find out now, so the window opens at the right size instead of jumping once the probe returns
        app.setup = health::probe(app.status.version.clone(), VERSION);
    }
    app.height = app.wanted_height();
    app.record();
    let task = if tray_only {
        Task::none()
    } else {
        let (id, t) = window::open(window_settings(app.wanted_height()));
        app.window = Some(id);
        let open = t.map(|_| Message::Opened);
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
    let login = if app.about {
        blocking(health::login_enabled).map(Message::LoginState)
    } else {
        Task::none()
    };
    (app, Task::batch([task, App::fetch(), login]))
}

impl App {
    fn record(&mut self) {
        let rpm = |i: usize| self.status.fans.get(i).and_then(|f| f.rpm);
        let now = Instant::now();
        let s = Sample {
            at: now,
            rpm: [rpm(0), rpm(1)],
            cpu: cpu_temp(&self.status),
        };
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
            h.update(move |t| t.status = st);
        }
    }

    fn fetch() -> Task<Message> {
        blocking(|| Box::new(status_any(Path::new(SOCKET_PATH)))).map(Message::Got)
    }

    /// Height this screen needs (see `height_for`).
    fn wanted_height(&self) -> f32 {
        height_for(&self.setup, self.about, self.login.is_some(), self.untested.is_some())
    }

    fn update(&mut self, m: Message) -> Task<Message> {
        let task = self.handle(m);
        let want = self.wanted_height();
        match self.window {
            Some(id) if (want - self.height).abs() > 0.5 => {
                self.height = want;
                Task::batch([task, window::resize(id, iced::Size::new(WINDOW_W, want))])
            }
            _ => task,
        }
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
                self.check_health()
            }
            Message::Probed(setup) => {
                self.probing = false;
                if self.demo.is_none() {
                    self.setup = *setup;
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
                if let Err(e) = r {
                    self.error = Some(e);
                }
                Self::fetch()
            }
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
            Message::Tray(Event::Open) => match self.window {
                Some(id) => window::gain_focus(id),
                None => {
                    let (id, t) = window::open(window_settings(self.wanted_height()));
                    self.window = Some(id);
                    t.map(|_| Message::Opened)
                }
            },
            Message::Tray(Event::Toggle) => match self.window {
                Some(id) => window::close(id),
                None => {
                    self.height = self.wanted_height();
                    let (id, t) = window::open(window_settings(self.height));
                    self.window = Some(id);
                    t.map(|_| Message::Opened)
                }
            },
            Message::Tray(Event::Quit) => iced::exit(),
            Message::Tray(Event::Done(r)) => {
                match &r {
                    Err(e) => {
                        self.error = Some(e.clone());
                        let _ = std::process::Command::new("notify-send").args([APP_NAME, e]).spawn();
                    }
                    Ok(()) => self.error = None,
                }
                Self::fetch()
            }
            Message::Opened => Task::none(),
            Message::ShowAbout(b) => {
                self.about = b;
                if b {
                    blocking(health::login_enabled).map(Message::LoginState)
                } else {
                    Task::none()
                }
            }
            Message::OpenLink(url) => {
                let _ = std::process::Command::new("xdg-open").arg(url).spawn();
                Task::none()
            }
            Message::Tray(Event::About) => {
                self.about = true;
                match self.window {
                    Some(id) => window::gain_focus(id),
                    None => {
                        let (id, t) = window::open(window_settings(self.wanted_height()));
                        self.window = Some(id);
                        t.map(|_| Message::Opened)
                    }
                }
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
                }
                Task::none()
            }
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
        blocking(move || Box::new(health::probe(daemon, VERSION))).map(Message::Probed)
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
            Subscription::run(tray_events),
        ])
    }

    fn view(&self, _id: window::Id) -> Element<'_, Message> {
        if self.about {
            return about_view(self.status.version.as_deref(), self.login);
        }
        let st = &self.status;
        let mut c: Column<Message> = column![].spacing(10).padding(16);

        // header
        let batt = st
            .battery
            .as_ref()
            .map(|b| format!("{}%  {}", b.percent, b.status))
            .unwrap_or_default();
        c = c.push(
            row![
                // the window title already says MechRevo Control: spell it out once here, small
                text(APP_EXPANDED).size(13).color(MUTED),
                container(text(batt).size(13).color(MUTED))
                    .width(Length::Fill)
                    .align_x(Alignment::End),
            ]
            .align_y(Alignment::Center),
        );

        if self.busy {
            c = c.push(text("Applying...").size(13).color(MUTED));
        }
        if let Some(e) = &self.error {
            c = c.push(text(format!("Error: {e}")).size(13).color(WARM));
        }
        for w in &st.warnings {
            c = c.push(text(format!("Warning: {w}")).size(13).color(Color::from_rgb(0.9, 0.64, 0.24)));
        }

        // not talking to a healthy daemon: say why, and offer the fix, instead of a window full of dashes
        let healthy = matches!(self.setup, Setup::Ready | Setup::Mismatch(_));
        if let Setup::Mismatch(d) = &self.setup {
            c = c.push(mismatch_card(d, self.fixing));
        }
        if !healthy {
            c = c.push(setup_card(&self.setup, self.untested.as_deref(), self.fixing));
        } else if let Some(b) = &self.untested {
            c = c.push(
                text(format!(
                    "This laptop (board {b}) is not the tested model; fan and charge control may misbehave."
                ))
                .size(13)
                .color(Color::from_rgb(0.9, 0.64, 0.24)),
            );
        }

        // controls: one card, three rows
        if healthy {
            let fan_note = "Auto is the firmware's own curve. Max runs both fans at 100%.";
            let mut controls: Column<Message> = column![
                control_row("Power", self.choices(&st.power_profiles, st.power_profile.as_deref(), true)),
                control_row("Fans", self.choices(&st.fan_profiles, st.fan_profile.as_deref(), false)),
            ]
            .spacing(10);
            let mut notes = vec![fan_note.to_string()];
            if let Some(ch) = &st.charge {
                controls = controls.push(control_row("Charge limit", self.charge_choices(ch)));
                if !ch.supported {
                    notes.push(ch.note.clone().unwrap_or_else(|| "Charge limit unavailable.".into()));
                } else if ch.enabled {
                    let hold = if ch.holding {
                        format!(
                            "Holding the battery at {}% while plugged in.",
                            st.battery.as_ref().map(|b| b.percent).unwrap_or(ch.limit)
                        )
                    } else {
                        format!("Charging stops near {}% while plugged in.", ch.limit)
                    };
                    notes.push(hold);
                    if let Some(n) = &ch.note {
                        notes.push(n.clone());
                    }
                }
            }
            for n in notes {
                controls = controls.push(text(n).size(12).color(MUTED));
            }
            c = c.push(card("Controls", controls.into()));
        }

        // fans
        if healthy {
            let mut fans = row![].spacing(12);
            for f in &st.fans {
                let duty = f.percent.unwrap_or(0) as f32;
                let rpm = f.rpm.map(|r| r.to_string()).unwrap_or_else(|| "n/a".into());
                let hot = if f.rpm.unwrap_or(0) > 0 { ACCENT } else { MUTED };
                fans = fans.push(
                    container(
                        column![
                            text(f.label.clone()).size(12).color(MUTED),
                            row![text(rpm).font(BOLD).size(34).color(hot), text(" RPM").size(13).color(MUTED)].align_y(Alignment::End),
                            progress_bar(0.0..=100.0, duty)
                                .length(Length::Fill)
                                .girth(6)
                                .style(bar_style(ACCENT)),
                            text(format!("duty {duty:.0}%")).size(12).color(MUTED),
                        ]
                        .spacing(6),
                    )
                    .padding(12)
                    .width(Length::Fill)
                    .style(inner_style),
                );
            }
            if st.fans.is_empty() {
                fans = fans.push(text("Fans not readable (is acpi_call loaded?)").size(13).color(MUTED));
            }
            c = c.push(card("Fans", fans.into()));

            // history
            let chart = canvas(Chart {
                history: self.history.iter().copied().collect(),
                now: Instant::now(),
            })
            .width(Length::Fill)
            .height(Length::Fixed(150.0));
            c = c.push(card("Last two minutes", column![chart, legend()].spacing(4).into()));
        }

        // temperatures
        let mut temps: Column<Message> = column![].spacing(6);
        for t in st.temps.iter().filter(|t| {
            matches!(
                (t.source.as_str(), t.label.as_str()),
                ("k10temp", "Tctl") | ("amdgpu", "edge") | ("nvme", "Composite")
            )
        }) {
            let (name, max) = match t.source.as_str() {
                "k10temp" => ("CPU", 100.0),
                "amdgpu" => ("iGPU", 100.0),
                _ => ("SSD", 85.0),
            };
            let color = if t.celsius > max - 12.0 { WARM } else { GOOD };
            temps = temps.push(
                row![
                    text(name).size(13).width(Length::Fixed(60.0)),
                    progress_bar(0.0..=max, t.celsius)
                        .length(Length::Fill)
                        .girth(6)
                        .style(bar_style(color)),
                    text(format!("{:.0} °C", t.celsius))
                        .size(13)
                        .width(Length::Fixed(60.0))
                        .align_x(Alignment::End),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            );
        }
        c = c.push(card("Temperatures", temps.into()));

        c = c.push(
            row![
                text(match daemon_mismatch(st.version.as_deref()) {
                    None => format!("Version {VERSION}"),
                    Some(m) => format!("Version {VERSION}  ({m})"),
                })
                .size(12)
                .color(MUTED),
                container(
                    button(text("About").size(12))
                        .padding([4, 10])
                        .style(link_style)
                        .on_press(Message::ShowAbout(true))
                )
                .width(Length::Fill)
                .align_x(Alignment::End),
            ]
            .align_y(Alignment::Center),
        );

        container(scrollable(c))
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
            return text("unavailable").size(13).color(MUTED).into();
        }
        let mut r = row![].spacing(8);
        for n in names {
            let label = if power { pretty_power(n) } else { n.clone() };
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
fn setup_card<'a>(setup: &Setup, untested: Option<&str>, fixing: bool) -> Element<'a, Message> {
    let mut body: Column<Message> = column![].spacing(10);
    let wait = |label: &str, fix: Fix| {
        if fixing {
            primary_button("Waiting for permission...", None)
        } else {
            primary_button(label, Some(Message::Fix(fix)))
        }
    };
    let on_label = if untested.is_some() { "Turn it on anyway" } else { "Turn it on" };
    let title;
    match setup {
        Setup::NotInstalled => {
            title = "The background service is not installed";
            body = body
                .push(text("MechRevo Control reads the fans and changes profiles through a small system service (mechctl). Install the package for your system, or run packaging/install.sh from the release download.").size(13))
                .push(plain_button("Installation instructions", Message::OpenLink(INSTALL_URL)));
        }
        Setup::NeedsModule => {
            title = "A kernel module is missing";
            body = body
                .push(text("The service talks to the laptop's embedded controller through the acpi_call kernel module, and it is not installed for this kernel.").size(13))
                .push(text(health::module_hint()).size(13).color(ACCENT_HI))
                .push(text("Install it, then check again.").size(13).color(MUTED))
                .push(plain_button("Check again", Message::Recheck));
        }
        Setup::Stopped { enabled } => {
            title = "The background service is not running";
            let why = if *enabled {
                "It is set to start at boot, but is not running right now."
            } else {
                "It is also not set to start at boot."
            };
            body = body
                .push(text(format!("Without it this window cannot show fan speeds or change profiles. {why}")).size(13))
                .push(wait(on_label, Fix::TurnOn));
        }
        Setup::Failed { result } => {
            title = "The background service stopped with an error";
            body = body
                .push(text(format!("Its last run ended with: {result}. Turning it on again usually fixes this. If it keeps failing, the reason is in: journalctl -u mechctl")).size(13))
                .push(wait("Try again", Fix::TurnOn));
        }
        Setup::Starting => {
            title = "The background service is starting";
            body = body
                .push(text("It should answer in a few seconds. If this stays, restart it.").size(13))
                .push(wait("Restart it", Fix::Restart));
        }
        Setup::Ready | Setup::Mismatch(_) => return column![].into(),
    }
    let mut out: Column<Message> = column![card(title, body.into())].spacing(10);
    if let Some(b) = untested.filter(|_| !matches!(setup, Setup::NotInstalled)) {
        out = out.push(card(
            "This model has not been tested",
            column![text(format!(
                "MechRevo Control was built and tested on the Wujie 14XA (board {}). This laptop reports board \"{b}\". The service writes to the embedded controller, whose layout differs between models, so turn it on only if you accept that.",
                health::TESTED_BOARD
            ))
            .size(13)
            .color(AMBER)]
            .into(),
        ));
    }
    out.into()
}

/// The daemon is running, but is not the build this window came with (an update did not restart it).
fn mismatch_card<'a>(daemon: &str, fixing: bool) -> Element<'a, Message> {
    let btn = if fixing {
        primary_button("Waiting for permission...", None)
    } else {
        primary_button("Restart the service", Some(Message::Fix(Fix::Restart)))
    };
    card(
        "Update almost finished",
        column![
            text(format!(
                "The background service is still version {daemon}; this window is {VERSION}. Restart the service to finish updating."
            ))
            .size(13),
            btn
        ]
        .spacing(10)
        .into(),
    )
}

/// About page: should the tray start at login? Hidden when there is no user unit to toggle.
fn startup_card<'a>(login: Option<bool>) -> Element<'a, Message> {
    match login {
        None => column![].into(),
        Some(on) => card(
            "Startup",
            column![
                text("Show the tray icon when you log in.").size(13),
                row![
                    button(text("On").font(SEMI).size(14))
                        .padding([8, 16])
                        .style(seg_style(on))
                        .on_press(Message::SetLogin(true)),
                    button(text("Off").font(SEMI).size(14))
                        .padding([8, 16])
                        .style(seg_style(!on))
                        .on_press(Message::SetLogin(false)),
                ]
                .spacing(8),
            ]
            .spacing(8)
            .into(),
        ),
    }
}

fn daemon_mismatch(daemon: Option<&str>) -> Option<String> {
    match daemon {
        Some(d) if d == VERSION => None,
        Some(d) => Some(format!("daemon is {d}: restart mechctl.service to match")),
        None => Some("daemon not running".into()),
    }
}

fn about_view<'a>(daemon: Option<&str>, login: Option<bool>) -> Element<'a, Message> {
    let mut title = column![
        text(APP_NAME).font(BOLD).size(30),
        text(APP_EXPANDED).size(14).color(MUTED),
        text(format!("Version {VERSION}")).size(13).color(MUTED),
    ]
    .spacing(2);
    // only take up room when there is something to say
    if let Some(m) = daemon_mismatch(daemon) {
        title = title.push(text(m).size(12).color(Color::from_rgb(0.9, 0.64, 0.24)));
    }
    let mut body = column![
        title,
        text("Power, fan and battery-charge control for Mechrevo (Uniwill EC) laptops. Written in Rust, built and tested on the Wujie 14XA (AMD Ryzen 7 H 255).")
            .size(14),
        card(
            "Author",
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
            "What it controls",
            column![
                text("Power profile: through power-profiles-daemon.").size(13),
                text("Fans: the firmware's Auto curve, or Max (both fans 100%).").size(13),
                text("Battery charge limit: holds the battery near 60 to 90% on AC.").size(13),
            ]
            .spacing(4)
            .into()
        ),
        card(
            "License and credits",
            column![
                text("Apache-2.0.").size(13),
                text("Typeface: Manrope, SIL Open Font License 1.1, by the Manrope Project Authors.")
                    .size(13)
                    .color(MUTED),
                text("Colour accent after mechrevo.com. Not affiliated with Mechrevo.")
                    .size(13)
                    .color(MUTED)
            ]
            .spacing(4)
            .into()
        ),
    ]
    .spacing(12)
    .padding(16);
    if login.is_some() {
        body = body.push(startup_card(login));
    }
    body = body.push(
        button(text("Back").font(SEMI).size(14))
            .padding([8, 16])
            .style(seg_style(false))
            .on_press(Message::ShowAbout(false)),
    );
    container(body).width(Length::Fill).height(Length::Fill).style(root_style).into()
}

fn control_row<'a>(label: &str, body: Element<'a, Message>) -> Element<'a, Message> {
    row![text(label.to_string()).size(13).color(MUTED).width(Length::Fixed(92.0)), body]
        .spacing(10)
        .align_y(Alignment::Center)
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

fn legend<'a>() -> Element<'a, Message> {
    row![
        text("● Fan 1 RPM (left axis)").size(12).color(ACCENT),
        text("● Fan 2 RPM (left axis)").size(12).color(ACCENT_HI),
        text("● CPU °C (right axis)").size(12).color(WARM)
    ]
    .spacing(16)
    .into()
}

// ---- history chart ----------------------------------------------------------

struct Chart {
    history: Vec<Sample>,
    now: Instant,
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
        let x_at = |age: f32| x0 + (x1 - x0) * (1.0 - age / HISTORY_SECS);
        for age in [120.0_f32, 90.0, 60.0, 30.0, 0.0] {
            let x = x_at(age);
            f.stroke(&canvas::Path::line(Point::new(x, y0), Point::new(x, y1)), grid);
            let text = if age == 0.0 {
                "now".to_string()
            } else {
                format!("-{}:{:02}", (age as u32) / 60, (age as u32) % 60)
            };
            let align = if age == HISTORY_SECS {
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
        let in_range = |s: &&Sample| age(s) <= HISTORY_SECS;
        for (k, color) in [(0usize, ACCENT), (1, ACCENT_HI)] {
            let pts = self
                .history
                .iter()
                .filter(in_range)
                .filter_map(|s| s.rpm[k].map(|r| Point::new(x_at(age(s)), y1 - (y1 - y0) * (r as f32 / RPM_MAX).clamp(0.0, 1.0))))
                .collect();
            series(&mut f, pts, color);
        }
        let pts = self
            .history
            .iter()
            .filter(in_range)
            .filter_map(|s| {
                s.cpu
                    .map(|t| Point::new(x_at(age(s)), y1 - (y1 - y0) * ((t - T_MIN) / (T_MAX - T_MIN)).clamp(0.0, 1.0)))
            })
            .collect();
        series(&mut f, pts, WARM);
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
    let (w, h) = (pad + letters.len() as u32 * (cell + pad), pad + powers.len() as u32 * (cell + pad));
    let mut img = vec![0u8; (w * h * 4) as usize];
    for px in img.chunks_mut(4) {
        px.copy_from_slice(&[0x2b, 0x2d, 0x38, 0xff]); // a panel-ish grey so transparency is visible
    }
    for (r, p) in powers.iter().enumerate() {
        for (c, l) in letters.iter().enumerate() {
            let tile = icon::render(cell, *l, icon::power_color(*p), icon::power_level(*p));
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
            "{APP_NAME} ({APP_EXPANDED}) {VERSION}\n\nUsage: mechgui [--tray]\n\n  --tray       start with only the tray icon (no window)\n  --version    print the version and exit\n  --help       print this help and exit\n\nA second mechgui asks the running one to show its window and exits.\nDeveloper switches: --screenshot FILE [--shot-delay SECS] [--page about] [--demo-setup STATE] [--demo-board NAME], --dump-icons FILE, --dump-app-icon DIR\n  (--demo-setup: ready, mismatch, not-installed, needs-module, stopped, stopped-enabled, failed, starting)"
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
