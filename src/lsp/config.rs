//! Which language server handles which files: the built-in server list, the
//! `[lsp_servers]` config table and the lookup of the server executables.
//!
//! A server is only used when its executable is found, so the list can be
//! long: languages without an installed server simply get no diagnostics.

use anyhow::{Result, anyhow};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Finds a server outside of `PATH`: the program and its arguments.
pub type Discover = fn() -> Option<(PathBuf, Vec<String>)>;

/// One language server and the files it handles.
#[derive(Clone, Debug)]
pub struct ServerSpec {
    /// Name used in `[lsp_servers.<name>]` and in messages.
    pub name: String,
    /// Commands tried in order; the first installed one that starts is used.
    pub commands: Vec<(String, Vec<String>)>,
    /// File extensions without the dot, lower case.
    pub extensions: Vec<String>,
    /// Exact file names (e.g. `Dockerfile`).
    pub file_names: Vec<String>,
    /// LSP language id; derived from the file extension when `None`.
    pub language_id: Option<String>,
    /// Files or directories that mark a project root.
    pub root_markers: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Sent as `initializationOptions`.
    pub initialization_options: Option<Value>,
    /// Answers to `workspace/configuration` requests, by section.
    pub settings: Option<Value>,
    /// Looks for a server that is not on `PATH` (e.g. inside an editor extension).
    pub discover: Option<Discover>,
}

impl ServerSpec {
    fn new(
        name: &str,
        commands: &[(&str, &[&str])],
        extensions: &[&str],
        markers: &[&str],
    ) -> Self {
        Self {
            name: name.to_string(),
            commands: commands
                .iter()
                .map(|(command, args)| {
                    (
                        command.to_string(),
                        args.iter().map(|arg| arg.to_string()).collect(),
                    )
                })
                .collect(),
            extensions: extensions.iter().map(|ext| ext.to_string()).collect(),
            file_names: Vec::new(),
            language_id: None,
            root_markers: markers.iter().map(|marker| marker.to_string()).collect(),
            env: Vec::new(),
            initialization_options: None,
            settings: None,
            discover: None,
        }
    }

    /// Whether this server handles `path`.
    pub fn matches(&self, path: &Path) -> bool {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default();
        if self.file_names.iter().any(|file| *file == name) {
            return true;
        }
        let Some(ext) = path.extension() else {
            return false;
        };
        let ext = ext.to_string_lossy().to_ascii_lowercase();
        self.extensions.contains(&ext)
    }

    /// The LSP language id for `path`.
    pub fn language_id_for(&self, path: &Path) -> String {
        if let Some(id) = &self.language_id {
            return id.clone();
        }
        let ext = path
            .extension()
            .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        language_id_for_extension(&ext)
            .map(str::to_string)
            .unwrap_or_else(|| {
                if ext.is_empty() {
                    self.name.clone()
                } else {
                    ext
                }
            })
    }

    /// The installed commands, in order: those on `PATH` or in the
    /// project's `node_modules/.bin`, then the one found by `discover`.
    pub fn resolve(&self, root: &Path) -> Vec<(PathBuf, Vec<String>)> {
        let mut found: Vec<(PathBuf, Vec<String>)> = self
            .commands
            .iter()
            .filter_map(|(command, args)| {
                let program = find_executable(command).or_else(|| {
                    let bin = root.join("node_modules").join(".bin");
                    which::which_in(command, Some(&bin), root).ok()
                })?;
                Some((program, args.clone()))
            })
            .collect();
        found.extend(self.discover.and_then(|discover| discover()));
        found
    }

    /// The commands tried, for messages.
    pub fn command_names(&self) -> String {
        self.commands
            .iter()
            .map(|(command, _)| format!("`{command}`"))
            .collect::<Vec<_>>()
            .join(" or ")
    }
}

/// LSP language ids of common file extensions.
fn language_id_for_extension(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "abap" => "abap",
        "py" | "pyi" => "python",
        "go" => "go",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => "cpp",
        "java" => "java",
        "cs" => "csharp",
        "kt" | "kts" => "kotlin",
        "php" => "php",
        "rb" => "ruby",
        "lua" => "lua",
        "sh" | "bash" => "shellscript",
        "zig" => "zig",
        "swift" => "swift",
        "hs" => "haskell",
        "ex" | "exs" => "elixir",
        "dart" => "dart",
        "scala" | "sc" => "scala",
        "ml" | "mli" => "ocaml",
        "yaml" | "yml" => "yaml",
        "json" => "json",
        "jsonc" => "jsonc",
        "css" => "css",
        "scss" => "scss",
        "less" => "less",
        "html" | "htm" => "html",
        "svelte" => "svelte",
        "vue" => "vue",
        "cds" => "cds",
        "tf" => "terraform",
        "toml" => "toml",
        _ => return None,
    })
}

