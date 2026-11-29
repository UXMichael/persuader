use regex::Regex;

pub fn parse_whole_files(response: &str) -> Vec<(String, String)> {
    let fence = Regex::new(r"(?s)(?:^|\n)(?:###\s*)?([^\n`]+?)\s*\n```[^\n]*\n(.*?)\n```")
        .expect("valid regex");
    fence
        .captures_iter(response)
        .filter_map(|cap| {
            let filename = cap
                .get(1)?
                .as_str()
                .trim()
                .trim_start_matches("File:")
                .trim()
                .to_string();
            if filename.is_empty() {
                None
            } else {
                Some((filename, cap.get(2)?.as_str().to_string()))
            }
        })
        .collect()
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
}
