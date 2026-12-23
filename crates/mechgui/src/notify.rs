//! Desktop notifications (the freedesktop `org.freedesktop.Notifications` service over D-Bus, which GNOME, KDE and the
//! other desktops all answer) and the rule that decides when a temperature is worth one.

use std::collections::HashMap;
use zbus::zvariant::Value;

/// One session-bus connection for the life of the program. GNOME Shell ties a notification to the program that sent it
/// and takes it down when that program leaves the bus, so a connection opened just for one `Notify` call would make the
/// notification vanish at once.
fn connection() -> Result<zbus::blocking::Connection, String> {
    static CONN: std::sync::Mutex<Option<zbus::blocking::Connection>> = std::sync::Mutex::new(None);
    let mut c = CONN.lock().map_err(|e| e.to_string())?;
    if c.is_none() {
        *c = Some(zbus::blocking::Connection::session().map_err(|e| e.to_string())?);
    }
    Ok(c.clone().expect("just set"))
}

/// Show a notification. Blocking: call off the UI thread. An error means no notification service answered.
pub fn send(summary: &str, body: &str, urgent: bool) -> Result<(), String> {
    let conn = connection()?;
    let mut hints: HashMap<&str, Value> = HashMap::new();
    hints.insert("urgency", Value::U8(if urgent { 2 } else { 1 }));
    hints.insert("desktop-entry", Value::from("mechgui"));
    conn.call_method(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        Some("org.freedesktop.Notifications"),
        "Notify",
        &("mechctl", 0u32, "mechgui", summary, body, Vec::<&str>::new(), hints, -1i32),
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Lowest and highest alert level the settings accept, in °C.
pub const LIMIT_MIN: u32 = 40;
pub const LIMIT_MAX: u32 = 110;
/// Alert levels for CPU, GPU and SSD until the user changes them.
pub const DEFAULT_LIMITS: [u32; 3] = [90, 85, 70];

/// Watches one temperature. It speaks up once when the reading has stayed at or above the alert level for `SUSTAIN`
/// seconds (a brief spike is not worth a notification), then stays quiet until the temperature has fallen `REARM`
/// degrees below the level, and never more than once per `COOLDOWN` seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct HeatWatch {
    over_since: Option<u64>,
    armed: bool,
    last: Option<u64>,
}

impl Default for HeatWatch {
    fn default() -> Self {
        HeatWatch {
            over_since: None,
            armed: true,
            last: None,
        }
    }
}

impl HeatWatch {
    pub const SUSTAIN: u64 = 20;
    pub const REARM: f32 = 8.0;
    pub const COOLDOWN: u64 = 600;

    /// Feed one reading (`None` when the sensor is missing); true means "notify now". `now` is Unix seconds.
    pub fn step(&mut self, temp: Option<f32>, limit: f32, now: u64) -> bool {
        let Some(t) = temp else {
            self.over_since = None;
            return false;
        };
        if t <= limit - Self::REARM {
            self.armed = true;
        }
        if t < limit {
            self.over_since = None;
            return false;
        }
        let since = *self.over_since.get_or_insert(now);
        let cooled = self.last.is_none_or(|l| now.saturating_sub(l) >= Self::COOLDOWN || now < l);
        if self.armed && cooled && now.saturating_sub(since) >= Self::SUSTAIN {
            self.armed = false;
            self.last = Some(now);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spike_is_ignored_but_a_sustained_heat_is_reported_once() {
        let mut w = HeatWatch::default();
        assert!(!w.step(Some(95.0), 90.0, 100));
        assert!(!w.step(Some(80.0), 90.0, 110), "dropped back: the clock starts over");
        assert!(!w.step(Some(95.0), 90.0, 120));
        assert!(!w.step(Some(96.0), 90.0, 139));
        assert!(w.step(Some(96.0), 90.0, 140), "20 s above the level");
        assert!(!w.step(Some(97.0), 90.0, 150), "not again while it stays hot");
        assert!(!w.step(Some(97.0), 90.0, 5000));
    }

    #[test]
    fn it_rearms_only_after_a_real_cool_down_and_the_cooldown() {
        let mut w = HeatWatch::default();
        w.step(Some(95.0), 90.0, 0);
        assert!(w.step(Some(95.0), 90.0, 20));
        // dips to 85 (inside the 8 degree band): still not re-armed
        w.step(Some(85.0), 90.0, 30);
        w.step(Some(95.0), 90.0, 40);
        assert!(!w.step(Some(95.0), 90.0, 700));
        // 80 is far enough below, and 600 s have passed since the alert
        w.step(Some(80.0), 90.0, 710);
        w.step(Some(95.0), 90.0, 720);
        assert!(w.step(Some(95.0), 90.0, 740));
    }

    #[test]
    fn the_cooldown_holds_back_a_quick_second_alert() {
        let mut w = HeatWatch::default();
        w.step(Some(95.0), 90.0, 0);
        assert!(w.step(Some(95.0), 90.0, 20));
        w.step(Some(70.0), 90.0, 30);
        w.step(Some(95.0), 90.0, 40);
        assert!(!w.step(Some(95.0), 90.0, 70), "re-armed, but only 50 s after the last alert");
        assert!(w.step(Some(95.0), 90.0, 640));
    }

    #[test]
    fn a_missing_sensor_never_alerts_and_resets_the_clock() {
        let mut w = HeatWatch::default();
        w.step(Some(95.0), 90.0, 0);
        assert!(!w.step(None, 90.0, 15));
        assert!(!w.step(Some(95.0), 90.0, 25), "the clock restarted at 25");
    }
}
