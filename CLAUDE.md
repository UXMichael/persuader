# CLAUDE.md

Guidance for Claude Code when working in this repository.

## What this is

`persuader` is a Rust port of [aider](https://github.com/aider-AI/aider): a terminal AI pair
programmer. The user adds files to a chat, the LLM answers with edits, persuader applies them and
(inside a git repo) auto-commits each change. Beyond aider it calls MCP tools (configured
`mcp_servers`, optionally with OAuth, plus the integrated SAP ADT server, opt-in),
runs as an ACP agent for editors, uses language servers, keeps memory notes across sessions, searches
code and documents semantically (RAG) and has a team mode with several agents, which also work off Kanban boards.

- Cargo package `Persuader` (capital P), binary `persuader`, edition 2024 (Rust 1.95+, required by LanceDB).
- The root crate is binary only (**no lib target**). Workspace members are the libraries
  `crates/persuader-boards` (Kanban boards), `crates/persuader-config` (config files), `crates/persuader-extensions` (extensions),
  `crates/persuader-knowledge` (vector database) and
  `crates/persuader-models` (model library).
- This repository is the agent and its command line, **without any graphical interface**. The desktop app and its
  component library Glut are in the repository [persuader-workbench](https://github.com/UXMichael/persuader-workbench). It
  includes this one as a Git submodule at a fixed commit and uses the crates in `crates/`, the config schema,
  `persuader --acp`, and in its tests some sources (`src/cli/commands.rs`, `src/acp/mod.rs`, `src/acp/options.rs`,
  `src/boards.rs`, `src/extensions.rs`, `src/lsp/config.rs`). Keep their public interfaces and paths in mind.
- LLM calls go through adk-rust (`adk-core` and `adk-model`, the same exact version here and in `crates/persuader-models`), MCP through `rmcp` pinned to `=3.17.1`.
- Supported LLM providers (the `<provider>/` prefix of a model id, default URLs, variables of the API keys) are listed
  in `crates/persuader-models/src/providers.json`, a list of persuader that was taken from liter-llm. Check it before claiming a
  provider is (un)supported. One without `base_url` needs an address from the config or a profile.
- Cargo features: `lancedb` (documents and memory notes in a database, crate `persuader-knowledge`; takes about 10 minutes to
  build from scratch, without it `src/context/rag.rs` and `memory.rs` keep them in memory; test both), `embeddings` (fastembed/ONNX Runtime for memory and code/document search; without
  it both rank by keywords), `wasm` (hooks that are WebAssembly components; without it their calls are blocked), `pdf` (PDF documents in the search) and `lang-*` (tree-sitter grammars
  for the repo map). All are on by default.
- The author develops on Windows (RustRover) and runs local models (LM Studio, Lemonade). Keep paths
  and shell handling cross-platform.

## Commands

```sh
cargo build                      # debug build -> target/debug/persuader(.exe)
cargo test                       # all unit tests of the CLI and the libraries (~270, live tests are #[ignore]d)
cargo test -p persuader-config   # only the config crate (seconds)
cargo test editblock             # filter by name
cargo clippy                     # lint
cargo fmt                        # format
cargo run -- -m "say hi" --dry-run true --no-git true   # one-shot smoke test
cargo live-test                  # live tests against local LLMs + IntelliJ MCP (alias in .cargo/config.toml)
```

- **Cloud container / restricted network:** the `embeddings` feature downloads the prebuilt ONNX
  Runtime from `cdn.pyke.io` at build time, which the proxy may block. Then use
  `cargo build --no-default-features` (same for `test`/`clippy`); code behind
  `#[cfg(feature = "embeddings")]` is not compiled there, so say so when you could not build it.
- `cargo test --lib` covers only the library crates; `cargo test --test <x>` does not apply (no
  `tests/` dir).
- `cargo live-test` also runs `live_lsp_*` (rust-analyzer, TypeScript, pyright; skipped when a server
  is not installed).
- `cargo live-test` needs the author's LAN servers (LM Studio `192.168.178.22:1234`, Lemonade
  `192.168.178.29:13305`, IntelliJ MCP `127.0.0.1:64522`). It cannot run in CI or a cloud container;
  don't expect it to pass there. Overrides: `PERSUADER_LIVE_*` env vars, see `src/live_tests.rs`.
- Don't add new clippy warnings, and keep formatting-only churn out of feature commits (separate
  `style:` commit if needed). Format only the files you touched (`rustfmt --edition 2024 <files>`).
- Before committing: `cargo build && cargo test`, plus `cargo clippy` on the files you touched.

## Layout

