use std::path::{Path, PathBuf};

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_estimate_and_fences_are_stable() {
        assert_eq!(estimate_tokens("12345678"), 2);
        assert_eq!(fence_for("hello"), "```");
        assert_eq!(fence_for("```"), "~~~~");
    }
}
