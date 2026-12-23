//! Comments of the user on lines of a change, as a message for the agent.

use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    /// The changed file as the agent named it, usually absolute.
    path: String,
    /// The number of the line in the new file, for a removed one in the old.
    line: u32,
    removed: bool,
    /// The text of the line.
    code: String,
    text: String,
}

/// The message the agent gets: the comments by file and line, then `text`.
#[tauri::command]
pub fn review_message(folder: &Path, mut comments: Vec<Comment>, text: &str) -> String {
    comments.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    let mut parts = vec!["My comments on your changes:".to_string()];
    for Comment {
        path,
        line,
        removed,
        code,
        text,
    } in &comments
    {
        let path = Path::new(path);
        let path = path.strip_prefix(folder).unwrap_or(path).to_string_lossy();
        // The model knows the files of the project with `/`.
        let path = if cfg!(windows) {
            path.replace('\\', "/")
        } else {
            path.into_owned()
        };
        let place = if *removed {
            format!("removed line {line}")
        } else {
            format!("line {line}")
        };
        parts.push(format!(
            "{path}, {place}:\n> {}\n{}",
            code.trim(),
            text.trim()
        ));
    }
    if !text.trim().is_empty() {
        parts.push(text.trim().to_string());
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_name_file_line_and_code() {
        let folder = Path::new("/work/shop");
        let comment = |path: &str, line, removed, code: &str, text: &str| Comment {
            path: path.to_string(),
            line,
            removed,
            code: code.to_string(),
            text: text.to_string(),
        };
        let comments = vec![
            comment("/work/shop/src/b.rs", 9, true, "check();", "Keep this."),
            comment(
                "/work/shop/src/b.rs",
                2,
                false,
                "  let x = 1;",
                " Use a constant.\n",
            ),
            comment("/other/a.rs", 1, false, "", "Why?"),
        ];
        assert_eq!(
            review_message(folder, comments, "\nThen run the tests."),
            "My comments on your changes:\n\n\
             /other/a.rs, line 1:\n> \nWhy?\n\n\
             src/b.rs, line 2:\n> let x = 1;\nUse a constant.\n\n\
             src/b.rs, removed line 9:\n> check();\nKeep this.\n\n\
             Then run the tests."
        );
    }
}
