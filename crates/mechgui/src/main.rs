use iced::widget::{column, container, row, text, Column};
use iced::{Element, Length, Subscription, Theme};
use ksni::blocking::{Handle, TrayMethods};
use mech_core::{SOCKET_PATH, Status, status_any};
use std::path::Path;
use std::time::Duration;

/// Tray icon: right-click menu with live readout.
struct MechTray {
    summary: String,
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
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        vec![
            StandardItem { label: self.summary.clone(), enabled: false, ..Default::default() }.into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|_| std::process::exit(0)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

fn summarize(st: &Status) -> String {
    let fan = st.fans.first().map(|f| format!("{} RPM", f.rpm));
    let cpu = st.temps.iter().find(|t| t.source == "k10temp").map(|t| format!("{:.0} C", t.celsius));
    match (fan, cpu) {
        (Some(f), Some(c)) => format!("{f}, CPU {c}"),
        (None, Some(c)) => format!("CPU {c}"),
        (Some(f), None) => f,
        _ => "no sensors".into(),
    }
}

struct App {
    status: Status,
    tray: Option<Handle<MechTray>>,
}

#[derive(Debug, Clone)]
enum Message {
    Tick,
}

impl App {
    fn new() -> Self {
        let status = status_any(Path::new(SOCKET_PATH));
        let tray = MechTray { summary: summarize(&status) }
            .spawn()
            .map_err(|e| eprintln!("mechgui: tray unavailable: {e}"))
            .ok();
        App { status, tray }
    }

    fn update(&mut self, _m: Message) {
        self.status = status_any(Path::new(SOCKET_PATH));
        let s = summarize(&self.status);
        if let Some(h) = &self.tray {
            h.update(|t| t.summary = s);
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        iced::time::every(Duration::from_secs(1)).map(|_| Message::Tick)
    }

    fn view(&self) -> Element<'_, Message> {
        let mut c: Column<Message> = column![text("mechgui").size(24)].spacing(8);
        c = c.push(text("Fans").size(16));
        if self.status.fans.is_empty() {
            c = c.push(text("none exposed (uniwill-laptop not loaded)"));
        }
        for f in &self.status.fans {
            c = c.push(row![text(f.label.clone()).width(Length::Fixed(120.0)), text(format!("{} RPM", f.rpm))]);
        }
        c = c.push(text("Temperatures").size(16));
        for t in &self.status.temps {
            c = c.push(row![
                text(format!("{} {}", t.source, t.label)).width(Length::Fixed(220.0)),
                text(format!("{:.1} C", t.celsius))
            ]);
        }
        if let Some(b) = &self.status.battery {
            c = c.push(text("Battery").size(16));
            c = c.push(text(format!("{}%  {}", b.percent, b.status)));
        }
        container(c).padding(16).into()
    }
}

fn main() -> iced::Result {
    iced::application(App::new, App::update, App::view)
        .title("mechgui")
        .subscription(App::subscription)
        .theme(|_: &App| Theme::Dark)
        .window_size((460.0, 520.0))
        .run()
}