/// The built-in language servers, in lookup order.
pub fn builtin_servers() -> Vec<ServerSpec> {
    let mut servers = vec![
        ServerSpec::new("rust", &[("rust-analyzer", &[])], &["rs"], &["Cargo.toml"]),
        ServerSpec::new(
            "typescript",
            &[
                // Needs TypeScript up to 6 (tsserver) in the project or globally.
                ("typescript-language-server", &["--stdio"]),
                ("vtsls", &["--stdio"]),
                // TypeScript 7 (native) has the language server built in.
                ("tsgo", &["--lsp", "--stdio"]),
                ("tsc", &["--lsp", "--stdio"]),
            ],
            &["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts"],
            &["tsconfig.json", "jsconfig.json", "package.json"],
        ),
        {
            // abaplint has no standalone server package; its VS Code extension
            // ships one that is found automatically.
            let mut abap = ServerSpec::new(
                "abap",
                &[("abaplint-language-server", &["--stdio"])],
                &["abap"],
                &["abaplint.json", "abaplint.jsonc", ".abapgit.xml"],
            );
            abap.initialization_options = Some(serde_json::json!({
                "provideFsProxy": false,
                "enableSemanticHighlighting": false,
                "codeLens": {"messageTexts": false},
                "inlayHints": {"inferredTypes": false},
                "formatting": {"enable": false},
            }));
            abap.discover = Some(discover_abaplint);
            abap
        },
        ServerSpec::new(
            "python",
            &[
                ("pyright-langserver", &["--stdio"]),
                ("basedpyright-langserver", &["--stdio"]),
                ("pylsp", &[]),
            ],
            &["py", "pyi"],
            &[
                "pyproject.toml",
                "setup.py",
                "setup.cfg",
                "pyrightconfig.json",
            ],
        ),
        ServerSpec::new("go", &[("gopls", &[])], &["go"], &["go.work", "go.mod"]),
        ServerSpec::new(
            "c",
            &[("clangd", &[])],
            &["c", "h", "cc", "cpp", "cxx", "hpp", "hh", "hxx"],
            &["compile_commands.json", "CMakeLists.txt", ".clangd"],
        ),
        ServerSpec::new(
            "java",
            &[("jdtls", &[])],
            &["java"],
            &[
                "pom.xml",
                "build.gradle",
                "build.gradle.kts",
                "settings.gradle",
            ],
        ),
        ServerSpec::new("csharp", &[("csharp-ls", &[])], &["cs"], &[]),
        ServerSpec::new(
            "kotlin",
            &[("kotlin-language-server", &[])],
            &["kt", "kts"],
            &["settings.gradle.kts", "build.gradle.kts", "pom.xml"],
        ),
        ServerSpec::new(
            "php",
            &[
                ("intelephense", &["--stdio"]),
                ("phpactor", &["language-server"]),
            ],
            &["php"],
            &["composer.json"],
        ),
        ServerSpec::new(
            "ruby",
            &[("ruby-lsp", &[]), ("solargraph", &["stdio"])],
            &["rb"],
            &["Gemfile"],
        ),
        ServerSpec::new(
            "lua",
            &[("lua-language-server", &[])],
            &["lua"],
            &[".luarc.json"],
        ),
        ServerSpec::new(
            "bash",
            &[("bash-language-server", &["start"])],
            &["sh", "bash"],
            &[],
        ),
        ServerSpec::new("zig", &[("zls", &[])], &["zig"], &["build.zig"]),
        ServerSpec::new(
            "swift",
            &[("sourcekit-lsp", &[])],
            &["swift"],
            &["Package.swift"],
        ),
        ServerSpec::new(
            "haskell",
            &[("haskell-language-server-wrapper", &["--lsp"])],
            &["hs"],
            &["stack.yaml", "cabal.project"],
        ),
        ServerSpec::new(
            "elixir",
            &[("elixir-ls", &[])],
            &["ex", "exs"],
            &["mix.exs"],
        ),
        ServerSpec::new(
            "dart",
            &[("dart", &["language-server"])],
            &["dart"],
            &["pubspec.yaml"],
        ),
        ServerSpec::new(
            "scala",
            &[("metals", &[])],
            &["scala", "sc"],
            &["build.sbt"],
        ),
        ServerSpec::new(
            "ocaml",
            &[("ocamllsp", &[])],
            &["ml", "mli"],
            &["dune-project"],
        ),
        ServerSpec::new(
            "cds",
            &[("cds-lsp", &["--stdio"])],
            &["cds"],
            &["package.json"],
        ),
        ServerSpec::new(
            "svelte",
            &[("svelteserver", &["--stdio"])],
            &["svelte"],
            &["package.json"],
        ),
        ServerSpec::new(
            "yaml",
            &[("yaml-language-server", &["--stdio"])],
            &["yaml", "yml"],
            &[],
        ),
        ServerSpec::new(
            "json",
            &[("vscode-json-language-server", &["--stdio"])],
            &["json", "jsonc"],
            &[],
        ),
        ServerSpec::new(
            "css",
            &[("vscode-css-language-server", &["--stdio"])],
            &["css", "scss", "less"],
            &[],
        ),
        ServerSpec::new(
            "html",
            &[("vscode-html-language-server", &["--stdio"])],
            &["html", "htm"],
            &[],
        ),
        ServerSpec::new(
            "terraform",
            &[("terraform-ls", &["serve"])],
            &["tf"],
            &[".terraform"],
        ),
        ServerSpec::new("toml", &[("taplo", &["lsp", "stdio"])], &["toml"], &[]),
    ];
    let mut docker = ServerSpec::new(
        "dockerfile",
        &[("docker-langserver", &["--stdio"])],
        &["dockerfile"],
        &[],
    );
    docker.file_names = vec!["Dockerfile".to_string()];
    docker.language_id = Some("dockerfile".to_string());
    servers.push(docker);
    servers
}

