//! ABAP definitions for the repository map, for `.abap` files (abapGit layout).
//!
//! There is no tree-sitter grammar for ABAP that builds with our tree-sitter
//! version (the crates.io one pins tree-sitter 0.26, and `links = "tree-sitter"`
//! allows only one version per build). ABAP's statement syntax is regular enough
//! for a small statement scanner instead: comments are removed, statements are
//! split at `.`, chains (`METHODS: a, b.`) are expanded, and the keywords that
//! start a definition are matched case-insensitively.
//!
//! ABAP identifiers are case-insensitive, so names and references are stored in
//! lowercase; that lets `ZCL_FOO` in one file match `zcl_foo` in another.
//! Method implementations (`METHOD … ENDMETHOD`) are not listed, because the
//! `METHODS` declaration in the class definition carries the signature.

use super::{FileTags, Tag};
use regex::Regex;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Whether `file` is ABAP source (`zcl_foo.clas.abap`, `zreport.prog.abap`, ...).
pub(super) fn is_abap(file: &Path) -> bool {
    file.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("abap"))
}

/// One ABAP statement without comments, whitespace collapsed, without the `.`.
struct Statement {
    text: String,
    start_line: usize,
    end_line: usize,
}

pub(super) fn extract(source: &str) -> FileTags {
    let mut result = FileTags::default();
    // Open blocks: the tag they belong to (if listed) and the statement closing them.
    let mut open: Vec<(Option<usize>, &str)> = Vec::new();
    // Depth of `BEGIN OF … END OF` in TYPES / CONSTANTS; their components are not listed.
    let mut structure_depth = 0usize;

    for statement in statements(source) {
        for text in expand_chain(&statement.text) {
            let words: Vec<&str> = text.split_whitespace().collect();
            let word = |index: usize| {
                words
                    .get(index)
                    .map(|word| word.to_ascii_uppercase())
                    .unwrap_or_default()
            };
            let mut define = |kind: &str, name: &str| {
                result.definitions.push(Tag {
                    name: name.to_ascii_lowercase(),
                    file: PathBuf::new(),
                    line: statement.start_line,
                    kind: kind.to_string(),
                    signature: text.clone(),
                    start_line: statement.start_line,
                    end_line: statement.end_line,
                });
                result.definitions.len() - 1
            };
            let declaration_only = matches!(word(2).as_str(), "DEFERRED" | "LOAD")
                || matches!(word(3).as_str(), "DEFERRED" | "LOAD");
            match word(0).as_str() {
                "CLASS" if word(2) == "DEFINITION" && !declaration_only => {
                    let index = define("class", words[1]);
                    open.push((Some(index), "ENDCLASS"));
                }
                "CLASS" if word(2) == "IMPLEMENTATION" => open.push((None, "ENDCLASS")),
                "INTERFACE" if words.len() >= 2 && !declaration_only => {
                    let index = define("interface", words[1]);
                    open.push((Some(index), "ENDINTERFACE"));
                }
                "FORM" if words.len() >= 2 => {
                    let index = define("function", words[1]);
                    open.push((Some(index), "ENDFORM"));
                }
                "FUNCTION" if words.len() >= 2 => {
                    let index = define("function", words[1]);
                    open.push((Some(index), "ENDFUNCTION"));
                }
                "METHODS" | "CLASS-METHODS" if words.len() >= 2 => {
                    define("method", words[1]);
                }
                "EVENTS" | "CLASS-EVENTS" if words.len() >= 2 => {
                    define("event", words[1]);
                }
                "REPORT" | "PROGRAM" if words.len() >= 2 => {
                    define("module", words[1]);
                }
                "TYPES" | "CONSTANTS" if words.len() >= 2 => {
                    let kind = if word(0) == "TYPES" {
                        "type"
                    } else {
                        "constant"
                    };
                    match (word(1).as_str(), word(2).as_str()) {
                        ("BEGIN", "OF") => {
                            // `BEGIN OF ENUM name` and `BEGIN OF MESH name` name the next word.
                            let name = match word(3).as_str() {
                                "ENUM" | "MESH" => words.get(4),
                                _ => words.get(3),
                            };
                            if structure_depth == 0
                                && let Some(name) = name
                            {
                                define(kind, name);
                            }
                            structure_depth += 1;
                        }
                        ("END", "OF") => structure_depth = structure_depth.saturating_sub(1),
                        _ if structure_depth == 0 => {
                            define(kind, words[1]);
                        }
                        _ => {}
                    }
                }
                closing @ ("ENDCLASS" | "ENDINTERFACE" | "ENDFORM" | "ENDFUNCTION") => {
                    if let Some(position) = open.iter().rposition(|(_, end)| *end == closing) {
                        if let Some(index) = open[position].0 {
                            result.definitions[index].end_line = statement.end_line;
                        }
                        open.truncate(position);
                    }
                }
                _ => {}
            }
        }
    }

    let defined: HashSet<&str> = result
        .definitions
        .iter()
        .map(|tag| tag.name.as_str())
        .collect();
    result.references = identifiers(source)
        .filter(|word| !defined.contains(word.as_str()))
        .collect();
    result
}

