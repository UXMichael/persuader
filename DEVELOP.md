# Developing and Testing `persuader` Without Installing It

This document explains how to build, run, test, and debug the `persuader` binary (package `Persuader`, edition 2024)
directly from the source tree — no `cargo install`,
no system-wide binary. Everything below works with a plain `cargo` checkout.

## Prerequisites

- A recent stable Rust toolchain. The crate uses **edition 2024**, so you need **Rust 1.89 or newer** (see `README.md`).
  There is no `rust-toolchain.toml` pin.
- `cargo` (ships with the Rust toolchain).
- Git is optional but recommended: the tool auto-commits edits when run inside a
  git repository, and some tests exercise git behavior.
- For real LLM runs, an API key for your provider (see "Debugging" below).

## Building Without Installing

```sh
# Debug build (fast to compile, slower to run)
cargo build

# Release build (optimized)
cargo build --release
```

The binary lands in the target directory (note the `.exe` on Windows):

| Build   | Binary path                      |
|---------|----------------------------------|
| debug   | `target/debug/persuader(.exe)`   |
| release | `target/release/persuader(.exe)` |

You can execute the built binary directly, exactly like an installed one:

```sh
target/debug/persuader --help
target/release/persuader -m "hello" src/main.rs
```

There is also a `[profile.dist]` (inherits `release`, thin LTO, 1 codegen unit)
for distribution builds: `cargo build --profile dist`.

## Running the Tool During Development

`cargo run` builds (if needed) and runs the binary. Pass CLI arguments **after `--`**:

```sh
# Interactive session with files added to the chat
cargo run -- src/main.rs src/llm/mod.rs

# One-shot mode: send one message and exit (great for quick dev checks)
cargo run -- -m "add a --verbose flag" src/main.rs

# Verbose output, no git commits, auto-approve tool calls
cargo run -- -v true --no-git true -y true src/main.rs

# Release build for performance-sensitive testing
cargo run --release -- src/main.rs
```

Useful flags for development (all also settable via `PERSUADER_*` env vars):

- `-m, --message <TEXT>` — one-shot mode, then exit.
- `-v, --verbose true` — verbose logging.
- `--dry-run true` — show what would be done without applying.
- `--no-git true` — disable git integration.
- `-y, --yes-always true` — auto-approve tool calls.
- `--brave true` — brave mode: tool calls need no confirmation (toggle with `/brave`).
- `--init-config` — create the default config file and print its path.
- `--init-prompts` — write the built-in prompts to the user prompt directory for editing.
- `--prompts-dir <DIR>` — load custom prompt files from `DIR` (see "Editing Prompts").
- `--model <name>` — pick the model (default: `ollama/qwen2.5-coder:7b`).

## Desktop App

The app in `desktop/` (Tauri 2, React) runs the CLI as a separate process, `persuader --acp`. It uses
the `persuader` next to its own binary, else the one on the `PATH`. So build the CLI first, and again
after every change to it. What the app can do is described in `desktop/README.md`.

