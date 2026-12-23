//! Extensions that come with persuader, to be installed on request. They are part
//! of the program, so installing one needs no network; what an MCP server of
//! theirs downloads is pinned to a version.

use anyhow::Result;
use serde_json::Value;

use crate::{MANIFEST, Manifest};

/// Path and text of each file.
type Files = &'static [(&'static str, &'static str)];

macro_rules! entries {
    ($($name:literal: [$($file:literal),+ $(,)?]),+ $(,)?) => {
        &[$(($name, &[$(($file, include_str!(concat!("../catalog/", $name, "/", $file)))),+])),+]
    };
}

const CATALOG: &[(&str, Files)] = entries! {
    "code-review": ["extension.json", "commands/review.md"],
    "testing": ["extension.json", "commands/write-tests.md", "skills/test-design/SKILL.md"],
    "release-notes": ["extension.json", "commands/changelog.md", "commands/pr-description.md"],
    "playwright": ["extension.json"],
    "context7": ["extension.json"],
    "protected-paths": ["extension.json", "guard.js"],
    "redact-secrets": ["extension.json", "redact.js"],
};

/// The manifests of the catalog.
pub fn catalog() -> Vec<Manifest> {
    CATALOG
        .iter()
        .filter_map(|(_, files)| manifest(files).ok())
        .collect()
}

pub(crate) fn files(name: &str) -> Option<Files> {
    CATALOG
        .iter()
        .find(|(entry, _)| *entry == name)
        .map(|(_, files)| *files)
}

fn manifest(files: Files) -> Result<Manifest> {
    let text = files
        .iter()
        .find(|(path, _)| *path == MANIFEST)
        .map_or("", |(_, text)| *text);
    let value: Value = serde_json::from_str(text)?;
    Ok(Manifest::parse(value)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_is_complete() {
        for (name, files) in CATALOG {
            let manifest = manifest(files).unwrap();
            assert_eq!(manifest.name, *name);
            assert!(!manifest.description.is_empty() && !manifest.version.is_empty());
            // A file that is not listed above would be missing after the installation.
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog").join(name);
            let mut on_disk: Vec<String> = crate::files_of(&root)
                .unwrap()
                .into_iter()
                .map(|(relative, _)| relative)
                .collect();
            let mut listed: Vec<&str> = files.iter().map(|(path, _)| *path).collect();
            on_disk.sort();
            listed.sort();
            assert_eq!(on_disk, listed);
        }
        let entries = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/catalog")).unwrap();
        assert_eq!(entries.count(), CATALOG.len());
    }
}
