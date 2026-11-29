use anyhow::{Result, anyhow};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub filename: String,
    pub patch: String,
}

pub fn parse_udiff(text: &str) -> Vec<FileDiff> {
    let lines: Vec<&str> = text.lines().collect();
    let mut result = Vec::new();
    let mut i = 0;
    while i + 1 < lines.len() {
        if lines[i].starts_with("--- ") && lines[i + 1].starts_with("+++ ") {
            let filename = lines[i + 1]
                .trim_start_matches("+++ ")
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_start_matches("b/")
                .to_string();
            let start = i;
            i += 2;
            while i < lines.len() && !lines[i].starts_with("--- ") {
                i += 1;
            }
            result.push(FileDiff {
                filename,
                patch: lines[start..i].join("\n"),
            });
        } else {
            i += 1;
        }
    }
    result
}

pub fn apply_udiff(original: &str, patch: &str) -> Result<String> {
    let lines: Vec<&str> = original.lines().collect();
    let patch_lines: Vec<&str> = patch.lines().collect();
    let mut result = Vec::new();
    let mut source_index = 0;
    let mut i = patch_lines
        .iter()
        .position(|line| line.starts_with("@@"))
        .ok_or_else(|| anyhow!("unified diff contains no hunks"))?;
    while i < patch_lines.len() {
        if !patch_lines[i].starts_with("@@") {
            i += 1;
            continue;
        }
        let hunk_start = i;
        i += 1;
        while i < patch_lines.len() && !patch_lines[i].starts_with("@@") {
            i += 1;
        }
        let expected = patch_lines[hunk_start + 1..i]
            .iter()
            .filter(|l| l.starts_with(' ') || l.starts_with('-'))
            .map(|l| &l[1..])
            .collect::<Vec<_>>();
        let position = locate_hunk(&lines, &expected, source_index).ok_or_else(|| {
            anyhow!(
                "could not match unified diff hunk near {}",
                patch_lines[hunk_start]
            )
        })?;
        result.extend_from_slice(&lines[source_index..position]);
        source_index = position;
        for line in &patch_lines[hunk_start + 1..i] {
            match line.chars().next().unwrap_or(' ') {
                ' ' => {
                    result.push(&line[1..]);
                    source_index += 1;
                }
                '-' => {
                    source_index += 1;
                }
                '+' => result.push(&line[1..]),
                '\\' => {}
                _ => {}
            }
        }
    }
    result.extend_from_slice(&lines[source_index..]);
    let mut output = result.join("\n");
    if original.ends_with('\n') {
        output.push('\n');
    }
    Ok(output)
}

fn locate_hunk(lines: &[&str], expected: &[&str], from: usize) -> Option<usize> {
    if expected.is_empty() {
        return Some(from.min(lines.len()));
    }
    if expected.len() > lines.len() {
        return None;
    }
    (from..=lines.len().saturating_sub(expected.len()))
        .find(|&start| lines[start..start + expected.len()] == *expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_unified_diff_hunk() {
        let patch = "--- a/file.txt\n+++ b/file.txt\n@@ -1,2 +1,2 @@\n hello\n-world\n+rust";
        assert_eq!(
            apply_udiff("hello\nworld\n", patch).unwrap(),
            "hello\nrust\n"
        );
    }
}
