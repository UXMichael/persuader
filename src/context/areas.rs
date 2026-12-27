//! Knowledge areas: the subfolders of the documents directories (`.persuader/docs/sap/`,
//! `docs/sales/`), by which an agent finds only the documents that belong to its work.
//!
//! A team agent and an agent profile name theirs in the config key `knowledge`. An area has one name
//! in the project and the global documents and holds what both have there. A document next to the
//! folders belongs to no area, so only an agent without `knowledge` finds it.
//!
//! Areas keep a search on topic. They protect nothing: the files stay readable as before.

use anyhow::{Result, bail};
use serde_json::Value;

/// Characters that no file name on Windows can have, and those that separate folders.
const FORBIDDEN: &[char] = &['/', '\\', '<', '>', ':', '"', '|', '?', '*'];

/// The documents that a search covers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Areas {
    /// All, also those in no area.
    #[default]
    All,
    /// Those in these areas; none for an empty list.
    Only(Vec<String>),
}

impl Areas {
    pub fn none() -> Self {
        Areas::Only(Vec::new())
    }

    /// Checks `names`, which the config has at `key`.
    pub fn new(names: Vec<String>, key: &str) -> Result<Self> {
        for name in &names {
            check_area(name, key)?;
        }
        Ok(Areas::Only(names))
    }

    /// The config key `knowledge`; everything when it is not set.
    pub fn parse(value: Option<&Value>, key: &str) -> Result<Self> {
        let names = match value {
            None | Some(Value::Null) => return Ok(Areas::All),
            Some(Value::Array(names)) => names,
            Some(_) => bail!("`{key}` must be a list of knowledge areas"),
        };
        let names: Option<Vec<String>> = names
            .iter()
            .map(|name| name.as_str().map(str::to_string))
            .collect();
        match names {
            Some(names) => Self::new(names, key),
            None => bail!("`{key}` must be a list of names"),
        }
    }

    /// The names; `None` when everything is searched.
    pub fn names(&self) -> Option<&[String]> {
        match self {
            Areas::All => None,
            Areas::Only(names) => Some(names),
        }
    }

    /// Whether they cover `document`, a path relative to its documents directory.
    pub fn cover(&self, document: &str) -> bool {
        match self {
            Areas::All => true,
            Areas::Only(names) => {
                area_of(document).is_some_and(|area| names.iter().any(|name| same(name, area)))
            }
        }
    }

    /// What both cover.
    pub fn and(&self, other: &Self) -> Self {
        match (self, other) {
            (Areas::All, areas) | (areas, Areas::All) => areas.clone(),
            (Areas::Only(first), Areas::Only(second)) => {
                let both = |name: &&String| second.iter().any(|other| same(name, other));
                Areas::Only(first.iter().filter(both).cloned().collect())
            }
        }
    }
}

/// Names are the same regardless of case, as folders are on Windows and macOS.
fn same(first: &str, second: &str) -> bool {
    first.to_lowercase() == second.to_lowercase()
}

/// The area of `document`, a path relative to its documents directory with `/` separators.
pub fn area_of(document: &str) -> Option<&str> {
    document.split_once('/').map(|(area, _)| area)
}

/// The areas that `documents` are in, each once with its number of documents.
pub fn overview<'a>(documents: impl Iterator<Item = &'a str>) -> Vec<(String, usize)> {
    let mut areas: Vec<(String, usize)> = Vec::new();
    for area in documents.filter_map(area_of) {
        match areas.iter_mut().find(|(name, _)| same(name, area)) {
            Some((_, count)) => *count += 1,
            None => areas.push((area.to_string(), 1)),
        }
    }
    areas.sort_by_key(|(name, _)| name.to_lowercase());
    areas
}

/// Checks the name of an area, which is that of its folder on every platform. `key` tells where
/// it comes from.
pub fn check_area(name: &str, key: &str) -> Result<()> {
    let edge = |c: char| c == '.' || c.is_whitespace();
    if name.is_empty() || name.starts_with(edge) || name.ends_with(edge) {
        bail!(
            "`{key}`: `{name}` is no knowledge area; it must not be empty or begin or end with a dot or a space"
        );
    }
    if name.contains(|c: char| FORBIDDEN.contains(&c) || c.is_control()) {
        bail!("`{key}`: `{name}` is no knowledge area; name a subfolder of docs/ without a path");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn only(names: &[&str]) -> Areas {
        Areas::Only(names.iter().map(|name| name.to_string()).collect())
    }

    #[test]
    fn areas_cover_their_folder_and_nothing_next_to_it() {
        let areas = only(&["SAP", "Vertrieb"]);
        assert!(areas.cover("sap/tables.md"));
        assert!(areas.cover("vertrieb/2026/plan.pdf"));
        assert!(!areas.cover("sap.md"));
        assert!(!areas.cover("sap-old/tables.md"));
        assert!(!areas.cover("other/sap/tables.md"));
        assert!(Areas::All.cover("sap.md"));
        assert!(!Areas::none().cover("sap/tables.md"));

        assert_eq!(areas.and(&Areas::All), areas);
        assert_eq!(Areas::All.and(&areas), areas);
        assert_eq!(areas.and(&only(&["sap", "legal"])), only(&["SAP"]));
        assert_eq!(areas.and(&only(&["legal"])), Areas::none());
    }

    #[test]
    fn the_overview_counts_the_documents_of_each_area() {
        let documents = ["readme.md", "sap/a.md", "SAP/sub/b.md", "Legal/c.md"];
        let areas = overview(documents.into_iter());
        assert_eq!(areas, [("Legal".to_string(), 1), ("sap".to_string(), 2)]);
    }

    #[test]
    fn names_are_checked() {
        let parse = |value: Value| Areas::parse(Some(&value), "knowledge");
        assert_eq!(Areas::parse(None, "knowledge").unwrap(), Areas::All);
        assert_eq!(parse(Value::Null).unwrap(), Areas::All);
        assert_eq!(parse(json!([])).unwrap(), Areas::none());
        assert_eq!(
            parse(json!(["Öl & Gas", "v1.2"])).unwrap(),
            only(&["Öl & Gas", "v1.2"])
        );
        for wrong in [
            json!("sap"),
            json!([1]),
            json!([""]),
            json!([".."]),
            json!([".git"]),
            json!(["sap/abap"]),
            json!(["sap\\abap"]),
            json!(["C:"]),
            json!(["sap "]),
        ] {
            let error = format!("{:#}", parse(wrong.clone()).unwrap_err());
            assert!(error.contains("`knowledge`"), "{wrong}: {error}");
        }
    }
}
