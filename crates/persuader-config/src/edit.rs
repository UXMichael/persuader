//! Changes single values in a config file and leaves the rest of the text,
//! above all the user's comments, as it is.
//!
//! The text is not parsed into a tree and printed again. Instead the position
//! of a value is looked up in a copy whose comments are blanked (same byte
//! offsets, see [`jsonc::strip_comments`]), and only that part of the original
//! is replaced. Every result is parsed again and compared with the expected
//! config, so a file is never replaced by one that means something else.

use crate::jsonc;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value};
use std::fs;
use std::io::Write;
use std::ops::Range;
use std::path::Path;

/// One change to a config. A path names nested keys: `["llm", "timeout_secs"]`.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// Sets a value and creates missing parent objects. An object is merged
    /// into an existing one key by key, so comments between unchanged keys
    /// stay; keys it does not name are removed. A changed array is rewritten
    /// as a whole, including comments inside it.
    Set { path: Vec<String>, value: Value },
    /// Removes a key; a missing key is not an error.
    Remove { path: Vec<String> },
}

/// Applies `changes` to the config file at `path` and returns whether the file
/// changed. A missing file is created. Either all changes are written or none.
///
/// The values of an old TOML config are written together with the changes to a
/// new [`crate::CONFIG_FILE`] next to it, which is read instead from then on.
/// The TOML file itself stays as it is.
pub fn update_file(path: &Path, changes: &[Change]) -> Result<bool> {
    if crate::is_toml(path) {
        return convert_toml(path, changes);
    }
    let old = match fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error).with_context(|| format!("could not read config {}", path.display()));
        }
    };
    let new = apply_changes(old.as_deref().unwrap_or("{\n}\n"), changes)
        .with_context(|| format!("could not edit config {}", path.display()))?;
    if old.as_ref() == Some(&new) {
        return Ok(false);
    }
    write_atomically(path, &new)
        .with_context(|| format!("could not write config {}", path.display()))?;
    Ok(true)
}

fn convert_toml(path: &Path, changes: &[Change]) -> Result<bool> {
    let target = path.with_file_name(crate::CONFIG_FILE);
    ensure!(
        !target.exists(),
        "{} is not used, {} replaces it",
        path.display(),
        target.display()
    );
    let Value::Object(values) = crate::merge_config_files(&[(path.to_path_buf(), true)])? else {
        bail!("config {} is not an object", path.display());
    };
    let mut all: Vec<Change> = values
        .into_iter()
        .map(|(key, value)| Change::Set {
            path: vec![key],
            value,
        })
        .collect();
    all.extend_from_slice(changes);
    update_file(&target, &all)
}

/// Writes through a temporary file, so a crash never leaves half a config.
fn write_atomically(path: &Path, text: &str) -> Result<()> {
    // Replace the target of a symlink (dotfile managers), not the link.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let directory = match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    fs::create_dir_all(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(text.as_bytes())?;
    file.as_file().sync_all()?;
    if let Ok(metadata) = fs::metadata(&target) {
        file.as_file().set_permissions(metadata.permissions())?;
    }
    file.persist(&target)?;
    Ok(())
}

/// Applies `changes` in order to JSONC `text` and returns the new text.
pub fn apply_changes(text: &str, changes: &[Change]) -> Result<String> {
    let mut expected = jsonc::parse(text).context("invalid JSON")?;
    ensure!(expected.is_object(), "the config is not a JSON object");
    let mut text = text.to_string();
    for change in changes {
        match change {
            Change::Set { path, value } => {
                // The same number may parse to a slightly different float than
                // the caller's; compare with what will be read back.
                let value: Value = serde_json::from_str(&value.to_string())?;
                set_expected(&mut expected, path, &value)?;
                text = set(&text, path, &value)?;
            }
            Change::Remove { path } => {
                ensure!(!path.is_empty(), "empty config path");
                if let Some((key, parents)) = path.split_last()
                    && let Some(Value::Object(parent)) = parents
                        .iter()
                        .try_fold(&mut expected, |value, key| value.get_mut(key.as_str()))
                {
                    parent.remove(key);
                }
                text = remove(text, path)?;
            }
        }
        ensure!(
            jsonc::parse(&text).is_ok_and(|actual| actual == expected),
            "the file's layout is not supported; please edit it by hand"
        );
    }
    Ok(text)
}

