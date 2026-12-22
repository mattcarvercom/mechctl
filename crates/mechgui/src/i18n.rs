//! Translations.
//!
//! Strings are written in English in the code, as `t!("Restart the service")`, and that English text is the key
//! into the per-language files in `locales/` (embedded in the program). A string with no translation shows in
//! English, so a language can be added a little at a time and nothing is ever blank. Placeholders are named:
//! `t!("Version {v} is available.", v = version)`; a translation must keep the same `{names}`.
//!
//! The language is the one in the settings, or, on "auto", the one the system is set to (falling back to English).
//! The list below is English, Chinese (both scripts) and the other languages Synology's DSM supports, which is the
//! baseline the author's other packages target; a language appears in the Settings menu once its file is listed in [`LANGS`].

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, RwLock};

/// `auto` in the settings: follow the system.
pub const AUTO: &str = "auto";

/// A supported language: code, its own name (what the user looks for in the menu), and its translations.
/// English is the source text, so it has no file.
pub const LANGS: &[(&str, &str, Option<&str>)] = &[
    ("en", "English", None),
    ("zh-CN", "简体中文", Some(include_str!("../locales/zh-CN.json"))),
    ("zh-TW", "繁體中文", Some(include_str!("../locales/zh-TW.json"))),
    ("ja", "日本語", Some(include_str!("../locales/ja.json"))),
    ("ko", "한국어", Some(include_str!("../locales/ko.json"))),
    ("cs", "Čeština", Some(include_str!("../locales/cs.json"))),
    ("da", "Dansk", Some(include_str!("../locales/da.json"))),
    ("de", "Deutsch", Some(include_str!("../locales/de.json"))),
    ("es", "Español", Some(include_str!("../locales/es.json"))),
    ("fr", "Français", Some(include_str!("../locales/fr.json"))),
    ("it", "Italiano", Some(include_str!("../locales/it.json"))),
    ("hu", "Magyar", Some(include_str!("../locales/hu.json"))),
    ("nl", "Nederlands", Some(include_str!("../locales/nl.json"))),
    ("nb", "Norsk bokmål", Some(include_str!("../locales/nb.json"))),
    ("pl", "Polski", Some(include_str!("../locales/pl.json"))),
    ("pt-BR", "Português (Brasil)", Some(include_str!("../locales/pt-BR.json"))),
    ("pt-PT", "Português (Portugal)", Some(include_str!("../locales/pt-PT.json"))),
    ("ru", "Русский", Some(include_str!("../locales/ru.json"))),
    ("sv", "Svenska", Some(include_str!("../locales/sv.json"))),
    ("tr", "Türkçe", Some(include_str!("../locales/tr.json"))),
];

type Table = HashMap<String, String>;

static CURRENT: RwLock<Option<&'static Table>> = RwLock::new(None);
static CODE: RwLock<&'static str> = RwLock::new("en");

fn tables() -> &'static Mutex<HashMap<&'static str, &'static Table>> {
    static T: OnceLock<Mutex<HashMap<&'static str, &'static Table>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

fn load(code: &'static str, json: &str) -> &'static Table {
    let mut all = tables().lock().unwrap();
    if let Some(t) = all.get(code) {
        return t;
    }
    let table: Table = serde_json::from_str(json).unwrap_or_else(|e| {
        eprintln!("mechgui: translation file {code} is broken: {e}");
        Table::new()
    });
    let leaked: &'static Table = Box::leak(Box::new(table));
    all.insert(code, leaked);
    leaked
}

/// Choose the language: a code from [`LANGS`], or [`AUTO`]. Anything unknown means English.
pub fn set(choice: &str) {
    let code = if choice == AUTO { detect() } else { canonical(choice) };
    let entry = LANGS.iter().find(|(c, _, _)| *c == code);
    let table = match entry {
        Some((c, _, Some(json))) => Some(load(c, json)),
        _ => None,
    };
    *CODE.write().unwrap() = entry.map_or("en", |(c, _, _)| *c);
    *CURRENT.write().unwrap() = table;
}

/// A window height measured for the language in use (see `scripts/measure-heights.py`), if there is one;
/// the caller's English value is used otherwise.
pub fn height(key: &str) -> Option<f32> {
    static ALL: OnceLock<HashMap<String, HashMap<String, f32>>> = OnceLock::new();
    let all = ALL.get_or_init(|| serde_json::from_str(include_str!("../locales/heights.json")).unwrap_or_default());
    all.get(*CODE.read().unwrap())?.get(key).copied()
}

/// `code` as it is spelled in [`LANGS`], if it is one of them (case and `_`/`-` do not matter).
fn canonical(code: &str) -> &'static str {
    let norm = |s: &str| s.replace('_', "-").to_ascii_lowercase();
    LANGS.iter().map(|(c, _, _)| *c).find(|c| norm(c) == norm(code)).unwrap_or("en")
}