/// Identifiers outside comments, lowercased. ABAP names
/// may contain a namespace in slashes (`/abc/cl_foo`).
fn identifiers(source: &str) -> impl Iterator<Item = String> + '_ {
    static IDENTIFIER: OnceLock<Regex> = OnceLock::new();
    let identifier = IDENTIFIER
        .get_or_init(|| Regex::new(r"(?:/\w+/)?[A-Za-z_]\w{2,}").expect("valid identifier regex"));
    statements(source).into_iter().flat_map(|statement| {
        identifier
            .find_iter(&statement.text)
            .map(|m| m.as_str().to_ascii_lowercase())
            .collect::<Vec<_>>()
    })
}

/// Splits ABAP source into statements. Removes full-line comments (`*` in the
/// first column) and end-of-line comments (`"`), keeps `.` inside literals
/// ('…', `…`, |…|) and collapses whitespace.
fn statements(source: &str) -> Vec<Statement> {
    let mut statements = Vec::new();
    let mut text = String::new();
    let mut start_line = 0;
    for (index, line) in source.lines().enumerate() {
        let number = index + 1;
        if line.starts_with('*') {
            continue;
        }
        let mut literal: Option<char> = None;
        for c in line.chars() {
            if let Some(delimiter) = literal {
                text.push(c);
                if c == delimiter {
                    literal = None;
                }
                continue;
            }
            match c {
                '"' => break,
                '\'' | '`' | '|' => {
                    literal = Some(c);
                    text.push(c);
                }
                '.' => {
                    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !collapsed.is_empty() {
                        statements.push(Statement {
                            text: collapsed,
                            start_line,
                            end_line: number,
                        });
                    }
                    text.clear();
                }
                _ => {
                    if text.trim().is_empty() && !c.is_whitespace() {
                        start_line = number;
                    }
                    text.push(c);
                }
            }
        }
        text.push(' ');
    }
    statements
}

/// Expands a chained statement (`METHODS: a IMPORTING x, b.`) into one
/// statement per part (`METHODS a IMPORTING x`, `METHODS b`).
fn expand_chain(text: &str) -> Vec<String> {
    let Some(colon) = top_level_positions(text, ':').next() else {
        return vec![text.to_string()];
    };
    let head = text[..colon].trim();
    let rest = &text[colon + 1..];
    let mut parts = Vec::new();
    let mut start = 0;
    for comma in top_level_positions(rest, ',').chain(std::iter::once(rest.len())) {
        let part = rest[start..comma].trim();
        if !part.is_empty() {
            parts.push(format!("{head} {part}"));
        }
        start = comma + 1;
    }
    parts
}

