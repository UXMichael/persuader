# AGENTS.md
This file provides guidance to various AI agents when working with code in this repository.

# Persuader

`persuader` is a Rust port of [aider](https://github.com/aider-AI/aider): a terminal AI pair
programmer. It chats with an LLM, applies code edits, and (inside a git repo) auto-commits each
change. It also runs MCP tools, including an integrated SAP ADT server and the hosted Tableau MCP.

- Cargo package `Persuader` (capital P), binary `persuader`, edition 2024 (Rust 1.89+).
- Workspace: root crate (binary only, **no lib target**) plus the `tableau` crate in
  `src/mcp/tableau/` (its own Cargo package, not a module of the root crate).
- LLM calls go through adk-rust (`adk-core`, `adk-model` `=3.1.0`); MCP through `rmcp`, pinned to `=3.17.1` in **both** crates.
  Bump the pin in both `Cargo.toml` files together.
- The desktop app is a repository of its own, [persuader-workbench](https://github.com/UXMichael/persuader-workbench). It
  includes this one as a Git submodule and uses the crates in `crates/`, the config schema and
  `persuader --acp`. No graphical interface here.
- Supported LLM providers live in `crates/persuader-models/src/providers.json`. Check it before claiming a provider is (un)supported.

## Commands

```sh
cargo build                      # debug build -> target/debug/persuader(.exe)
cargo test                       # unit tests (~140); live tests are #[ignore]d
cargo test editblock             # filter by name
cargo test -p tableau            # tableau crate only
cargo clippy                     # lint (cargo clippy -- -D warnings for CI-style)
cargo fmt                        # format (see tableau caveat below)
cargo run -- -m "say hi" --dry-run true --no-git true   # one-shot smoke test
cargo live-test                  # alias in .cargo/config.toml; live tests, see below
```

- `cargo test --lib` and `cargo test --test <x>` do not apply (no lib, no `tests/` dir).
- `cargo live-test` runs `src/live_tests.rs` against the author's LAN servers (LM Studio,
  Lemonade, IntelliJ MCP) and the Claude Code CLI. It cannot run in CI or cloud containers.
  Overrides: `PERSUADER_LIVE_*` env vars.
- `src/mcp/tableau` is not `cargo fmt`-clean today. Format only touched files
  (`rustfmt --edition 2024 <files>`) and keep formatting-only churn out of feature commits.
- Before committing: `cargo build && cargo test`, plus clippy on touched files.

## Layout

```
crates/persuader-boards/  Kanban boards of the projects: lanes, rules, files
crates/persuader-config/  config files: paths, loading/merging, JSONC, comment-preserving edits
src/main.rs        startup: args/config, MCP connect, REPL loop, one-shot mode, --acp dispatch
src/acp/           ACP agent mode (--acp): JSON-RPC on stdio, sessions with their own Coder
src/cli/           args.rs (clap; every flag has a PERSUADER_* env var), config.rs
                   (merged config -> options), commands.rs (/slash), io.rs (rustyline), shell.rs,
                   approver.rs (tool-call approval)
src/coders/        Coder: chat/edit/reflect loop (mod.rs); edit formats editblock.rs, udiff.rs,
                   wholefile.rs; shell.rs
src/llm/           ChatMessage/ToolSpec types, backends (mod.rs), adk-rust backend, streaming (adk.rs); model
                   aliases + per-model settings (models.rs); LiteLLM metadata (model_info.rs);
                   claude_cli.rs: claude-cli/<model> provider outside adk-rust; ProviderBackend
src/context/       OffloadStore (large tool output to files), history summarization; memory.rs
                   (notes across sessions); embeddings.rs (fastembed, feature `embeddings`)
src/team/          team mode (--team): member Coders sharing the lead's tools/approver; team_ask
src/tools/         Toolbox = built-in tools + memory_write (approval) + MCP ToolExecutor (approval)
src/tools/builtin/ BuiltinTool trait (async); register new tools in builtin::all(); lsp.rs
src/lsp/           language servers: client.rs (JSON-RPC/stdio, fake server for tests), config.rs,
                   LspManager: lazy start per language+root, baseline/new_errors around each edit
src/mcp/           McpManager (stdio + streamable HTTP), [mcp_servers], tool naming `<server>__<tool>`
src/mcp/sap_adt/   integrated SAP ADT MCP server (rmcp server in-process over a duplex pipe)
src/mcp/tableau/   workspace crate `tableau`: hosted Tableau MCP, OAuth 2.1 via rmcp
src/repo/          GitRepo via gix; repo map with tree-sitter tags + PageRank; ABAP statement scanner
src/prompts.rs     prompt loading: prompts! list of built-ins, user override dirs; texts in src/prompts/*.txt
config/            persuader.conf.json (default user config) + persuader.conf.schema.json
```

## Conventions

- Errors: `anyhow::Result` with `.context(...)`. Avoid `unwrap()` outside tests.
- Async: tokio; tool executors use `async_trait`.
- Tests live next to the code in `#[cfg(test)] mod tests`; filesystem/git tests use `tempfile`.
  Add a test for every behavior change. Don't hit the network in unit tests.
- Comments and docs in English; module-level `//!` docs explain the why.
- Commits: Conventional Commits (`<type>: <description>`), imperative, ≤72 chars.

## Things to keep in sync

- **New CLI option:** `src/cli/args.rs` (with `env = "PERSUADER_..."`), `config_to_args` in
  `src/cli/config.rs`, `config/persuader.conf.json`, `config/persuader.conf.schema.json` and the
  options table in `README.md`. Schema tests fail on a missing entry.
- **Config precedence:** CLI > env vars > project `.persuader.conf.json` > user default config.
  The `llm` object is `LlmConfig` in `crates/persuader-models/src/config.rs`.
- **New model alias:** `src/llm/models.rs` + the model table in `README.md`.
- **New slash command:** `src/cli/commands.rs`, `/help` output, README command table.
- **New built-in tool:** implement `BuiltinTool` and list it in `all()`. Built-ins must be local,
  read-only and approval-free; anything else goes through `ToolApprover` as an external tool.
- **Prompts:** texts live only in `src/prompts/*.txt`; never inline prompt text in Rust code, or
  user overrides stop applying. A new prompt needs a `.txt` file plus a line in the `prompts!`
  list. Keep placeholders (`{fence[0]}`, `{final_reminders}`, ...) intact.

## Safety rules

- Never weaken tool-call approval: external (MCP) tools and `memory_write` must ask unless
  `--yes-always`/brave mode is on; suggested shell commands always ask, even with `--yes-always`.
- In ACP mode stdout belongs to the protocol: never `print!`/`println!` on ACP code paths; report
  through `Coder::observer` or stderr.
- Auto-commits must commit only paths persuader changed and preserve the user's other staged
  changes (covered by `repo::tests`).
- Never commit secrets. API keys come from env vars or `--api-key`; Tableau OAuth tokens live in
  `~/.persuader/tableau-oauth.json`. `.persuader.conf.json` (author's local LAN addresses) is not
  in the repo — no test may read it. `docs/oauth/client-metadata.json` is a live GitHub Pages
  deploy; only touch on request.

## More detail

- `CLAUDE.md` — fuller guidance, live-test server table, prompt-override directories, doc drift notes.
- `DEVELOP.md` — build/run/debug without installing, isolated-config testing (`PERSUADER_RUST_CONFIG_DIR`),
  pre-push hook recipe.