fn set_expected(config: &mut Value, path: &[String], value: &Value) -> Result<()> {
    ensure!(!path.is_empty(), "empty config path");
    let mut current = config;
    for (index, key) in path.iter().enumerate() {
        let Value::Object(object) = current else {
            bail!("{} is not an object", path[..index].join("."));
        };
        current = object
            .entry(key.clone())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    *current = value.clone();
    Ok(())
}

/// A `"key": value` pair, as byte ranges of the text.
struct Member {
    key: String,
    start: usize,
    value: Range<usize>,
    comma: Option<usize>,
}

/// An object, `open` and `close` are the positions of its braces.
struct Object {
    open: usize,
    close: usize,
    members: Vec<Member>,
}

impl Object {
    /// The member that counts: of duplicate keys the last one wins.
    fn find(&self, key: &str) -> Option<usize> {
        self.members.iter().rposition(|member| member.key == key)
    }
}

fn skip_whitespace(code: &str, position: usize) -> usize {
    code[position..]
        .find(|c: char| !c.is_whitespace())
        .map_or(code.len(), |offset| position + offset)
}

/// End of the string that starts at `start`.
fn string_end(code: &str, start: usize) -> usize {
    let bytes = code.as_bytes();
    let mut position = start + 1;
    while position < bytes.len() {
        match bytes[position] {
            b'\\' => position += 2,
            b'"' => return position + 1,
            _ => position += 1,
        }
    }
    code.len()
}

/// End of the value that starts at `start`.
fn value_end(code: &str, start: usize) -> usize {
    let bytes = code.as_bytes();
    let mut position = start;
    let mut depth = 0usize;
    while position < bytes.len() {
        match bytes[position] {
            b'"' => {
                position = string_end(code, position);
                if depth == 0 {
                    return position;
                }
                continue;
            }
            b'{' | b'[' => depth += 1,
            b'}' | b']' if depth == 0 => return position,
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return position + 1;
                }
            }
            b',' if depth == 0 => return position,
            c if depth == 0 && c.is_ascii_whitespace() => return position,
            _ => {}
        }
        position += 1;
    }
    code.len()
}

/// Reads the members of the object at `open`. `code` is valid JSON apart from
/// blanked comments and trailing commas.
fn read_object(code: &str, open: usize) -> Result<Object> {
    let bytes = code.as_bytes();
    let mut members = Vec::new();
    let mut position = open + 1;
    loop {
        position = skip_whitespace(code, position);
        match bytes.get(position) {
            Some(b'}') => {
                return Ok(Object {
                    open,
                    close: position,
                    members,
                });
            }
            Some(b'"') => {}
            _ => bail!("expected a key at byte {position}"),
        }
        let start = position;
        let key_end = string_end(code, start);
        let key = serde_json::from_str(&code[start..key_end])?;
        let colon = skip_whitespace(code, key_end);
        ensure!(bytes.get(colon) == Some(&b':'), "expected `:` at {colon}");
        let value_start = skip_whitespace(code, colon + 1);
        let value = value_start..value_end(code, value_start);
        position = skip_whitespace(code, value.end);
        let comma = (bytes.get(position) == Some(&b',')).then_some(position);
        if comma.is_some() {
            position += 1;
        }
        members.push(Member {
            key,
            start,
            value,
            comma,
        });
    }
}

