use anyhow::{Result, anyhow};
use similar::TextDiff;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditBlock {
    pub filename: String,
    pub search: String,
    pub replace: String,
}

pub fn find_original_update_blocks(text: &str) -> Vec<EditBlock> {
    let lines: Vec<&str> = text.lines().collect();
    let mut blocks = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if !lines[index].contains("<<<<<<< SEARCH") {
            index += 1;
            continue;
        }
        let search_marker = lines[index];
        let explicit = search_marker
            .split_once("file:")
            .map(|(_, p)| p.trim().to_string());
        let filename = explicit
            .or_else(|| {
                lines[..index].iter().rev().take(6).find_map(|line| {
                    let line = line.trim().trim_start_matches('#').trim();
                    let candidate = line
                        .strip_prefix("File:")
                        .or_else(|| line.strip_prefix("file:"))
                        .unwrap_or(line)
                        .trim()
                        .trim_matches('`');
                    if candidate.is_empty() || candidate.contains("<<<") {
                        None
                    } else if candidate.contains('.')
                        || candidate.contains('/')
                        || candidate.contains('\\')
                    {
                        Some(
                            candidate
                                .split_whitespace()
                                .next()?
                                .trim_matches(':')
                                .to_string(),
                        )
                    } else {
                        None
                    }
                })
            })
            .unwrap_or_default();
        index += 1;
        let mut search = Vec::new();
        while index < lines.len() && !lines[index].trim().starts_with("=======") {
            search.push(lines[index]);
            index += 1;
        }
        if index == lines.len() {
            break;
        }
        index += 1;
        let mut replace = Vec::new();
        while index < lines.len() && !lines[index].trim().starts_with(">>>>>>> REPLACE") {
            replace.push(lines[index]);
            index += 1;
        }
        if index < lines.len() {
            blocks.push(EditBlock {
                filename,
                search: search.join("\n"),
                replace: replace.join("\n"),
            });
            index += 1;
        }
    }
    blocks
}

pub fn replace_block(original: &str, search: &str, replace: &str) -> Result<String> {
    if search.is_empty() {
        if original.is_empty() {
            return Ok(replace.to_string());
        }
        return Err(anyhow!(
            "empty SEARCH block cannot identify a location in a non-empty file"
        ));
    }
    if let Some(position) = original.find(search) {
        let mut updated = original.to_string();
        updated.replace_range(position..position + search.len(), replace);
        return Ok(updated);
    }
    if let Some(position) = whitespace_match(original, search) {
        let range = position.0..position.1;
        let mut updated = original.to_string();
        updated.replace_range(range, replace);
        return Ok(updated);
    }
    if let Some((start, end)) = ellipsis_match(original, search) {
        let mut updated = original.to_string();
        updated.replace_range(start..end, replace);
        return Ok(updated);
    }
    if let Some((start, end)) = fuzzy_match(original, search) {
        let mut updated = original.to_string();
        updated.replace_range(start..end, replace);
        return Ok(updated);
    }
    Err(anyhow!(
        "Could not find the SEARCH block in the file. The file may have changed; include more exact context and try again."
    ))
}

fn normalized_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| {
            line.chars()
                .filter(|character| !character.is_whitespace())
                .collect()
        })
        .collect()
}

fn whitespace_match(original: &str, search: &str) -> Option<(usize, usize)> {
    let original_lines: Vec<&str> = original.split_inclusive('\n').collect();
    let target = normalized_lines(search);
    if target.is_empty() || target.iter().any(String::is_empty) {
        return None;
    }
    for start in 0..original_lines.len() {
        let mut accumulated = Vec::new();
        for end in start..original_lines.len().min(start + target.len() + 2) {
            accumulated.push(original_lines[end]);
            if normalized_lines(&accumulated.concat()) == target {
                let byte_start = original_lines[..start].iter().map(|s| s.len()).sum();
                let mut byte_end = byte_start + accumulated.iter().map(|s| s.len()).sum::<usize>();
                if let Some(last_line) = accumulated.last() {
                    byte_end -= if last_line.ends_with("\r\n") {
                        2
                    } else if last_line.ends_with('\n') {
                        1
                    } else {
                        0
                    };
                }
                return Some((byte_start, byte_end));
            }
        }
    }
    None
}

