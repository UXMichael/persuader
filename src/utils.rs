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