/// Applies the `[lsp_servers]` table to the built-in servers. An entry named
/// like a built-in server changes only the keys it sets (`enabled = false`
/// removes the server); other entries add servers, which take precedence over
/// the built-in ones for their file extensions.
pub fn apply_config(mut servers: Vec<ServerSpec>, config: &Value) -> Result<Vec<ServerSpec>> {
    let Some(table) = config.as_object() else {
        return match config {
            Value::Null => Ok(servers),
            _ => Err(anyhow!("`lsp_servers` must be a table")),
        };
    };
    let mut added = Vec::new();
    for (name, entry) in table {
        let Some(entry) = entry.as_object() else {
            return Err(anyhow!("`lsp_servers.{name}` must be a table"));
        };
        let existing = servers.iter().position(|server| server.name == *name);
        if entry.get("enabled").and_then(Value::as_bool) == Some(false) {
            if let Some(index) = existing {
                servers.remove(index);
            }
            continue;
        }
        let mut spec = match existing {
            Some(index) => servers.remove(index),
            None => ServerSpec::new(name, &[], &[], &[]),
        };
        let strings = |key: &str| -> Result<Option<Vec<String>>> {
            match entry.get(key) {
                None => Ok(None),
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|item| {
                        item.as_str().map(str::to_string).ok_or_else(|| {
                            anyhow!("`lsp_servers.{name}.{key}` must be a list of strings")
                        })
                    })
                    .collect::<Result<Vec<_>>>()
                    .map(Some),
                Some(_) => Err(anyhow!(
                    "`lsp_servers.{name}.{key}` must be a list of strings"
                )),
            }
        };
        let args = strings("args")?;
        match entry.get("command") {
            Some(Value::String(command)) => {
                spec.commands = vec![(command.clone(), args.unwrap_or_default())];
                spec.discover = None;
            }
            Some(_) => return Err(anyhow!("`lsp_servers.{name}.command` must be a string")),
            None => {
                if let Some(args) = args {
                    for (_, candidate_args) in &mut spec.commands {
                        *candidate_args = args.clone();
                    }
                }
            }
        }
        if let Some(extensions) = strings("extensions")? {
            spec.extensions = extensions
                .into_iter()
                .map(|ext| ext.trim_start_matches('.').to_ascii_lowercase())
                .collect();
        }
        if let Some(file_names) = strings("file_names")? {
            spec.file_names = file_names;
        }
        if let Some(markers) = strings("root_markers")? {
            spec.root_markers = markers;
        }
        if let Some(id) = entry.get("language_id").and_then(Value::as_str) {
            spec.language_id = Some(id.to_string());
        }
        if let Some(env) = entry.get("env").and_then(Value::as_object) {
            spec.env = env
                .iter()
                .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
                .collect();
        }
        if let Some(options) = entry.get("initialization_options") {
            spec.initialization_options = Some(options.clone());
        }
        if let Some(settings) = entry.get("settings") {
            spec.settings = Some(settings.clone());
        }
        if spec.commands.is_empty() && spec.discover.is_none() {
            return Err(anyhow!("`lsp_servers.{name}` needs a `command`"));
        }
        if spec.extensions.is_empty() && spec.file_names.is_empty() {
            return Err(anyhow!("`lsp_servers.{name}` needs `extensions`"));
        }
        match existing {
            Some(index) => servers.insert(index, spec),
            None => added.push(spec),
        }
    }
    added.extend(servers);
    Ok(added)
}

/// Finds `command` on `PATH` (with `PATHEXT` on Windows), or checks it when
/// it is a path.
pub fn find_executable(command: &str) -> Option<PathBuf> {
    which::which(command).ok()
}