/// The supported language for a locale name such as `zh_TW.UTF-8`, `pt_BR`, `de`, if there is one.
pub fn from_locale(name: &str) -> Option<&'static str> {
    let base = name.split(['.', '@']).next()?.replace('_', "-");
    let mut parts = base.split('-');
    let lang = parts.next()?.to_ascii_lowercase();
    let rest: Vec<String> = parts.map(|p| p.to_ascii_lowercase()).collect();
    if lang.is_empty() || lang == "c" || lang == "posix" {
        return None;
    }
    let wanted: &str = match lang.as_str() {
        // Chinese: Traditional for Taiwan, Hong Kong, Macau or the Hant script, else Simplified
        "zh" => {
            if rest.iter().any(|r| matches!(r.as_str(), "tw" | "hk" | "mo" | "hant")) {
                "zh-TW"
            } else {
                "zh-CN"
            }
        }
        "pt" => {
            if rest.iter().any(|r| r == "pt") {
                "pt-PT"
            } else {
                "pt-BR"
            }
        }
        "nb" | "nn" | "no" => "nb",
        other => other,
    };
    LANGS.iter().map(|(c, _, _)| *c).find(|c| c.eq_ignore_ascii_case(wanted))
}

/// The system language: the first of `LANGUAGE` (a preference list), `LC_ALL`, `LC_MESSAGES`, `LANG`, then
/// `/etc/locale.conf`, that names a language we have; English otherwise.
pub fn detect() -> &'static str {
    detect_from(
        |k| std::env::var(k).ok(),
        std::fs::read_to_string("/etc/locale.conf").ok().as_deref(),
    )
}

pub fn detect_from(env: impl Fn(&str) -> Option<String>, locale_conf: Option<&str>) -> &'static str {
    let mut names: Vec<String> = Vec::new();
    if let Some(l) = env("LANGUAGE") {
        names.extend(l.split(':').map(str::to_string));
    }
    for k in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Some(v) = env(k) {
            names.push(v);
        }
    }
    if let Some(conf) = locale_conf {
        names.extend(
            conf.lines()
                .filter_map(|l| l.strip_prefix("LANG="))
                .map(|v| v.trim_matches('"').to_string()),
        );
    }
    names.iter().filter(|n| !n.is_empty()).find_map(|n| from_locale(n)).unwrap_or("en")
}

/// The text in the current language (the English itself if there is no translation).
pub fn tr(english: &str) -> String {
    match *CURRENT.read().unwrap() {
        Some(t) => t.get(english).map_or_else(|| english.to_string(), |s| s.clone()),
        None => english.to_string(),
    }
}

