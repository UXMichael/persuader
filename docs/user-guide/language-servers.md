# Language servers

persuader uses the language servers installed on your machine to check every edit. After the model's
edits are written, the server of each changed file analyses them, and errors that the edit
introduced — compared with a snapshot taken just before the edit — are sent back to the model, which
fixes them in a reflection (up to `max-reflections` times). Errors that already existed do not
trigger a fix. This helps local models in particular, which often produce code that does not
compile.

## LSP tools

The same servers back built-in tools the model can call without approval (they only read code):

| Tool | What it returns |
|------|-----------------|
| `lsp_diagnostics` | errors and warnings of a file |
| `lsp_definition` | where a symbol is defined |
| `lsp_references` | all references to a symbol |
| `lsp_hover` | type, signature and documentation of a symbol |
| `lsp_document_symbols` | outline of a file |
| `lsp_workspace_symbols` | symbols in the project by name |

Positions are given as file, line and symbol name (columns are optional), because models count
columns unreliably.

## Which servers are used

A server starts the first time a file of its language is edited or queried, once per project root
(the outermost directory with a root marker such as `Cargo.toml` or `tsconfig.json`), and only if
its executable is found on `PATH` (or in the project's `node_modules/.bin`). persuader tells you
once per language when no server is installed. `/lsp` shows which servers are installed and running.

| Language | Server (first one found is used) |
|----------|----------------------------------|
| Rust | `rust-analyzer` |
| TypeScript/JavaScript | `typescript-language-server --stdio`, `vtsls`, TypeScript 7: `tsgo --lsp` / `tsc --lsp` |
| ABAP | abaplint (found automatically from VS Code installations) |
| Python | `pyright-langserver`, `basedpyright-langserver`, `pylsp` |
| Go | `gopls` |
| C/C++ | `clangd` |
| Java, Kotlin, C# | `jdtls`, `kotlin-language-server`, `csharp-ls` |
| PHP, Ruby, Lua | `intelephense` / `phpactor`, `ruby-lsp` / `solargraph`, `lua-language-server` |
| SAP CAP (CDS) | `cds-lsp` |
| Others | Bash, Zig, Swift, Haskell, Elixir, Dart, Scala, OCaml, Svelte, YAML, JSON, CSS, HTML, Terraform, TOML, Dockerfile |

## Settings

- `"lsp": false` (or `--lsp false`) turns the language servers off.
- `"lsp-timeout": 30` is how long persuader waits for a server to start and finish checking an
  edit. If it takes longer — for example the first `cargo check` of a large project — the edit is
  not checked and you get a notice; raise the value for large projects.
- `lsp_servers.<name>` changes a built-in server or adds one. An entry named like a built-in server
  only changes the keys it sets; `"enabled": false` turns a server off:

```jsonc
{
    "lsp_servers": {
        "rust": {
            // answers workspace/configuration
            "settings": { "rust-analyzer": { "check": { "command": "clippy" } } },
        },
        "python": { "enabled": false },
        "mylang": {                     // a new server
            "command": "mylang-ls",
            "args": ["--stdio"],
            "extensions": ["my"],
            "root_markers": ["mylang.json"],
            "language_id": "mylang",    // default: derived from the extension
            "initialization_options": {},
            "env": {},
        },
    },
}
```

In ACP mode the editor has its own language servers, but the model cannot see them; persuader starts
its own so that edits are checked there too. Dry runs (`--dry-run`) are not checked.