```
build.rs              linker arguments: 8 MB main stack on Windows, prebuilt ONNX Runtime on Apple Silicon
crates/persuader-boards/
                      Kanban boards: lib.rs (lanes, items and all rules: what the team takes, plans, hands
                      over), store.rs (files in `boards/` of the state dir, locks between processes)
crates/persuader-config/
                      config files without clap: lib.rs (paths, defaults, loading/merging,
                      embedded default config + schema), jsonc.rs (JSON with comments), edit.rs
                      (`update_file`: changes single values and keeps the user's comments), worktree.rs (linked Git
                      worktrees use config, notes and documents of the main checkout)
crates/persuader-extensions/
                      extensions as packages: lib.rs (manifest `extension.json`, the user's choice bound to a
                      fingerprint of all files), install.rs (from catalog, folder, Git, server; updates), catalog.rs and
                      catalog/ (those that come with persuader; list new files in catalog.rs)
crates/persuader-knowledge/
                      knowledge database on LanceDB: passages of files and their vectors, kept in step with the
                      files, usable by several processes; `Collection::sync` and `search` (vectors and words)
crates/persuader-models/
                      what CLI and app know about models: library.rs (`models.json`: provider profiles,
                      own models and prices, routing `<profile>/<model>`), info.rs (LiteLLM metadata
                      download/cache/lookup), alias.rs (model aliases),
                      target.rs (address and key of a model), list.rs (models a server offers), connect.rs (feature `connect`: the client),
                      config.rs (`LlmConfig`, the `llm` object), providers.rs + providers.json (all
                      providers), price.rs (what a request costs), usage.rs (log of all
                      requests and its overview)
src/main.rs           startup: args/config, MCP connect, REPL loop, one-shot mode, `--acp` dispatch
src/acp/              ACP agent mode (`--acp`/`-acp`): JSON-RPC on stdio (rpc.rs), sessions with
                      their own Coder, editor approval, `CoderObserver` updates; files.rs: extension
                      methods `_persuader/files/*` (files in the chat); undo.rs: `_persuader/undo/*`;
                      commands.rs: slash commands as ACP commands;
                      options.rs: mode, model and agent profile of a session as ACP config options;
                      knowledge.rs: `_persuader/memory/*`, `_persuader/docs/*`; `_persuader/team/get` is in mod.rs;
                      sessions.rs: stored sessions (`session/list`, `load`, `delete`);
                      tests in tests.rs
src/cli/              args.rs (clap, every flag has a PERSUADER_* env var), config.rs (merged
                      config -> options), commands.rs (/slash commands), io.rs (rustyline, output),
                      shell.rs (/run, suggested commands), approver.rs (tool-call approval), errors.rs,
                      spinner.rs ("thinking" indicator on stderr, hides <think> output),
                      console.rs (questions and output while several agents work),
                      banner.rs (ASCII logo of the interactive terminal),
                      config_schema_tests.rs (schema/default config/options stay in sync)
src/coders/           Coder: the chat/edit/reflect loop (mod.rs); edit formats editblock.rs (diff,
                      SEARCH/REPLACE), udiff.rs, wholefile.rs; shell.rs; undo.rs (steps of the
                      session for `/undo` and ACP); Coder tests in tests.rs
src/llm/              ChatMessage/ToolSpec types, backends, context-window errors (mod.rs); requests over
                      adk-rust, streaming (adk.rs); model aliases + per-model settings (models.rs); LiteLLM
                      metadata download/cache + server context probing (model_info.rs): a guessed window
                      (`WindowSource::Guess`) never refuses a request, `Coder::check_window` asks again;
                      usage.rs: tokens and costs per answer and session, log of all requests
                      (`usage/` in the state dir); send requests only through `Coder::metered`
                      connection.rs: startup check that the LLM is reachable
                      claude_cli.rs: `claude-cli/<model>` provider outside adk-rust (runs
                      `claude -p`, uses the user's Claude subscription); ProviderBackend routes
src/context/          OffloadStore: large tool output offloaded to files (mod.rs); trim.rs drops
                      <think> and old edit blocks before history.rs summarizes the history;
                      memory.rs: notes across sessions (.persuader/memory/, user memory/);
                      their vectors in LanceDB (`knowledge/` in the state dir)
                      embeddings.rs: fastembed model (feature `embeddings`, default on); unit tests use
                      a fake `Embedder`, never the model
                      keywords.rs: words of the query as a supplement to the meaning; `blend` joins both
                      scores for notes, documents and code
                      skills.rs: Claude's skills in persuader projects (`project_dirs`): index in the
                      system prompt, `skill` tool, `/<skill>`; never runs anything from a skill
                      areas.rs: knowledge areas (subfolders of docs/), which `knowledge` of a profile or team agent names
                      rag.rs: semantic search (minimal RAG) over code definitions, repo docs and
                      documents (.persuader/docs/, user docs/; `/docs`); per-turn excerpts and
                      repo map boost, `semantic_search` tool; documents in LanceDB (`knowledge/` in the
                      state dir), vectors of the repository in `rag/` there
src/team/             team mode (`--team`, config `team`): TeamConfig parsing, member Coders sharing
                      the lead's MCP tools/approver/hooks/observer, the `team_ask` tool (no approval);
                      members asked in one answer work at the same time (`TeamLink::ask`,
                      `parallel-agents`; what they share is in the module docs), voices.rs keeps their text apart;
                      own MCP servers per agent (one McpManager, `SharedTools` hides those of others) and own
                      documents (`RagIndex::for_agent`); overview.rs: the team as clients show it;
                      agent profiles with `subagent` as members when there is no team;
                      tests in tests.rs
src/tools/            Toolbox (toolbox.rs) = built-in tools (approval only where
                      `BuiltinTool::approval` asks) + memory_write (approval)
                      + team_ask (team mode, no approval) + external ToolExecutor (MCP, approval)
                      approvals.rs: the user's rules (config `approvals`), which come before the
                      approver; per file, because a project config may only make them stricter
                      hooks.rs: programs of extensions that check calls (`Toolbox::check`, before the
                      rules) and results (`filter_result`), and edits in replies (`checked_changes`)
                      wasm.rs: hooks that are WebAssembly components (Wasmtime 48 LTS: update to each 48.0.x),
                      interface in crates/persuader-extensions/wit/hook.wit
src/tools/builtin/    BuiltinTool trait (async); register new tools in builtin::all(): offload.rs
                      (read_offloaded_context), memory.rs (memory_read/memory_search), rag.rs
                      (semantic_search), skill.rs (skill), lsp.rs (lsp_* tools), files.rs (read_file,
                      find_files, search_text), edit.rs (edit_file, write_file: only
                      plan the change, `Coder::edit_with_tool` asks, writes and commits), command.rs (run_command), fetch.rs (fetch_url),
                      todo.rs (update_todos: steps shown to the user)
src/lsp/              language servers: client.rs (JSON-RPC/stdio, push+pull diagnostics, fake server
                      for tests), config.rs (built-in server list, [lsp_servers]), LspManager (mod.rs):
                      lazy start per language+root, baseline/new_errors around each edit;
                      uri.rs: path <-> file:// URI for Unix and Windows
src/mcp/              McpManager (stdio + streamable HTTP), [mcp_servers] parsing, tool naming
                      `<server>__<tool>`; project.rs (servers of Claude's `.mcp.json`, started only
                      after the user allowed the definition; choices in the state dir); sse.rs (legacy HTTP+SSE transport);
                      oauth.rs: OAuth 2.0/2.1 via rmcp for `mcp_servers` entries with `oauth`
                      (FileCredentialStore, loopback browser login, manual endpoints)
src/mcp/sap_adt/      integrated SAP ADT MCP server (rmcp server in-process over a duplex pipe):
                      client.rs (ADT HTTP: basic auth, CSRF, cookies, stateful locks), tools.rs
                      (tool schemas + implementations, ported from vscode_abap_remote_fs), xml.rs,
                      sql_syntax.md (ABAP SQL notes returned by the get_sql_syntax tool)
src/repo/             GitRepo via gix (mod.rs); repo map with tree-sitter tags + PageRank (map.rs),
                      ABAP via a statement scanner (map/abap.rs)
src/boards.rs         a team works on a Kanban board (`--board`, `/board next`): one work item per turn; its
                      tools are in src/tools/builtin/board.rs
src/folders.rs        folders the user has opened besides the project (`--add-dir`, ACP `additionalDirectories`):
                      `Coder::folders`; their files have absolute names, `Coder::repo_of` finds the repository
src/workspace.rs      files and commits shared by agents that work at the same time: who edits a file has
                      it until the change is committed
src/profiles.rs       agent profiles (config `profiles`, `agent-profile`): model, mode, prompt and rules on
                      top of `approvals`; the chat's profile is `Coder::profiles`, changed by `choose`
src/extensions.rs     what an allowed extension adds to a session (servers, skills, commands, profiles,
                      hooks) and how running sessions follow changes (`has_news`, `sync`), `/extensions`; its
                      prompts are read in main.rs
src/servers.rs        persuader-servers of the user (`/servers`) and the extensions they offer; the requests, sign-in and
                      tokens are in the crate `persuader-client` of the repository persuader-server (pinned Git dependency)
src/topics.rs         knowledge areas connected to a topic of a persuader-server (`/docs topics`, `sync`, `upload`);
                      the sync is `persuader_client::sync`, uploads only on a command of the user
src/prompts.rs        prompt loading: `prompts!` list of built-ins, user override dirs, examples parser
src/prompts/          built-in prompt texts (*.txt, compiled in with include_str!); examples/
src/utils.rs          small helpers (token estimate, fences, paths)
src/live_tests.rs     #[ignore]d integration tests against real servers
config/persuader.conf.json
                      default user config (copied on first run); key descriptions live only
                      in the schema, comments here are section headers and examples
config/persuader.conf.schema.json
                      JSON Schema 2020-12 of the config (descriptions for editors); kept in sync
                      with the options by src/cli/config_schema_tests.rs
.persuader.conf.json  the author's local project config (Lemonade + IntelliJ MCP); not in the repo,
                      so no test may read it
docs/oauth/           persuader's OAuth Client ID Metadata Document, served by GitHub Pages from /docs
dist-workspace.toml   cargo-dist release config (targets, installers, runners for ONNX Runtime)
.github/workflows/release.yml
                      generated by cargo-dist; the only workflow
DEVELOP.md            longer build/run/debug guide for humans
.cargo/config.toml    `live-test` alias
```

## CI and releases

- There is no CI job that runs `cargo build`/`cargo test`/`clippy`: pull requests only get the
  cargo-dist plan and CodeQL. Run the checks yourself before pushing.
- A release is a `chore: release X.Y.Z` commit that bumps `version` in `Cargo.toml` (and
  `Cargo.lock`), then a pushed `X.Y.Z` tag (no `v` prefix), which makes release.yml build the targets in
  `dist-workspace.toml` and publish a GitHub release. Pre-releases use `X.Y.Z-beta.N`.
- Don't hand-edit release.yml; change `dist-workspace.toml` and regenerate with `dist init`/`dist
  generate`. Release builds link the prebuilt ONNX Runtime (see build.rs and the comments in
  dist-workspace.toml); dropping a target or runner there can break the link step.

## Conventions

- Errors: `anyhow::Result` with `.context(...)`/`.with_context(...)`. Avoid `unwrap()` outside tests.
- Async: tokio. Tool executors use `async_trait`.
- Tests live next to the code in `#[cfg(test)] mod tests`; filesystem/git tests use `tempfile`.
  Add a test for every behavior change. Don't hit the network in unit tests (use fixtures, as the
  model-metadata test does).
- Comments and docs are in English. Module-level `//!` docs explain the why; keep them current.
- Commit messages: Conventional Commits, `<type>: <description>` (feat, fix, refactor, docs, test,
  chore, style, build, ci, perf), imperative, ≤72 chars, details as `-` bullets in the body.
  Older commits are prefixed `persuader: `; that prefix is no longer required.

## Things to keep in sync

- **New CLI option:** add it in `src/cli/args.rs` (with `env = "PERSUADER_..."`), make sure the
  matching top-level config key works through `config_to_args` in `src/cli/config.rs`, document it in
  `config/persuader.conf.json`, `config/persuader.conf.schema.json` (property with `description`)
  and the options table in `README.md`. The schema tests fail when an option has no schema entry.
  The desktop app shows it by itself once its submodule has moved.
- **Config checks at startup** (`TeamConfig::parse`, `parse_mcp_config`, `apply_config`, ...): what a
  JSON Schema can express goes into `config/persuader.conf.schema.json` (`pattern` with
  `patternErrorMessage`), so that editors and the settings
  of the app show the mistake at its field. Rules across keys belong into the app, too (`desktop/src/validation.ts` in
  persuader-workbench).
- **Integrated MCP servers** (`sap_adt`) have their own config sections; keys map to
  `--<section>` (`enabled`) and `--<section>-<key>` in `config_to_args`. Secrets such as
  `sap_adt.password` come only from the environment.
- **Writing config files:** only through `persuader_config::update_file`; never serialize a whole
  config back, that would drop the user's comments.
- **Config precedence:** CLI > env vars > project `.persuader.conf.json` (cwd beats git root, or
  `--config`) > user default config. The `llm` object is `LlmConfig` in
  `crates/persuader-models/src/config.rs`; a new key goes there and into the schema, a test compares both.
- **What a session reads from the project** (config, prompts, skills, notes, ...) comes from `Args::options_dir` or
  `Coder::options_dir`, not from the working directory: the team of a board has the options of the project, not of
  its worktree.
- **For the desktop app:** `models.json` never holds an API key, only the name of its environment variable. A
  changed description in the config schema, slash command, ACP mode, answer or extension of the catalog needs its
  German text in persuader-workbench when the submodule moves there; its tests show what is missing.
- **New model alias/settings:** `crates/persuader-models/src/alias.rs`, `src/llm/models.rs` and the model table in `README.md`.
- **New slash command:** `src/cli/commands.rs`: the handler and an entry in `COMMANDS` (`/help`,
  completion, ACP), and the README command table. Handlers in `run_command` also run in ACP mode;
  what needs a terminal goes into `handle_command` and is marked `terminal`.
- **New built-in tool:** implement `BuiltinTool` in `src/tools/builtin/` and list it in `all()`.
  A call that is not local, read-only and safe must return `Approval::Ask` or `Approval::Command`
  from `approval`, which goes through `ToolApprover`. A tool that acts on the project also gets an entry
  in `approvals.tools` of the schema.
- **Prompts:** the texts live only in `src/prompts/*.txt`. Use them via `prompts::NAME.text()`
  (returns the user's override or the built-in). A new prompt needs a `.txt` file plus a line in
  the `prompts!` list. Never inline prompt text in Rust code, or user overrides stop applying.
  Keep placeholders (`{fence[0]}`, `{final_reminders}`, ...) intact; README "Custom prompts" lists
  them. Override directories: user config `prompts/` < `.persuader/prompts/` (git root, cwd) <
  `--prompts-dir`.

## Safety rules for this codebase

- Never weaken tool-call approval: external (MCP) tools and `memory_write` must ask unless
  `--yes-always` or brave mode is on; the same goes for `fetch_url` and reading private files with
  `read_file`. Suggested shell commands and `run_command` always ask, even with `--yes-always` or in
  brave mode, and editors get no "Always allow" for them; only `allow_commands` patterns that the user
  wrote into their own config let `run_command` run without a question. Memory notes persist into every later session, so a write without approval
  would let injected text from tool results become a permanent instruction.
- Only the user opens folders besides the project (`src/folders.rs`): reading in them asks nobody, so a config
  file must never name one. The file tools stay inside of the open folders.
- Nothing in a project may loosen `approvals`: its config only tightens them, also in agent profiles and
  by naming one of the user's profiles (`src/profiles.rs`), and edits of files that
  steer the agent ask in spite of `always` (`steers` in `src/tools/builtin/edit.rs`).
- Servers of a project's `.mcp.json` start only after the user allowed their exact definition;
  neither `--yes-always`, brave mode nor anything inside the project may answer that question.
- An extension has no effect before the user has allowed exactly its files (fingerprint in
  `crates/persuader-extensions`); neither `--yes-always`, brave mode nor anything inside the project may
  answer that question. Allowing one approves no tool calls, and its profiles are never trusted.
- A team on a Kanban board works without the user watching, but by the same rules: its tools change only that
  board, everything else asks as in a chat. Only the user moves an item to Done.
- Hooks of extensions (`src/tools/hooks.rs`) can only stop or change a call: they run before the rules and the
  question. A hook that fails blocks, and its files are compared before every run. Every way to call a tool or
  to write an edit of the model must pass them, also in subagents. One that is a WebAssembly component
  (`src/tools/wasm.rs`) gets no files, network, programs or variables: users allow it on that promise. Released
  versions of `hook.wit` never change; a new one is offered beside them.
- Agents of a team run at the same time. Never edit a file or commit around `Coder::claim` and
  `Workspace::lock_repo`, and never wait (for a model, the user, another agent) while holding a lock.
- In ACP mode stdout belongs to the protocol: never `print!`/`println!` on code paths ACP uses;
  report through `Coder::observer` or stderr.
- Auto-commits must commit only the paths persuader changed and preserve the user's other staged
  changes (covered by `repo::tests::commits_only_requested_paths_and_preserves_other_staged_changes`).
- Never commit secrets. API keys come from env vars (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, ...) or
  `--api-key`. OAuth tokens of MCP servers live in `~/.persuader/mcp-oauth/`
  (`PERSUADER_STATE_DIR`), never in the repo.
- `.persuader.conf.json` contains the author's local LAN addresses and Windows paths on purpose; don't
  "fix" them unless asked.
- Changing `docs/oauth/client-metadata.json` changes persuader's live OAuth client (GitHub Pages).
  Only touch it on request.

## Known doc drift

- `AGENTS.md` describes components as "agents"; the actual modules are listed under Layout above.

Fix these when you are already editing the relevant section, otherwise leave them.