/// Byte positions of `wanted` outside literals and parentheses.
fn top_level_positions(text: &str, wanted: char) -> impl Iterator<Item = usize> + '_ {
    let mut literal: Option<char> = None;
    let mut depth = 0i32;
    text.char_indices().filter_map(move |(index, c)| {
        if let Some(delimiter) = literal {
            if c == delimiter {
                literal = None;
            }
            return None;
        }
        match c {
            '\'' | '`' | '|' => literal = Some(c),
            '(' => depth += 1,
            ')' => depth -= 1,
            _ if c == wanted && depth <= 0 => return Some(index),
            _ => {}
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLASS: &str = r#"* Report on flights
CLASS zcl_flight_report DEFINITION
  PUBLIC
  FINAL
  CREATE PUBLIC .

  PUBLIC SECTION.
    INTERFACES zif_report.
    TYPES:
      BEGIN OF ty_flight,
        carrid TYPE s_carr_id,
        connid TYPE s_conn_id,
      END OF ty_flight,
      tt_flights TYPE STANDARD TABLE OF ty_flight WITH EMPTY KEY.
    CONSTANTS c_max_rows TYPE i VALUE 100. " upper limit. not a statement end
    METHODS:
      constructor
        IMPORTING
          iv_carrier TYPE s_carr_id,
      get_flights
        RETURNING
          VALUE(rt_flights) TYPE tt_flights.
    CLASS-METHODS create RETURNING VALUE(ro_report) TYPE REF TO zcl_flight_report.
  PRIVATE SECTION.
    DATA mv_carrier TYPE s_carr_id.
ENDCLASS.

CLASS zcl_flight_report IMPLEMENTATION.
  METHOD get_flights.
    DATA(lv_text) = |Rows. { c_max_rows }|.
    SELECT carrid, connid FROM spfli INTO TABLE @rt_flights UP TO @c_max_rows ROWS.
  ENDMETHOD.
  METHOD constructor.
    mv_carrier = iv_carrier.
  ENDMETHOD.
  METHOD create.
    ro_report = NEW #( 'LH' ).
  ENDMETHOD.
ENDCLASS.
"#;

    fn names(tags: &FileTags) -> Vec<(&str, &str, usize, usize)> {
        tags.definitions
            .iter()
            .map(|tag| {
                (
                    tag.kind.as_str(),
                    tag.name.as_str(),
                    tag.start_line,
                    tag.end_line,
                )
            })
            .collect()
    }

    #[test]
    fn class_definitions_with_chained_declarations_are_listed() {
        let tags = extract(CLASS);
        assert_eq!(
            names(&tags),
            [
                ("class", "zcl_flight_report", 2, 26),
                ("type", "ty_flight", 9, 14),
                ("type", "tt_flights", 9, 14),
                ("constant", "c_max_rows", 15, 15),
                ("method", "constructor", 16, 22),
                ("method", "get_flights", 16, 22),
                ("method", "create", 23, 23),
            ]
        );
        assert_eq!(
            tags.definitions[0].signature,
            "CLASS zcl_flight_report DEFINITION PUBLIC FINAL CREATE PUBLIC"
        );
        assert_eq!(
            tags.definitions[4].signature,
            "METHODS constructor IMPORTING iv_carrier TYPE s_carr_id"
        );
        assert_eq!(
            tags.definitions[5].signature,
            "METHODS get_flights RETURNING VALUE(rt_flights) TYPE tt_flights"
        );
        // References are lowercased and leave out comments and the file's own names.
        assert!(tags.references.contains(&"zif_report".to_string()));
        assert!(tags.references.contains(&"spfli".to_string()));
        assert!(!tags.references.iter().any(|word| word == "flights"));
        assert!(
            !tags
                .references
                .iter()
                .any(|word| word == "zcl_flight_report")
        );
    }

    #[test]
    fn programs_forms_functions_and_interfaces_are_listed() {
        let source = "REPORT zflights.\nCLASS lcl_app DEFINITION DEFERRED.\nINTERFACE /abc/if_reader PUBLIC.\n  METHODS read.\nENDINTERFACE.\nFORM show_flights USING it_flights TYPE ANY TABLE.\n  WRITE 'done.'.\nENDFORM.\nFUNCTION z_get_flights.\nENDFUNCTION.\n";
        assert_eq!(
            names(&extract(source)),
            [
                ("module", "zflights", 1, 1),
                ("interface", "/abc/if_reader", 3, 5),
                ("method", "read", 4, 4),
                ("function", "show_flights", 6, 8),
                ("function", "z_get_flights", 9, 10),
            ]
        );
    }

    #[test]
    fn only_abap_files_are_recognized() {
        assert!(is_abap(Path::new("src/zcl_flight_report.clas.abap")));
        assert!(is_abap(Path::new("ZREPORT.PROG.ABAP")));
        assert!(!is_abap(Path::new("src/zcl_flight_report.clas.xml")));
    }
}
