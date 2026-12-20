//! mechgui: tray icon (right-click to pick power/fan profiles) plus a window.

use iced::futures::channel::{mpsc, oneshot};
use iced::futures::{SinkExt, StreamExt};
use iced::widget::{button, column, container, row, scrollable, text, Column};
use iced::{window, Element, Length, Subscription, Task, Theme};
use ksni::blocking::{Handle, TrayMethods};
use mech_core::{Request, SOCKET_PATH, Status, set_profile, status_any};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const POLL: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
enum Event {
    Open,
    Quit,
    /// A tray action finished (Ok) or failed (Err).
    Done(Result<(), String>),
}

static EVENTS_RX: Mutex<Option<mpsc::UnboundedReceiver<Event>>> = Mutex::new(None);
static EVENTS_TX: OnceLock<mpsc::UnboundedSender<Event>> = OnceLock::new();

fn send(e: Event) {
    if let Some(tx) = EVENTS_TX.get() {
        let _ = tx.unbounded_send(e);
    }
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

// ---- tray -----------------------------------------------------------------

struct MechTray {
    summary: String,
    power: Vec<String>,
    power_sel: usize,
    fan: Vec<String>,
    fan_sel: usize,
}

impl MechTray {
    fn from_status(st: &Status) -> Self {
        let mut t = MechTray { summary: String::new(), power: vec![], power_sel: 0, fan: vec![], fan_sel: 0 };
        t.apply(st);
        t
    }

    fn apply(&mut self, st: &Status) {
        self.summary = summarize(st);
        self.power = st.power_profiles.clone();
        self.power_sel = st.power_profile.as_ref().and_then(|p| self.power.iter().position(|x| x == p)).unwrap_or(0);
        self.fan = st.fan_profiles.clone();
        self.fan_sel = st.fan_profile.as_ref().and_then(|p| self.fan.iter().position(|x| x == p)).unwrap_or(0);
    }
}

/// Apply a profile from a tray click without blocking the tray's thread
/// (the first manual fan profile takes ~13 s while the EC table is set up).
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
        format!("mechctl: {}", self.summary)
    }
    fn icon_name(&self) -> String {
        "sensors-fan-symbolic".into()
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        send(Event::Open);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let mut v: Vec<ksni::MenuItem<Self>> = vec![
            StandardItem { label: self.summary.clone(), enabled: false, ..Default::default() }.into(),
            MenuItem::Separator,
        ];
        if !self.power.is_empty() {
            v.push(
                SubMenu {
                    label: "Power profile".into(),
                    submenu: vec![RadioGroup {
                        selected: self.power_sel,
                        select: Box::new(|t: &mut Self, i| {
                            if let Some(n) = t.power.get(i).cloned() {
                                t.power_sel = i;
                                tray_apply(Request::SetPowerProfile { name: n });
                            }
                        }),
                        options: self.power.iter().map(|n| RadioItem { label: pretty_power(n), ..Default::default() }).collect(),
                    }
                    .into()],
                    ..Default::default()
                }
                .into(),
            );
        }
        if !self.fan.is_empty() {
            v.push(
                SubMenu {
                    label: "Fan profile".into(),
                    submenu: vec![RadioGroup {
                        selected: self.fan_sel,
                        select: Box::new(|t: &mut Self, i| {
                            if let Some(n) = t.fan.get(i).cloned() {
                                t.fan_sel = i;
                                tray_apply(Request::SetFanProfile { name: n });
                            }
                        }),
                        options: self.fan.iter().map(|n| RadioItem { label: n.clone(), ..Default::default() }).collect(),
                    }
                    .into()],
                    ..Default::default()
                }
                .into(),
            );
        }
        v.push(MenuItem::Separator);
        v.push(StandardItem { label: "Open mechgui".into(), activate: Box::new(|_| send(Event::Open)), ..Default::default() }.into());
        v.push(StandardItem { label: "Quit".into(), activate: Box::new(|_| send(Event::Quit)), ..Default::default() }.into());
        v
    }
}