fn set(text: &str, path: &[String], value: &Value) -> Result<String> {
    let code = jsonc::strip_comments(text);
    let mut object = read_object(&code, skip_whitespace(&code, 0))?;
    let unit = indent_unit(text, &object);
    for (depth, key) in path.iter().enumerate() {
        let Some(index) = object.find(key) else {
            // Wrap the value in the missing parents.
            let value = path[depth + 1..]
                .iter()
                .rev()
                .fold(value.clone(), |value, key| {
                    Value::Object(Map::from_iter([(key.clone(), value)]))
                });
            return Ok(insert(text, &code, &object, key, &value, &unit));
        };
        let range = object.members[index].value.clone();
        if depth + 1 < path.len() {
            object = read_object(&code, range.start)?;
            continue;
        }
        let old = jsonc::parse(&text[range.clone()])?;
        if old == *value {
            break;
        }
        if let (Value::Object(old), Value::Object(new)) = (&old, value) {
            return merge(text, path, old, new);
        }
        let indent = line_indent(text, object.members[index].start);
        let new = format_value(value, indent, &unit, newline(text));
        return Ok(splice(text, vec![(range, new)]));
    }
    Ok(text.to_string())
}

/// Turns the object at `path` from `old` into `new`, key by key.
fn merge(
    text: &str,
    path: &[String],
    old: &Map<String, Value>,
    new: &Map<String, Value>,
) -> Result<String> {
    let child = |key: &String| [path, std::slice::from_ref(key)].concat();
    let mut text = text.to_string();
    // Add before removing: new keys then follow the existing ones.
    for (key, value) in new {
        text = set(&text, &child(key), value)?;
    }
    for key in old.keys().filter(|key| !new.contains_key(*key)) {
        text = remove(text, &child(key))?;
    }
    Ok(text)
}

/// Adds a member behind the last one, on its own line unless the object is
/// written on a single line.
fn insert(text: &str, code: &str, object: &Object, key: &str, value: &Value, unit: &str) -> String {
    let newline = newline(text);
    let last = object.members.last();
    let indent = match last {
        Some(last) => line_indent(text, last.start).to_string(),
        None => format!("{}{unit}", line_indent(text, object.open)),
    };
    let mut member = format!(
        "{}: {}",
        Value::from(key),
        format_value(value, &indent, unit, newline)
    );
    let mut edits = Vec::new();
    let anchor = match last {
        Some(last) => match last.comma {
            // Keep the style: a trailing comma stays a trailing comma.
            Some(comma) => {
                member.push(',');
                comma + 1
            }
            None => {
                edits.push((last.value.end..last.value.end, ",".to_string()));
                last.value.end
            }
        },
        None => object.open + 1,
    };
    let multiline = text[object.open..object.close].contains('\n');
    if last.is_some() && !multiline {
        edits.push((anchor..anchor, format!(" {member}")));
    } else {
        // Behind a comment that belongs to the last member.
        let position = rest_of_line(text, code, anchor)
            .filter(|end| *end < object.close)
            .unwrap_or(anchor);
        let mut line = format!("{newline}{indent}{member}");
        if !multiline {
            line.push_str(newline);
            line.push_str(line_indent(text, object.open));
        }
        edits.push((position..position, line));
    }
    splice(text, edits)
}

/// Removes every member named by `path` (duplicate keys, too).
fn remove(mut text: String, path: &[String]) -> Result<String> {
    let Some((key, parents)) = path.split_last() else {
        bail!("empty config path");
    };
    loop {
        let code = jsonc::strip_comments(&text);
        let mut object = read_object(&code, skip_whitespace(&code, 0))?;
        for parent in parents {
            let Some(index) = object.find(parent) else {
                return Ok(text);
            };
            let start = object.members[index].value.start;
            if code.as_bytes().get(start) != Some(&b'{') {
                return Ok(text);
            }
            object = read_object(&code, start)?;
        }
        let Some(index) = object.find(key) else {
            return Ok(text);
        };
        text = remove_member(&text, &code, &object, index);
    }
}

