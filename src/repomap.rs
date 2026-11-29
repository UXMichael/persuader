use anyhow::Result;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    pub file: PathBuf,
    pub line: usize,
}

#[derive(Debug, Default, Clone)]
pub struct RepoMap {
    pub tags: Vec<Tag>,
    pub ranks: HashMap<PathBuf, f64>,
}

impl RepoMap {
    pub fn build(root: &Path, files: &[PathBuf]) -> Result<Self> {
        let definition = Regex::new(
            r"(?m)^\s*(?:pub\s+)?(?:async\s+)?(?:fn|struct|enum|trait|type|const|static|def|class|function|interface|export\s+function)\s+([A-Za-z_$][\w$]*)",
        )?;
        let reference = Regex::new(r"\b[A-Z][A-Za-z0-9_]{2,}\b")?;
        let mut tags = Vec::new();
        let mut symbols: HashMap<PathBuf, HashSet<String>> = HashMap::new();
        let mut references: HashMap<PathBuf, HashSet<String>> = HashMap::new();
        for file in files {
            let path = if file.is_absolute() {
                file.clone()
            } else {
                root.join(file)
            };
            let Ok(source) = fs::read_to_string(&path) else {
                continue;
            };
            let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            for captures in definition.captures_iter(&source) {
                if let Some(name) = captures.get(1) {
                    let line = source[..name.start()]
                        .bytes()
                        .filter(|byte| *byte == b'\n')
                        .count()
                        + 1;
                    tags.push(Tag {
                        name: name.as_str().to_string(),
                        file: relative.clone(),
                        line,
                    });
                    symbols
                        .entry(relative.clone())
                        .or_default()
                        .insert(name.as_str().to_string());
                }
            }
            references
                .entry(relative)
                .or_default()
                .extend(reference.find_iter(&source).map(|m| m.as_str().to_string()));
        }
        let paths: Vec<PathBuf> = symbols.keys().cloned().collect();
        let mut ranks: HashMap<PathBuf, f64> = paths.iter().map(|p| (p.clone(), 1.0)).collect();
        for _ in 0..20 {
            let mut next: HashMap<PathBuf, f64> = paths.iter().map(|p| (p.clone(), 0.15)).collect();
            for source in &paths {
                let outgoing: Vec<_> = paths
                    .iter()
                    .filter(|target| {
                        *target != source
                            && references.get(source).is_some_and(|refs| {
                                symbols
                                    .get(*target)
                                    .is_some_and(|defs| defs.iter().any(|name| refs.contains(name)))
                            })
                    })
                    .collect();
                if outgoing.is_empty() {
                    continue;
                }
                let contribution =
                    ranks.get(source).copied().unwrap_or_default() * 0.85 / outgoing.len() as f64;
                for target in outgoing {
                    *next.entry(target.clone()).or_default() += contribution;
                }
            }
            ranks = next;
        }
        Ok(Self { tags, ranks })
    }

    pub fn render(&self, token_budget: usize) -> String {
        let mut by_file: HashMap<&PathBuf, Vec<&Tag>> = HashMap::new();
        for tag in &self.tags {
            by_file.entry(&tag.file).or_default().push(tag);
        }
        let mut files: Vec<_> = by_file.keys().copied().collect();
        files.sort_by(|a, b| {
            self.ranks
                .get(*b)
                .unwrap_or(&0.0)
                .total_cmp(self.ranks.get(*a).unwrap_or(&0.0))
        });
        let mut rendered = String::new();
        for file in files {
            let entry = format!(
                "{}: {}\n",
                file.display(),
                by_file[file]
                    .iter()
                    .map(|tag| format!("{}:{}", tag.name, tag.line))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            if crate::utils::estimate_tokens(&rendered) + crate::utils::estimate_tokens(&entry)
                > token_budget
            {
                break;
            }
            rendered.push_str(&entry);
        }
        rendered
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn extracts_and_ranks_definition_tags() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("a.rs"),
            "pub struct Widget;\npub fn make() { Widget; }",
        )
        .unwrap();
        fs::write(temp.path().join("b.rs"), "pub fn use_it() { Widget; }").unwrap();
        let map = RepoMap::build(temp.path(), &["a.rs".into(), "b.rs".into()]).unwrap();
        assert!(map.tags.iter().any(|tag| tag.name == "Widget"));
        assert!(!map.render(100).is_empty());
    }
}