fn summarize(st: &Status) -> String {
    let fan = st.fans.first().and_then(|f| f.rpm.map(|r| format!("{r} RPM")).or(f.percent.map(|p| format!("fan {p}%"))));
    let cpu = st.control_temp.map(|t| format!("{t:.0} C"));
    let fp = st.fan_profile.clone();
    [fp, fan, cpu].into_iter().flatten().collect::<Vec<_>>().join(", ")
}

// ---- app ------------------------------------------------------------------

struct App {
    status: Status,
    window: Option<window::Id>,
    busy: bool,
    error: Option<String>,
    tray: Option<Handle<MechTray>>,
}

#[derive(Debug, Clone)]
enum Message {
    Tick,
    Got(Box<Status>),
    SetFan(String),
    SetPower(String),
    Applied(Result<Box<Status>, String>),
    Tray(Event),
    Opened,
    Closed(window::Id),
}

fn window_settings() -> window::Settings {
    window::Settings { size: iced::Size::new(520.0, 640.0), min_size: Some(iced::Size::new(420.0, 480.0)), ..Default::default() }
}

fn boot() -> (App, Task<Message>) {
    let status = status_any(Path::new(SOCKET_PATH));
    let tray = MechTray::from_status(&status)
        .spawn()
        .map_err(|e| eprintln!("mechgui: tray unavailable: {e} (GNOME needs an AppIndicator extension)"))
        .ok();
    let tray_only = std::env::args().any(|a| a == "--tray");
    let mut app = App { status, window: None, busy: false, error: None, tray };
    let task = if tray_only {
        Task::none()
    } else {
        let (id, t) = window::open(window_settings());
        app.window = Some(id);
        t.map(|_| Message::Opened)
    };
    (app, task)
}

impl App {
    fn sync_tray(&self) {
        if let Some(h) = &self.tray {
            let st = self.status.clone();
            h.update(move |t| t.apply(&st));
        }
    }

    fn update(&mut self, m: Message) -> Task<Message> {
        match m {
            Message::Tick => {
                if self.busy {
                    return Task::none();
                }
                blocking(|| Box::new(status_any(Path::new(SOCKET_PATH)))).map(Message::Got)
            }
            Message::Got(st) => {
                if !self.busy {
                    self.status = *st;
                    self.sync_tray();
                }
                Task::none()
            }
            Message::SetFan(name) => self.apply(Request::SetFanProfile { name }),
            Message::SetPower(name) => self.apply(Request::SetPowerProfile { name }),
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
            Message::Tray(Event::Open) => {
                if self.window.is_some() {
                    return window::gain_focus(self.window.unwrap());
                }
                let (id, t) = window::open(window_settings());
                self.window = Some(id);
                t.map(|_| Message::Opened)
            }
            Message::Tray(Event::Quit) => iced::exit(),
            Message::Tray(Event::Done(r)) => {
                if let Err(e) = &r {
                    self.error = Some(e.clone());
                    let _ = std::process::Command::new("notify-send").args(["mechgui", e]).spawn();
                } else {
                    self.error = None;
                }
                blocking(|| Box::new(status_any(Path::new(SOCKET_PATH)))).map(Message::Got)
            }
            Message::Opened => Task::none(),
            Message::Closed(id) => {
                if self.window == Some(id) {
                    self.window = None;
                }
                Task::none()
            }
        }
    }