fn ellipsis_match(original: &str, search: &str) -> Option<(usize, usize)> {
    let parts: Vec<&str> = search
        .split("...")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() < 2 {
        return None;
    }
    let mut cursor = 0;
    let mut first = None;
    let mut last_end = 0;
    for part in parts {
        let relative = original[cursor..].find(part)?;
        let start = cursor + relative;
        let end = start + part.len();
        first.get_or_insert(start);
        cursor = end;
        last_end = end;
    }
    Some((first?, last_end))
}

fn fuzzy_match(original: &str, search: &str) -> Option<(usize, usize)> {
    let original_lines: Vec<&str> = original.split_inclusive('\n').collect();
    let search_line_count = search.lines().count();
    if search.chars().count() < 8 || search_line_count == 0 {
        return None;
    }
    let min_lines = search_line_count.saturating_sub(1).max(1);
    let max_lines = (search_line_count + 1).min(original_lines.len());
    let mut best: Option<(f32, usize, usize)> = None;
    let mut ambiguous = false;
    for start_line in 0..original_lines.len() {
        for line_count in min_lines..=max_lines {
            let end_line = start_line + line_count;
            if end_line > original_lines.len() {
                continue;
            }
            let byte_start = original_lines[..start_line]
                .iter()
                .map(|line| line.len())
                .sum();
            let mut byte_end = byte_start
                + original_lines[start_line..end_line]
                    .iter()
                    .map(|line| line.len())
                    .sum::<usize>();
            if let Some(last_line) = original_lines.get(end_line - 1) {
                byte_end -= if last_line.ends_with("\r\n") {
                    2
                } else if last_line.ends_with('\n') {
                    1
                } else {
                    0
                };
            }
            let candidate = &original[byte_start..byte_end];
            let ratio = TextDiff::from_chars(search, candidate).ratio();
            if ratio < 0.88 {
                continue;
            }
            match best {
                None => best = Some((ratio, byte_start, byte_end)),
                Some((best_ratio, _, _)) if ratio > best_ratio => {
                    best = Some((ratio, byte_start, byte_end));
                    ambiguous = false;
                }
                Some((best_ratio, _, _)) if (ratio - best_ratio).abs() < f32::EPSILON => {
                    ambiguous = true;
                }
                _ => {}
            }
        }
    }
    if ambiguous {
        None
    } else {
        best.map(|(_, start, end)| (start, end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multiple_blocks_and_filenames() {
        let response = "### src/a.rs\n<<<<<<< SEARCH\nold\n=======\nnew\n>>>>>>> REPLACE\n### b.py\n<<<<<<< SEARCH\nx\n=======\ny\n>>>>>>> REPLACE";
        let blocks = find_original_update_blocks(response);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].filename, "src/a.rs");
        assert_eq!(blocks[1].filename, "b.py");
    }

    #[test]
    fn reports_missing_filename_and_creates_empty_files() {
        let blocks =
            find_original_update_blocks("<<<<<<< SEARCH\n=======\nnew file\n>>>>>>> REPLACE");
        assert_eq!(blocks[0].filename, "");
        assert_eq!(replace_block("", "", "new file").unwrap(), "new file");
    }

    #[test]
    fn replaces_exact_whitespace_and_ellipsis_matches() {
        assert_eq!(replace_block("a\nb\n", "a\nb", "x").unwrap(), "x\n");
        assert_eq!(
            replace_block(
                "fn main() {\n    run();\n}\n",
                "fn main(){\nrun();\n}",
                "ok"
            )
            .unwrap(),
            "ok\n"
        );
        assert_eq!(
            replace_block("one\ntwo\nthree\n", "one\n...\nthree", "all").unwrap(),
            "all\n"
        );
        assert_eq!(
            replace_block("let answer = 42;\n", "let answr = 42;", "let answer = 0;").unwrap(),
            "let answer = 0;\n"
        );
    }

    #[test]
    fn fails_when_no_match_exists() {
        assert!(replace_block("hello", "missing", "new").is_err());
    }
}