fn remove_member(text: &str, code: &str, object: &Object, index: usize) -> String {
    let member = &object.members[index];
    let mut edits = Vec::new();
    let end = match member.comma {
        Some(comma) => comma + 1,
        None => {
            // The new last member had a comma only because of this one.
            if let Some(comma) = index
                .checked_sub(1)
                .and_then(|previous| object.members[previous].comma)
            {
                edits.push((comma..comma + 1, String::new()));
            }
            member.value.end
        }
    };
    let line = line_start(text, member.start);
    let range = match rest_of_line(text, code, end) {
        // Alone on its lines: remove them with the comment behind the value.
        Some(line_end) if text[line..member.start].trim().is_empty() => {
            let next = text[line_end..]
                .find('\n')
                .map_or(line_end, |offset| line_end + offset + 1);
            line..next
        }
        _ => {
            let before = text[..member.start].trim_end_matches([' ', '\t']).len();
            before..end
        }
    };
    edits.push((range, String::new()));
    splice(text, edits)
}

/// End of the line (before its line break) when only comments that end on this
/// line follow `position`.
fn rest_of_line(text: &str, code: &str, position: usize) -> Option<usize> {
    let end = text[position..]
        .find('\n')
        .map_or(text.len(), |offset| position + offset);
    let rest = &text[position..end];
    let open_comment = match (rest.rfind("/*"), rest.rfind("*/")) {
        (Some(open), Some(close)) => open + 2 > close,
        (Some(_), None) => true,
        _ => false,
    };
    (code[position..end].trim().is_empty() && !open_comment)
        .then(|| position + rest.strip_suffix('\r').unwrap_or(rest).len())
}

/// Applies non-overlapping edits given in ascending order. Edits at the same
/// position are inserted in order.
fn splice(text: &str, edits: Vec<(Range<usize>, String)>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut position = 0;
    for (range, replacement) in edits {
        out.push_str(&text[position..range.start]);
        out.push_str(&replacement);
        position = range.end;
    }
    out.push_str(&text[position..]);
    out
}

