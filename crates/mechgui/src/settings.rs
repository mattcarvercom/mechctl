//! The window's own preferences, kept per user in `$XDG_CONFIG_HOME/mechgui/settings.json` (or `~/.config/mechgui`).
//! Unlike the daemon's state (system-wide, root), these never leave the user's account. Unknown or missing keys fall
//! back to the defaults, and a file that cannot be read is replaced by the defaults rather than refusing to start.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How often to ask GitHub whether a newer release exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateCheck {
    Never,
    Daily,
    Weekly,
    Monthly,
}

impl UpdateCheck {
    pub const ALL: [UpdateCheck; 4] = [UpdateCheck::Never, UpdateCheck::Daily, UpdateCheck::Weekly, UpdateCheck::Monthly];

    pub fn label(self) -> &'static str {
        match self {
            UpdateCheck::Never => "Never",
            UpdateCheck::Daily => "Daily",
            UpdateCheck::Weekly => "Weekly",
            UpdateCheck::Monthly => "Monthly",
        }
    }

    /// Seconds between checks, None for never.
    pub fn interval(self) -> Option<u64> {
        match self {
            UpdateCheck::Never => None,
            UpdateCheck::Daily => Some(86_400),
            UpdateCheck::Weekly => Some(7 * 86_400),
            UpdateCheck::Monthly => Some(30 * 86_400),
        }
    }
}

/// History choices for the chart, in seconds (the longest is also how much history is kept).
pub const CHART_RANGES: [u32; 4] = [120, 300, 600, 900];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub update_check: UpdateCheck,
    /// Unix seconds of the last successful or attempted check.
    pub last_update_check: u64,
    /// A release the user said "not now" to.
    pub dismissed_version: String,
    /// Closing the window keeps the app running in the tray (otherwise it quits).
    pub keep_in_tray: bool,
    pub always_on_top: bool,
    pub chart_range_secs: u32,
    /// Where the window was last (only known, and only restorable, when it runs as an X11 program).
    pub window_pos: Option<(f32, f32)>,
    /// `auto` (follow the system) or a language code from `i18n::LANGS`.
    pub language: String,
    /// Show a desktop notification when a new version is found.
    pub notify_updates: bool,
    /// Show one when the CPU, GPU or SSD stays hotter than its level in `temp_limits` (°C, in that order).
    pub notify_temps: bool,
    pub temp_limits: [u32; 3],
    /// The release the update notification was last shown for, so each version is announced once.
    pub notified_version: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            update_check: UpdateCheck::Weekly,
            last_update_check: 0,
            dismissed_version: String::new(),
            keep_in_tray: true,
            always_on_top: false,
            chart_range_secs: 120,
            window_pos: None,
            language: crate::i18n::AUTO.to_string(),
            notify_updates: true,
            notify_temps: false,
            temp_limits: crate::notify::DEFAULT_LIMITS,
            notified_version: String::new(),
        }
    }
}

impl Settings {
    /// Never trust the file: an out-of-range chart range would draw an empty chart.
    fn sanitized(mut self) -> Self {
        if !CHART_RANGES.contains(&self.chart_range_secs) {
            self.chart_range_secs = 120;
        }
        for l in &mut self.temp_limits {
            *l = (*l).clamp(crate::notify::LIMIT_MIN, crate::notify::LIMIT_MAX);
        }
        self
    }

    pub fn load_from(path: &Path) -> Settings {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Settings>(&t).ok())
            .unwrap_or_default()
            .sanitized()
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self).expect("settings serialise"))?;
        std::fs::rename(tmp, path)
    }

    pub fn path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("mechgui").join("settings.json")
    }

    pub fn load() -> Settings {
        Self::load_from(&Self::path())
    }

    pub fn save(&self) {
        if let Err(e) = self.save_to(&Self::path()) {
            eprintln!("mechgui: cannot save settings: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mechgui-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d.join("settings.json")
    }

    #[test]
    fn round_trips() {
        let p = tmp("rt");
        let s = Settings {
            update_check: UpdateCheck::Monthly,
            last_update_check: 123,
            dismissed_version: "0.2.0".into(),
            keep_in_tray: false,
            always_on_top: true,
            chart_range_secs: 600,
            window_pos: Some((120.0, 80.0)),
            language: "zh-CN".into(),
            notify_updates: false,
            notify_temps: true,
            temp_limits: [95, 80, 60],
            notified_version: "0.2.0".into(),
        };
        s.save_to(&p).unwrap();
        assert_eq!(Settings::load_from(&p), s);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn missing_or_broken_file_gives_defaults() {
        assert_eq!(Settings::load_from(&tmp("none")), Settings::default());
        let p = tmp("bad");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "{ not json").unwrap();
        assert_eq!(Settings::load_from(&p), Settings::default());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn unknown_and_missing_keys_are_tolerated_and_ranges_clamped() {
        let p = tmp("partial");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, r#"{"always_on_top": true, "chart_range_secs": 7, "future_key": 1}"#).unwrap();
        let s = Settings::load_from(&p);
        assert!(s.always_on_top);
        assert_eq!(s.chart_range_secs, 120);
        assert!(s.keep_in_tray);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn alert_levels_are_clamped_and_notifications_default_sensibly() {
        let d = Settings::default();
        assert!(d.notify_updates && !d.notify_temps, "update notices on, temperature alerts opt-in");
        let p = tmp("limits");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, r#"{"temp_limits": [5, 90, 999]}"#).unwrap();
        assert_eq!(Settings::load_from(&p).temp_limits, [40, 90, 110]);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn intervals() {
        assert_eq!(UpdateCheck::Never.interval(), None);
        assert_eq!(UpdateCheck::Weekly.interval(), Some(604_800));
    }
}