/// [`tr`], then each `{name}` replaced by its value.
pub fn tr_args(english: &str, args: &[(&str, String)]) -> String {
    let mut s = tr(english);
    for (k, v) in args {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    s
}

#[macro_export]
macro_rules! t {
    ($s:literal) => {
        $crate::i18n::tr($s)
    };
    ($s:literal, $($k:ident = $v:expr),+ $(,)?) => {
        $crate::i18n::tr_args($s, &[$((stringify!($k), ($v).to_string())),+])
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    }

    #[test]
    fn locale_names_map_to_languages() {
        assert_eq!(from_locale("zh_CN.UTF-8"), Some("zh-CN"));
        assert_eq!(from_locale("zh_SG"), Some("zh-CN"));
        assert_eq!(from_locale("zh"), Some("zh-CN"));
        assert_eq!(from_locale("zh_TW.UTF-8"), Some("zh-TW"));
        assert_eq!(from_locale("zh_HK"), Some("zh-TW"));
        assert_eq!(from_locale("zh-Hant"), Some("zh-TW"));
        assert_eq!(from_locale("en_US.UTF-8"), Some("en"));
        assert_eq!(from_locale("de_DE.UTF-8"), Some("de"));
        assert_eq!(from_locale("ja_JP.UTF-8"), Some("ja"));
        assert_eq!(from_locale("ko_KR.UTF-8"), Some("ko"));
        assert_eq!(from_locale("ru_RU.UTF-8"), Some("ru"));
        assert_eq!(from_locale("pt_BR.UTF-8"), Some("pt-BR"));
        assert_eq!(from_locale("pt_PT.UTF-8"), Some("pt-PT"));
        assert_eq!(from_locale("pt"), Some("pt-BR"));
        assert_eq!(from_locale("nb_NO.UTF-8"), Some("nb"));
        assert_eq!(from_locale("nn_NO"), Some("nb"));
        assert_eq!(from_locale("no"), Some("nb"));
        assert_eq!(from_locale("cs_CZ.UTF-8"), Some("cs"));
        assert_eq!(from_locale("sv_SE.UTF-8"), Some("sv"));
        assert_eq!(from_locale("tr_TR.UTF-8"), Some("tr"));
        assert_eq!(from_locale("fi_FI.UTF-8"), None, "a language we do not have");
        assert_eq!(from_locale("C"), None);
        assert_eq!(from_locale("POSIX"), None);
        assert_eq!(from_locale("xx_YY"), None);
        assert_eq!(from_locale(""), None);
    }

    #[test]
    fn the_system_language_is_found_or_english() {
        assert_eq!(detect_from(env(&[("LANG", "zh_CN.UTF-8")]), None), "zh-CN");
        // the preference list wins, and unknown entries are skipped
        assert_eq!(
            detect_from(env(&[("LANGUAGE", "xx:zh_TW:en"), ("LANG", "en_US.UTF-8")]), None),
            "zh-TW"
        );
        assert_eq!(
            detect_from(env(&[("LC_ALL", "zh_TW.UTF-8"), ("LANG", "zh_CN.UTF-8")]), None),
            "zh-TW"
        );
        // a service with no environment reads the system file
        assert_eq!(detect_from(env(&[]), Some("LANG=zh_CN.UTF-8\n")), "zh-CN");
        assert_eq!(detect_from(env(&[]), Some("LANG=\"zh_TW.UTF-8\"\n")), "zh-TW");
        assert_eq!(detect_from(env(&[("LANG", "C")]), None), "en");
        assert_eq!(detect_from(env(&[("LANG", "C")]), Some("LANG=zh_CN.UTF-8\n")), "zh-CN");
        assert_eq!(detect_from(env(&[]), None), "en");
    }

    #[test]
    fn every_language_file_parses_and_keeps_its_placeholders() {
        let braces = |s: &str| {
            let mut v: Vec<String> = s
                .split('{')
                .skip(1)
                .filter_map(|p| p.split_once('}').map(|(n, _)| n.to_string()))
                .collect();
            v.sort();
            v
        };
        for (code, _, json) in LANGS {
            let Some(json) = json else { continue };
            let t: Table = serde_json::from_str(json).unwrap_or_else(|e| panic!("{code}: {e}"));
            for (en, tr) in &t {
                assert!(!tr.trim().is_empty(), "{code}: empty translation of {en:?}");
                assert_eq!(braces(en), braces(tr), "{code}: placeholders differ in {en:?}");
            }
        }
    }
}