/// The language server of the abaplint VS Code extension
/// (`larshp.vscode-abaplint`), run with `node`.
fn discover_abaplint() -> Option<(PathBuf, Vec<String>)> {
    let home = crate::cli::config::home_dir()?;
    let node = find_executable("node")?;
    let server = [
        ".vscode/extensions",
        ".vscode-insiders/extensions",
        ".vscode-oss/extensions",
        ".cursor/extensions",
        ".windsurf/extensions",
    ]
    .iter()
    .filter_map(|dir| newest_extension(&home.join(dir), "larshp.vscode-abaplint-"))
    .map(|dir| dir.join("out-native").join("server.js"))
    .find(|server| server.is_file())?;
    Some((
        node,
        vec![server.to_string_lossy().into_owned(), "--stdio".to_string()],
    ))
}

/// The extension directory with the highest version below `dir`.
fn newest_extension(dir: &Path, prefix: &str) -> Option<PathBuf> {
    let version = |name: &str| -> Vec<u64> {
        name[prefix.len()..]
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|part| part.parse().ok())
            .collect()
    };
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with(prefix)
                .then(|| (version(&name), entry.path()))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn server<'a>(servers: &'a [ServerSpec], name: &str) -> &'a ServerSpec {
        servers.iter().find(|server| server.name == name).unwrap()
    }

    #[test]
    fn builtin_servers_cover_the_main_languages() {
        let servers = builtin_servers();
        let handles = |file: &str| {
            servers
                .iter()
                .find(|server| server.matches(Path::new(file)))
                .map(|server| server.name.as_str())
        };
        assert_eq!(handles("src/main.rs"), Some("rust"));
        assert_eq!(handles("web/App.TSX"), Some("typescript"));
        assert_eq!(handles("src/zcl_foo.clas.abap"), Some("abap"));
        assert_eq!(handles("Dockerfile"), Some("dockerfile"));
        assert_eq!(handles("README"), None);
        let ts = server(&servers, "typescript");
        assert_eq!(ts.language_id_for(Path::new("a.tsx")), "typescriptreact");
        assert_eq!(ts.language_id_for(Path::new("a.mjs")), "javascript");
        assert_eq!(
            server(&servers, "abap").language_id_for(Path::new("x.prog.abap")),
            "abap"
        );
    }

    #[test]
    fn config_changes_builtin_servers_and_adds_new_ones() {
        let config = json!({
            "rust": {"command": "/opt/ra", "settings": {"rust-analyzer": {"check": {"command": "clippy"}}}},
            "python": {"enabled": false},
            "typescript": {"args": ["--stdio", "--log-level", "4"]},
            "mylang": {"command": "my-ls", "args": ["serve"], "extensions": [".My"]},
        });
        let servers = apply_config(builtin_servers(), &config).unwrap();
        assert_eq!(servers[0].name, "mylang");
        assert!(servers[0].matches(Path::new("a.my")));
        assert_eq!(
            servers[0].commands,
            vec![("my-ls".into(), vec!["serve".into()])]
        );
        let rust = server(&servers, "rust");
        assert_eq!(rust.commands, vec![("/opt/ra".into(), vec![])]);
        assert_eq!(rust.extensions, vec!["rs".to_string()]);
        assert!(rust.settings.is_some());
        assert!(!servers.iter().any(|server| server.name == "python"));
        let ts = server(&servers, "typescript");
        assert!(ts.commands.iter().all(|(_, args)| args.len() == 3));
        assert_eq!(
            servers.len(),
            builtin_servers().len(),
            "one removed, one added"
        );
    }

    #[test]
    fn invalid_config_is_reported() {
        assert!(apply_config(builtin_servers(), &json!({"x": {"extensions": ["x"]}})).is_err());
        assert!(apply_config(builtin_servers(), &json!({"x": {"command": "x"}})).is_err());
        assert!(apply_config(builtin_servers(), &json!({"rust": {"args": "x"}})).is_err());
        assert!(apply_config(builtin_servers(), &json!(3)).is_err());
        assert_eq!(
            apply_config(builtin_servers(), &Value::Null).unwrap().len(),
            builtin_servers().len()
        );
    }

    #[test]
    fn newest_abaplint_extension_is_found_by_version() {
        let temp = tempfile::tempdir().unwrap();
        for name in [
            "larshp.vscode-abaplint-0.6.72",
            "larshp.vscode-abaplint-0.6.719",
            "other.ext-9.9.9",
        ] {
            std::fs::create_dir(temp.path().join(name)).unwrap();
        }
        let newest = newest_extension(temp.path(), "larshp.vscode-abaplint-").unwrap();
        assert!(newest.ends_with("larshp.vscode-abaplint-0.6.719"));
    }
}
