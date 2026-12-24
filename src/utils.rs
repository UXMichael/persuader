use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

pub fn model_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub fn resolve_path(root: &Path, path: &str) -> PathBuf {
    let path = PathBuf::from(path.replace('/', std::path::MAIN_SEPARATOR_STR));
    if path.is_absolute() {
        path
    } else {
        root.join(path)
    }
}

pub fn fence_for(text: &str) -> &'static str {
    if text.contains("```") { "~~~~" } else { "```" }
}

/// Text from the model or a tool for the terminal: control characters and
/// invisible or direction-changing ones are escaped, because they could hide
/// a part of a command the user is asked to approve.
pub fn visible(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for character in text.replace("\r\n", "\n").chars() {
        let hidden = matches!(character,
            '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}');
        if hidden || (character.is_control() && !matches!(character, '\n' | '\t')) {
            shown.extend(character.escape_unicode());
        } else {
            shown.push(character);
        }
    }
    shown
}

/// The time now as ISO 8601 in UTC.
pub fn now_iso_8601() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    iso_8601(now.map_or(0, |now| now.as_secs()))
}

/// Seconds since 1970 as ISO 8601 in UTC.
fn iso_8601(seconds: u64) -> String {
    // Years that start in March have the leap day at their end; an era is the
    // 400 years after which the calendar repeats.
    let days = seconds / 86_400 + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = era * 400 + year + u64::from(month <= 2);
    let (hour, minute) = (seconds / 3_600 % 24, seconds / 60 % 60);
    let second = seconds % 60;
    format!("{year:04}-{month:02}-{date:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_estimate_and_fences_are_stable() {
        assert_eq!(estimate_tokens("12345678"), 2);
        assert_eq!(fence_for("hello"), "```");
        assert_eq!(fence_for("```"), "~~~~");
    }

    #[test]
    fn times_are_iso_8601() {
        assert_eq!(iso_8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_8601(951_782_399), "2000-02-28T23:59:59Z");
        assert_eq!(iso_8601(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso_8601(1_798_761_599), "2026-12-31T23:59:59Z");
    }
}
