//! The viewer's own settings, kept between sessions in `~/.config/daedalus/settings.conf` (`key = value` lines; unknown lines are
//! kept): the units lengths are shown and typed in, and where the toolbar is.

use daedalus_core::units::Units;
use std::path::PathBuf;

fn path() -> Option<PathBuf> {
    config_file("settings.conf")
}

/// A file in Daedalus's own settings folder (`~/.config/daedalus`).
pub fn config_file(name: &str) -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("daedalus").join(name))
}

/// The value of `key` in settings text.
pub fn get(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        // a # starts a comment only at the start of a line: a value (a font's path) may hold one
        if l.trim_start().starts_with('#') {
            return None;
        }
        let (k, v) = l.split_once('=')?;
        (k.trim() == key).then(|| v.trim().to_string())
    })
}

/// The text with `key` set to `value` (replaced where it was, else added at the end).
pub fn set(text: &str, key: &str, value: &str) -> String {
    let mut found = false;
    let mut out: Vec<String> = text
        .lines()
        .map(|l| match l.split_once('=') {
            Some((k, _)) if k.trim() == key && !l.trim_start().starts_with('#') => {
                found = true;
                format!("{key} = {value}")
            }
            _ => l.to_string(),
        })
        .collect();
    if !found {
        out.push(format!("{key} = {value}"));
    }
    out.join("\n") + "\n"
}

/// A setting's value, if it is set.
pub fn load(key: &str) -> Option<String> {
    path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| get(&t, key))
}

/// Sets one setting, keeping the others.
pub fn save(key: &str, value: &str) {
    let Some(p) = path() else { return };
    let text = std::fs::read_to_string(&p).unwrap_or_default();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&p, set(&text, key, value));
}

pub fn load_units() -> Units {
    path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| get(&t, "units"))
        .and_then(|v| Units::from_key(&v))
        .unwrap_or(Units::Metres)
}

pub fn save_units(u: Units) {
    save("units", u.key());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_text() {
        let t = set("# Daedalus\nother = 1\n", "units", "mm");
        assert_eq!(get(&t, "units").as_deref(), Some("mm"));
        assert_eq!(get(&t, "other").as_deref(), Some("1"), "other lines are kept");
        let t = set(&t, "units", "ft-in");
        assert_eq!(get(&t, "units").as_deref(), Some("ft-in"));
        assert_eq!(t.matches("units").count(), 1, "replaced, not added twice");
        assert_eq!(Units::from_key("ft-in"), Some(Units::FeetInches));
    }

    #[test]
    fn a_value_with_a_hash_in_it_reads_back_whole() {
        let t = set("# text3d-font = /old.ttf\n", "text3d-font", "/usr/share/fonts/C#Mono.ttf");
        assert_eq!(get(&t, "text3d-font").as_deref(), Some("/usr/share/fonts/C#Mono.ttf"));
        assert_eq!(get("  # units = mm\n", "units"), None, "a comment line is still a comment");
    }
}
