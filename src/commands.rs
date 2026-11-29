use regex::Regex;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCommand {
    pub name: String,
    pub arguments: String,
}

pub fn parse_command(input: &str) -> Option<ParsedCommand> {
    let input = input.trim().strip_prefix('/')?;
    let (name, arguments) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
    if name.is_empty() {
        return None;
    }
    Some(ParsedCommand {
        name: name.to_ascii_lowercase(),
        arguments: arguments.trim().to_string(),
    })
}

pub fn expand_paths(root: &Path, patterns: &str) -> Vec<PathBuf> {
    let files = walk_files(root);
    let mut expanded = Vec::new();
    for pattern in patterns.split_whitespace() {
        if pattern.contains('*') || pattern.contains('?') {
            let regex = glob_regex(pattern);
            expanded.extend(
                files
                    .iter()
                    .filter(|file| {
                        let relative = file
                            .strip_prefix(root)
                            .unwrap_or(file)
                            .to_string_lossy()
                            .replace('\\', "/");
                        regex.is_match(&relative)
                    })
                    .cloned(),
            );
        } else {
            let path = PathBuf::from(pattern);
            let candidate = if path.is_absolute() {
                path
            } else {
                root.join(path)
            };
            if candidate.is_file() {
                expanded.push(candidate);
            }
        }
    }
    expanded.sort();
    expanded.dedup();
    expanded
}

fn walk_files(root: &Path) -> Vec<PathBuf> {
    let mut pending = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .file_name()
                .is_some_and(|name| name == ".git" || name == "target")
            {
                continue;
            }
            if path.is_dir() {
                pending.push(path);
            } else if path.is_file() {
                files.push(path);
            }
        }
    }
    files
}

fn glob_regex(pattern: &str) -> Regex {
    let pattern = pattern.replace('\\', "/");
    let mut result = String::from("^");
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
                if chars.peek() == Some(&'/') {
                    chars.next();
                    result.push_str("(?:.*/)?");
                } else {
                    result.push_str(".*");
                }
            }
            '*' => result.push_str("[^/]*"),
            '?' => result.push_str("[^/]"),
            other => result.push_str(&regex::escape(&other.to_string())),
        }
    }
    result.push('$');
    Regex::new(&result).expect("glob is converted to a valid regex")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn parses_commands_and_expands_globs_in_a_temp_repo() {
        let command = parse_command("/add src/*.rs").unwrap();
        assert_eq!(command.name, "add");
        assert_eq!(command.arguments, "src/*.rs");
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("src")).unwrap();
        fs::write(temp.path().join("src/main.rs"), "fn main() {}").unwrap();
        fs::write(temp.path().join("src/lib.py"), "pass").unwrap();
        assert_eq!(expand_paths(temp.path(), "src/*.rs").len(), 1);
    }
}
