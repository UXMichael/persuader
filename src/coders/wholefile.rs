use regex::Regex;

pub fn parse_whole_files(response: &str) -> Vec<(String, String)> {
    let fence = Regex::new(
        r"(?s)(?:^|\n)(?:#+[ \t]*)?((?:[^\n`]|`[^\n`])[^\n]*?)[ \t\r]*\n```[^\n]*\n(.*?)\r?\n```",
    )
    .expect("valid regex");
    fence
        .captures_iter(response)
        .filter_map(|cap| {
            let filename = clean_filename(cap.get(1)?.as_str())?;
            Some((filename, cap.get(2)?.as_str().to_string()))
        })
        .collect()
}

/// Strips markdown decoration from the line before a fence and rejects lines
/// that are prose rather than a file path.
fn clean_filename(line: &str) -> Option<String> {
    let mut name = line.trim();
    name = name.strip_prefix("File:").unwrap_or(name).trim();
    name = name.trim_end_matches(':').trim();
    name = name
        .trim_matches(|c| c == '*' || c == '`' || c == '"' || c == '\'')
        .trim();
    name = name.strip_prefix("File:").unwrap_or(name).trim();
    if name.is_empty() || name.chars().any(char::is_whitespace) {
        None
    } else {
        Some(name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_named_fenced_files() {
        let parsed = parse_whole_files("src/main.rs\n```rust\nfn main() {}\n```");
        assert_eq!(
            parsed,
            vec![("src/main.rs".to_string(), "fn main() {}".to_string())]
        );
    }

    #[test]
    fn strips_markdown_around_filenames() {
        for response in [
            "`src/main.rs`\n```rust\nfn main() {}\n```",
            "**src/main.rs**\n```rust\nfn main() {}\n```",
            "### src/main.rs:\n```rust\nfn main() {}\n```",
            "src/main.rs\r\n```rust\r\nfn main() {}\r\n```",
        ] {
            assert_eq!(
                parse_whole_files(response),
                vec![("src/main.rs".to_string(), "fn main() {}".to_string())],
                "{response:?}"
            );
        }
    }

    #[test]
    fn ignores_code_blocks_after_prose() {
        assert!(parse_whole_files("Run this:\n```bash\ncargo test\n```").is_empty());
        assert!(parse_whole_files("Please add src/lib.rs to the chat.").is_empty());
    }
}