    fn apply(&mut self, req: Request) -> Task<Message> {
        self.busy = true;
        self.error = None;
        blocking(move || set_profile(Path::new(SOCKET_PATH), req).map(Box::new)).map(Message::Applied)
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            iced::time::every(POLL).map(|_| Message::Tick),
            window::close_events().map(Message::Closed),
            Subscription::run(tray_events),
        ])
    }

    fn view(&self, _id: window::Id) -> Element<'_, Message> {
        let st = &self.status;
        let mut c: Column<Message> = column![].spacing(14).padding(18);

        if self.busy {
            c = c.push(text("Applying... the first manual fan profile takes about 15 seconds while the EC table is set up.").size(13));
        }
        if let Some(e) = &self.error {
            c = c.push(text(format!("Error: {e}")).size(14).style(text::danger));
        }
        for w in &st.warnings {
            c = c.push(text(format!("Warning: {w}")).size(13).style(text::warning));
        }

        c = c.push(section("Power profile", self.choices(&st.power_profiles, st.power_profile.as_deref(), true)));
        c = c.push(section("Fan profile", self.choices(&st.fan_profiles, st.fan_profile.as_deref(), false)));
        if !st.fan_control {
            c = c.push(text("Fan control unavailable: the daemon is not running or tuxedo_io is not loaded.").size(13));
        }

        // live readout
        let mut live: Column<Message> = column![].spacing(4);
        for f in &st.fans {
            let v = match (f.rpm, f.percent) {
                (Some(r), Some(p)) => format!("{r} RPM ({p}%)"),
                (Some(r), None) => format!("{r} RPM"),
                (None, Some(p)) => format!("{p}%"),
                _ => "?".into(),
            };
            live = live.push(kv(&f.label, v));
        }
        if let Some(t) = st.control_temp {
            live = live.push(kv("Fan control temperature", format!("{t:.0} °C")));
        }
        for t in st.temps.iter().filter(|t| matches!((t.source.as_str(), t.label.as_str()), ("k10temp", "Tctl") | ("amdgpu", "edge") | ("nvme", "Composite"))) {
            let name = match t.source.as_str() {
                "k10temp" => "CPU",
                "amdgpu" => "iGPU",
                _ => "SSD",
            };
            live = live.push(kv(name, format!("{:.1} °C", t.celsius)));
        }
        if let Some(b) = &st.battery {
            live = live.push(kv("Battery", format!("{}%  {}", b.percent, b.status)));
        }
        c = c.push(section("Status", live.into()));

        container(scrollable(c)).width(Length::Fill).height(Length::Fill).into()
    }

    fn choices<'a>(&self, names: &'a [String], active: Option<&str>, power: bool) -> Element<'a, Message> {
        if names.is_empty() {
            return text("unavailable").size(13).into();
        }
        let mut r = row![].spacing(8);
        for n in names {
            let label = if power { pretty_power(n) } else { n.clone() };
            let selected = active == Some(n.as_str());
            let mut b = button(text(label).size(14)).style(if selected { button::primary } else { button::secondary });
            if !self.busy {
                b = b.on_press(if power { Message::SetPower(n.clone()) } else { Message::SetFan(n.clone()) });
            }
            r = r.push(b);
        }
        r.wrap().into()
    }
}

fn section<'a>(title: &str, body: Element<'a, Message>) -> Element<'a, Message> {
    column![text(title.to_string()).size(16), body].spacing(8).into()
}

fn kv<'a>(k: &str, v: String) -> Element<'a, Message> {
    row![text(k.to_string()).size(14).width(Length::Fixed(190.0)), text(v).size(14)].into()
}

fn tray_events() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(32, async |mut out: iced::futures::channel::mpsc::Sender<Message>| {
        let rx = EVENTS_RX.lock().unwrap().take();
        let Some(mut rx) = rx else { return std::future::pending::<()>().await };
        while let Some(e) = rx.next().await {
            let _ = out.send(Message::Tray(e)).await;
        }
    })
}

fn main() -> iced::Result {
    let (tx, rx) = mpsc::unbounded();
    let _ = EVENTS_TX.set(tx);
    *EVENTS_RX.lock().unwrap() = Some(rx);
    iced::daemon(boot, App::update, App::view)
        .title(|_: &App, _| "mechgui".to_string())
        .subscription(App::subscription)
        .theme(|_: &App, _| Theme::Dark)
        .run()
}