Prerequisites besides Rust: Node.js, [pnpm](https://pnpm.io) and the
[system packages of Tauri](https://tauri.app/start/prerequisites/) (on Windows the C++ Build Tools;
WebView2 is part of Windows 11).

```sh
cd desktop
pnpm install                # once, and after changes to package.json
pnpm tauri dev              # builds the CLI and the app and starts it; changes to desktop/src show at once
```

To try the app like a user, without the development server:

```sh
cargo build                 # the CLI: target/debug/persuader
cd desktop
pnpm tauri build --debug --no-bundle
../target/debug/persuader-desktop
```

(PowerShell: `..\target\debug\persuader-desktop.exe`.) A plain `cargo build -p persuader-desktop` is not
enough for this, that binary expects the development server.

In the app: **Open project** → choose a folder → **Chat** → **Start agent**. The model comes from
the config, the same as for the CLI (**Settings**, or `.persuader.conf.json`).

Checks:

```sh
cd desktop
pnpm typecheck && pnpm test       # frontend
pnpm build                        # needed once before the next line
cargo test -p persuader-desktop   # its Rust side
cd ../packages/glut
pnpm typecheck && pnpm test       # component library
```

### Installer

```sh
cd desktop
pnpm bundle
```

This builds the CLI and the app in release mode (several minutes the first time) and packs both. The
installer is in `target/release/bundle/`, on Windows `nsis/persuader desktop_<version>_x64-setup.exe`.
It installs for the current user, without administrator rights; the app is then in the start menu as
"persuader desktop" and is removed in the Windows settings under "Apps". It is not signed, so Windows
may warn about it.

## Unit Tests

All tests are `#[cfg(test)]` unit tests inside the binary crate and the library
`crates/persuader-config` (config files; `cargo test -p persuader-config` runs only
those). They live next to the code in `#[cfg(test)] mod tests`; larger ones have a file of
their own: `src/coders/tests.rs` (the `Coder` loop), `src/acp/tests.rs` (editors and the desktop
app) and `src/team/tests.rs`. The desktop app is not covered, see "Desktop App".
Some are async (`#[tokio::test]`); the dev-dependency `tempfile` backs the
filesystem-based tests.

```sh
# Run all tests
cargo test

# Run tests whose name matches a substring
cargo test editblock

# Run one exact test (module path + name)
cargo test coders::editblock::tests::parses_multiple_blocks_and_filenames -- --exact

# Show test stdout/stderr (e.g. for println! debugging)
cargo test -- --nocapture

# Run a single test with output
cargo test token_estimate_and_fences_are_stable -- --nocapture

# Release-mode tests (faster for slow tests, e.g. git-based ones)
cargo test --release
```

There is **no `tests/` integration-test directory** in this repository, so
`cargo test --test <name>` does not apply.

## Live Integration Tests (local LLMs and IntelliJ MCP)

`src/live_tests.rs` contains integration tests that talk to real servers and
therefore cannot run on GitHub. They are `#[ignore]`d in a plain `cargo test`.
For every model they check plain chat, tool use, **creating files**,
**editing files** and the **IntelliJ MCP tools**; one additional test calls the
MCP tools directly without an LLM.

| Server     | Default URL                       | Override                        |
|------------|-----------------------------------|---------------------------------|
| LM Studio  | `http://192.168.178.22:1234/v1`   | `PERSUADER_LIVE_LMSTUDIO_BASE`  |
| Lemonade   | `http://192.168.178.29:13305/v1`  | `PERSUADER_LIVE_LEMONADE_BASE`  |
| IntelliJ   | `http://127.0.0.1:64522/stream`   | `PERSUADER_LIVE_MCP_URL`        |

The IntelliJ tests read files of the project opened in the IDE; it defaults to
this repository and can be changed with `PERSUADER_LIVE_MCP_PROJECT`.
When the IDE offers its MCP server over stdio instead (`<ide>64.exe stdioMcpServer`),
set `PERSUADER_LIVE_MCP_COMMAND` to the launcher and, if needed,
`PERSUADER_LIVE_MCP_PORT` to the IDE's MCP port, for example (PowerShell):

```powershell
$env:PERSUADER_LIVE_MCP_COMMAND = "C:\Users\<you>\AppData\Local\Programs\RustRover\bin\rustrover64.exe"
$env:PERSUADER_LIVE_MCP_PORT = "64738"
cargo test live_intellij -- --ignored --nocapture --test-threads=1
```

The same scenarios also run through the Claude Code CLI (`claude_code_cli::live_*`,
model `claude-cli/sonnet`, override with `PERSUADER_LIVE_CLAUDE_CLI_MODEL`). They
use your Claude subscription and skip themselves when `claude` is not installed or
not signed in:

```sh
cargo test claude_code_cli -- --ignored --nocapture --test-threads=1
```

Run them manually:

```sh
# All live tests (alias from .cargo/config.toml)
cargo live-test

# Only one group, e.g. the file tests or the IntelliJ MCP tests
cargo test live_create_file -- --ignored --nocapture --test-threads=1
cargo test live_intellij -- --ignored --nocapture --test-threads=1
```

### Automatic run before `git push`

The repository does not ship a hook. To run the live tests before every push, create
`.git/hooks/pre-push` (make it executable on Linux/macOS):

```sh
#!/bin/sh
[ -n "$PERSUADER_SKIP_LIVE_TESTS" ] && exit 0
exec cargo live-test
```

Skip it for a single push with `git push --no-verify` or by setting
`PERSUADER_SKIP_LIVE_TESTS=1`.

## Editing Prompts

The prompts live in `src/prompts/*.txt` (few-shot examples in `src/prompts/examples/`). They are
compiled in with `include_str!` by the `prompts!` list in `src/prompts.rs`, so a change to a `.txt`
file only needs a rebuild. Users can override any of them at runtime (see "Custom prompts" in
`README.md`).

- **Change a prompt:** edit the `.txt` file. Keep its placeholders (`{fence[0]}`,
  `{final_reminders}`, `{shell_cmd_prompt}`, `{platform}`, ...): `src/prompts.rs` replaces them.
- **Add a prompt:** add the `.txt` file, add a line to the `prompts!` list in `src/prompts.rs` and
  use it with `NAME.text()`. Never keep a copy of a prompt text in Rust code, or user overrides
  will not apply to it.
- **Example files:** messages are separated by a line `<<< message >>>`, each starts with `[user]`
  or `[assistant]`. `builtin_examples_parse_into_alternating_messages` checks the built-in ones.
- `.gitattributes` keeps the prompt files on LF line endings, and the loader also converts CRLF, so
  a Windows checkout produces the same prompts.
- Try a change without rebuilding: put the file in a scratch directory and run with
  `--prompts-dir <dir> --verbose true`; the startup output lists every custom prompt in use.

## Linting and Formatting

```sh
# Check formatting without writing
cargo fmt --check

# Apply formatting
cargo fmt

# Lint (warnings as errors for CI-style checks)
cargo clippy
cargo clippy -- -D warnings
```

## Debugging

### Environment variables the tool reads

- **Config location:** `PERSUADER_RUST_CONFIG_DIR` overrides the default config
  directory (default file: `.persuader.conf.json`, a copy of `config/persuader.conf.json`; user prompt files
  go to `prompts/` in the same directory). Point it at a temp directory to
  test with an isolated config:

  ```sh
  PERSUADER_RUST_CONFIG_DIR=/tmp/persuader-dev target/debug/persuader --init-config
  ```

- **API keys** (checked by `src/main.rs` when a request fails without a key):
  `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `DEEPSEEK_API_KEY`, `GEMINI_API_KEY`,
  `GOOGLE_API_KEY`. Or pass `--api-key <KEY>` / `--api-base <URL>` directly.

- **CLI overrides:** nearly every flag has a `PERSUADER_*` environment variable (clap `env` feature), e.g.
  `PERSUADER_MODEL`, `PERSUADER_API_KEY`,
  `PERSUADER_API_BASE`, `PERSUADER_EDIT_FORMAT`, `PERSUADER_CHAT_MODE`,
  `PERSUADER_TIMEOUT`, `PERSUADER_MAX_TOOL_CALLS`, `PERSUADER_MCP`, `PERSUADER_PROMPTS_DIR`.

### Attaching a debugger

Debug builds are unoptimized, so they debug well:

```sh
cargo build
# Then attach with your debugger of choice, e.g.:
rust-gdb target/debug/persuader
rust-lldb target/debug/persuader
```

Or run under the debugger with arguments:

```sh
rust-gdb --args target/debug/persuader -m "hello" src/main.rs
```

### Debugging tests

```sh
cargo test -- --nocapture          # see test print output
cargo test <name> -- --nocapture   # single test with output
```

## Common Development Workflow

1. **Fast iteration loop:** edit code → `cargo build` → run `target/debug/persuader`
   (or `cargo run -- ...`). Debug builds compile quickly; use them for most work.
2. **Performance-sensitive testing** (e.g. repo map generation, large diffs):
   `cargo build --release` and run `target/release/persuader`.
3. **Before committing:** `cargo fmt --check && cargo clippy -- -D warnings && cargo test`.
4. **Stale build artifacts:** `cargo clean` (or `cargo clean -p Persuader`) to force
   a full rebuild.
5. **Isolated config testing:** set `PERSUADER_RUST_CONFIG_DIR` to a scratch
   directory so you never touch your real `.persuader.conf.json`.
6. **One-shot smoke tests** without a terminal session:
   `cargo run -- -m "say hi" --dry-run true --no-git true`.
