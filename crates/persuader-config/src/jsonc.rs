//! JSON with comments (JSONC), the config file format.
//!
//! Plain JSON has no comments, but the default config explains every key in
//! comments, so config files use the JSONC dialect known from VS Code and
//! Claude Code: `//` line comments, `/* */` block comments and trailing commas.
//! [`strip`] turns such text into plain JSON for `serde_json`; it keeps line
//! breaks so parse errors still point at the right line.

use anyhow::Result;
use serde_json::Value;

/// Parses JSONC text into a JSON value.
pub fn parse(text: &str) -> Result<Value> {
    Ok(serde_json::from_str(&strip(text))?)
}

/// Removes comments and trailing commas from JSONC text, leaving plain JSON.
/// Removed bytes become spaces (line breaks are kept), so byte offsets, lines
/// and columns still match the original text.
pub fn strip(text: &str) -> String {
    let without_comments = strip_comments(text);
    strip_trailing_commas(&without_comments)
}

/// Blanks the comments but keeps trailing commas; byte offsets stay the same.
pub(crate) fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        out.push(escaped);
                    }
                }
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                out.push_str("  ");
                chars.next();
                while let Some(&next) = chars.peek() {
                    if next == '\n' || next == '\r' {
                        break;
                    }
                    push_blank(&mut out, next);
                    chars.next();
                }
            }
            ('/', Some('*')) => {
                out.push_str("  ");
                chars.next();
                let mut previous = '\0';
                for next in chars.by_ref() {
                    if previous == '*' && next == '/' {
                        out.push(' ');
                        break;
                    }
                    push_blank(&mut out, next);
                    previous = next;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// Pushes a line break as it is, any other character as spaces of its length.
fn push_blank(out: &mut String, c: char) {
    if c == '\n' || c == '\r' {
        out.push(c);
    } else {
        out.extend(std::iter::repeat_n(' ', c.len_utf8()));
    }
}

/// Replaces a comma by a space when only whitespace separates it from the `}`
/// or `]` that follows. Runs after [`strip_comments`], so comments between the
/// comma and the bracket are already whitespace.
fn strip_trailing_commas(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if in_string {
            out.push(c);
            if c == '\\' {
                if let Some(&escaped) = chars.get(index + 1) {
                    out.push(escaped);
                    index += 1;
                }
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if c == ','
            && matches!(
                chars[index + 1..].iter().find(|next| !next.is_whitespace()),
                Some('}' | ']')
            )
        {
            out.push(' ');
        } else {
            out.push(c);
        }
        index += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn comments_and_trailing_commas_are_removed() {
        let text = r#"{
            // line comment
            "a": 1, /* block
                       comment */
            "list": [1, 2,],
            "nested": { "b": true, },
        }"#;
        assert_eq!(
            parse(text).unwrap(),
            json!({"a": 1, "list": [1, 2], "nested": {"b": true}})
        );
    }

    #[test]
    fn comment_markers_and_commas_inside_strings_are_kept() {
        let text = r#"{"url": "http://x//y", "glob": "/*.rs", "quote": "a\"//b", "c": ",}"}"#;
        assert_eq!(
            parse(text).unwrap(),
            json!({"url": "http://x//y", "glob": "/*.rs", "quote": "a\"//b", "c": ",}"})
        );
    }

    #[test]
    fn line_numbers_survive_stripping() {
        let text = "{\n  // comment\n  /* a\n  b */\n  \"a\": oops\n}";
        let stripped = strip(text);
        assert_eq!(stripped.lines().count(), text.lines().count());
        let error = serde_json::from_str::<Value>(&stripped).unwrap_err();
        assert_eq!(error.line(), 5);
    }

    #[test]
    fn byte_offsets_survive_stripping() {
        let text = "{ // größer\n /* ü */ \"a\": 1, }";
        let stripped = strip(text);
        assert_eq!(stripped.len(), text.len());
        assert_eq!(stripped.find("\"a\""), text.find("\"a\""));
    }

    #[test]
    fn a_trailing_comma_before_a_comment_is_removed() {
        assert_eq!(parse("{\"a\": 1, // last\n}").unwrap(), json!({"a": 1}));
    }
}