fn newline(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

fn line_start(text: &str, position: usize) -> usize {
    text[..position].rfind('\n').map_or(0, |index| index + 1)
}

/// The whitespace at the start of the line that contains `position`.
fn line_indent(text: &str, position: usize) -> &str {
    let line = &text[line_start(text, position)..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// One level of indentation: that of the first top-level key, or 4 spaces.
fn indent_unit(text: &str, root: &Object) -> String {
    root.members
        .first()
        .map(|member| line_indent(text, member.start))
        .filter(|indent| !indent.is_empty())
        .unwrap_or("    ")
        .to_string()
}

/// Prints a value like the default config: lists of plain values on one line,
/// objects with a line per key.
fn format_value(value: &Value, indent: &str, unit: &str, newline: &str) -> String {
    let inner = format!("{indent}{unit}");
    let (open, close, items): (_, _, Vec<String>) = match value {
        Value::Object(object) if !object.is_empty() => (
            '{',
            '}',
            object
                .iter()
                .map(|(key, value)| {
                    let value = format_value(value, &inner, unit, newline);
                    format!("{}: {value}", Value::from(key.as_str()))
                })
                .collect(),
        ),
        Value::Array(array) if array.iter().any(|item| item.is_object() || item.is_array()) => (
            '[',
            ']',
            array
                .iter()
                .map(|item| format_value(item, &inner, unit, newline))
                .collect(),
        ),
        Value::Array(array) => {
            let items: Vec<String> = array.iter().map(Value::to_string).collect();
            return format!("[{}]", items.join(", "));
        }
        value => return value.to_string(),
    };
    let separator = format!(",{newline}{inner}");
    format!(
        "{open}{newline}{inner}{}{newline}{indent}{close}",
        items.join(&separator)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DEFAULT_CONFIG;
    use serde_json::json;

    fn path(path: &str) -> Vec<String> {
        path.split('.').map(str::to_string).collect()
    }

    fn set(key: &str, value: Value) -> Change {
        Change::Set {
            path: path(key),
            value,
        }
    }

    fn remove(key: &str) -> Change {
        Change::Remove { path: path(key) }
    }

    fn edit(text: &str, change: Change) -> String {
        apply_changes(text, &[change]).unwrap()
    }

    #[test]
    fn only_the_changed_value_of_the_default_config_differs() {
        let new = edit(DEFAULT_CONFIG, set("llm.timeout_secs", json!(600)));
        assert_eq!(
            new,
            DEFAULT_CONFIG.replace("\"timeout_secs\": 60,", "\"timeout_secs\": 600,")
        );
        assert_eq!(
            edit(&new, set("llm.timeout_secs", json!(60))),
            DEFAULT_CONFIG
        );
    }

    #[test]
    fn every_value_of_the_default_config_can_be_replaced_and_removed() {
        let comments = |text: &str| text.lines().filter(|l| l.trim().starts_with("//")).count();
        let config = jsonc::parse(DEFAULT_CONFIG).unwrap();
        for key in config.as_object().unwrap().keys() {
            let key = vec![key.clone()];
            let changes = [
                Change::Set {
                    path: key.clone(),
                    value: json!({ "x": [1, { "y": "ü" }] }),
                },
                Change::Remove { path: key.clone() },
            ];
            let new = apply_changes(DEFAULT_CONFIG, &changes).unwrap();
            if !config[&key[0]].is_object() {
                assert_eq!(comments(&new), comments(DEFAULT_CONFIG), "{key:?}");
            }
        }
    }

    #[test]
    fn new_keys_follow_the_last_one_and_its_comment() {
        let text = "{\n  // größe\n  \"a\": 1, // one\n  // \"c\": 3,\n}\n";
        assert_eq!(
            edit(text, set("b", json!(["x", "y"]))),
            "{\n  // größe\n  \"a\": 1, // one\n  \"b\": [\"x\", \"y\"],\n  // \"c\": 3,\n}\n"
        );
        assert_eq!(
            edit("{\n  \"a\": 1 // one\n}\n", set("b", json!(2))),
            "{\n  \"a\": 1, // one\n  \"b\": 2\n}\n"
        );
        assert_eq!(
            edit("{ \"a\": 1 }", set("b", json!(2))),
            "{ \"a\": 1, \"b\": 2 }"
        );
    }

    #[test]
    fn missing_parents_are_created() {
        let expected = "{\n    \"llm\": {\n        \"model\": \"x\"\n    }\n}";
        assert_eq!(edit("{}", set("llm.model", json!("x"))), expected);
        assert_eq!(edit("{\n}", set("llm.model", json!("x"))), expected);
    }

    #[test]
    fn unusual_comments_do_not_break_edits() {
        for text in [
            "{\n \"a\": 1, /* two\n lines */\n}",
            "{\n \"a\": 1 // not /* open\n}",
            "{ /* only */ }",
            "/* head } */ { \"a\": /* v */ 1 /* , */ , }",
            "{\n \"a\": 1, \"z\": \"//\\\"}\" }",
            "{\n \"a\": 1, /* x */ // \"b\": 2\n}",
        ] {
            let new = edit(text, set("b.c", json!(2)));
            let new = edit(&new, set("a", json!([{ "k": null }])));
            assert_eq!(
                new.matches("/*").count(),
                text.matches("/*").count(),
                "{text:?} -> {new:?}"
            );
            // Comments that belong to a removed key go with it.
            let new = edit(&edit(&new, remove("b")), remove("a"));
            assert_eq!(jsonc::parse(&new).unwrap().get("a"), None);
        }
    }

    #[test]
    fn removing_a_key_takes_its_line_and_the_superfluous_comma() {
        let text = "{\n  // about a\n  \"a\": 1,\n  \"b\": 2 // two\n}\n";
        assert_eq!(edit(text, remove("b")), "{\n  // about a\n  \"a\": 1\n}\n");
        assert_eq!(
            edit(text, remove("a")),
            "{\n  // about a\n  \"b\": 2 // two\n}\n"
        );
        assert_eq!(edit("{ \"a\": 1, \"b\": 2 }", remove("b")), "{ \"a\": 1 }");
        assert_eq!(edit(text, remove("x.y")), text);
        assert_eq!(edit(text, remove("a.y")), text);
    }

    #[test]
    fn objects_are_merged_so_comments_between_their_keys_stay() {
        let text =
            "{\n  \"llm\": {\n    // keep\n    \"model\": \"a\",\n    \"old\": 1,\n  },\n}\n";
        assert_eq!(
            edit(text, set("llm", json!({ "model": "b", "new": true }))),
            "{\n  \"llm\": {\n    // keep\n    \"model\": \"b\",\n    \"new\": true,\n  },\n}\n"
        );
    }

    #[test]
    fn duplicate_keys_change_the_effective_one_and_are_removed_together() {
        let text = "{\"a\": 1, \"a\": 2}";
        assert_eq!(edit(text, set("a", json!(3))), "{\"a\": 1, \"a\": 3}");
        assert_eq!(edit(text, remove("a")), "{}");
    }

    #[test]
    fn windows_line_endings_are_kept() {
        let text = "{\r\n\t\"a\": 1 // one\r\n}\r\n";
        let new = edit(text, set("b", json!({ "c": 1 })));
        assert_eq!(
            new,
            "{\r\n\t\"a\": 1, // one\r\n\t\"b\": {\r\n\t\t\"c\": 1\r\n\t}\r\n}\r\n"
        );
        assert_eq!(edit(&new, remove("b")), text);
    }

    #[test]
    fn values_that_are_not_objects_are_not_overwritten_by_their_children() {
        let text = "{ \"sap_adt\": true }";
        let error = apply_changes(text, &[set("sap_adt.url", json!("x"))]).unwrap_err();
        assert!(error.to_string().contains("sap_adt is not an object"));
        assert!(apply_changes("[]", &[set("a", json!(1))]).is_err());
        assert!(apply_changes("{ \"a\": }", &[set("a", json!(1))]).is_err());
    }

    #[test]
    fn files_are_created_updated_and_left_alone_on_errors() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("new").join(crate::CONFIG_FILE);
        assert!(update_file(&file, &[set("map-tokens", json!(5))]).unwrap());
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(text, "{\n    \"map-tokens\": 5\n}\n");
        assert!(!update_file(&file, &[set("map-tokens", json!(5))]).unwrap());

        let changes = [set("a", json!(1)), set("map-tokens.x", json!(1))];
        assert!(update_file(&file, &changes).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
        // No temporary file is left behind.
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn changing_a_toml_config_continues_in_a_json_file_with_all_values() {
        let temp = tempfile::tempdir().unwrap();
        let legacy = temp.path().join(".persuader.toml");
        let toml = "# mine\nmodel = \"opus\"\nlsp = true\n\
                    [mcp_servers.\"a.b\"]\nargs = [\"C:\\\\x\"]\n[llm]\ntimeout_secs = 5\n";
        fs::write(&legacy, toml).unwrap();
        let changes = [
            set("llm.timeout_secs", json!(9)),
            Change::Remove {
                path: vec!["lsp".to_string()],
            },
        ];
        assert!(update_file(&legacy, &changes).unwrap());
        assert_eq!(fs::read_to_string(&legacy).unwrap(), toml);

        let current = crate::config_file_in(temp.path());
        assert_eq!(current, temp.path().join(crate::CONFIG_FILE));
        assert_eq!(
            crate::merge_config_files(&[(current.clone(), true)]).unwrap(),
            json!({
                "model": "opus",
                "mcp_servers": { "a.b": { "args": ["C:\\x"] } },
                "llm": { "timeout_secs": 9 },
            })
        );

        // The TOML file is out of use now and must not overwrite the new one.
        let text = fs::read_to_string(&current).unwrap();
        assert!(update_file(&legacy, &changes).is_err());
        assert_eq!(fs::read_to_string(&current).unwrap(), text);
    }

    #[test]
    fn a_broken_toml_config_is_not_converted() {
        let temp = tempfile::tempdir().unwrap();
        let legacy = temp.path().join(".persuader.toml");
        fs::write(&legacy, "model = [broken\n").unwrap();
        assert!(update_file(&legacy, &[set("model", json!("x"))]).is_err());
        assert!(!temp.path().join(crate::CONFIG_FILE).exists());
    }
}
