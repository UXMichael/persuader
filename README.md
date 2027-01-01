# persuader-Rust

A Rust port of [aider](https://github.com/aider-AI/Aider): AI pair programming in your terminal.

You chat with an LLM about the files you add to the session. The tool applies the edits the model
returns to your files and, when run inside a git repository, commits each change automatically so
you can review or undo it.

> Status: version 0.11.0. A working core, not full parity with upstream aider: there are no images,
> voice, web scraping or browser UI. On top of aider's chat-and-edit loop persuader adds MCP tools,
> language servers, memory, editor integration and a team mode.

What it does:

- **Chat and edit**: add files to the chat, the model answers with edits in one of several
  [edit formats](#edit-formats), persuader applies them and auto-commits each change in git.
- **Any model**: 300+ providers through [adk-rust](https://crates.io/crates/adk-rust), local servers
  (Ollama, LM Studio, llama.cpp, Lemonade, ...) and Claude through a
  [Claude subscription](#claude-subscription-without-an-api-key-claude-code-cli) without an API key.
- **Repository map**: a tree-sitter and PageRank summary of the code base, so the model finds
  relevant code without having every file in the chat.
- **Tools**: [MCP servers](#mcp-tools) (stdio, streamable HTTP, SSE), the built-in
  [SAP ADT](#sap-adt-abap-systems) server, and
  [language servers](#language-servers-lsp) that check every edit and answer code questions.
- **Claude Code projects**: [skills and `.mcp.json`](#claude-code-skills-and-mcpjson) of a project work in
  persuader, too.
- **Memory**: [notes across sessions](#memory), found by meaning with local embeddings.
- **Semantic search**: a [minimal RAG](#semantic-search-and-documents) over code, docs and your
  own documents (Markdown, text, PDF), project-wide or global.
- **Long sessions**: large tool output is offloaded to files and the chat history is trimmed and
  summarized before it outgrows the [context window](#model-metadata-and-context-window).
- **Team mode**: a [team lead coordinates several agents](#team-mode), each with its own role and
  model.
- **Editors**: runs as an [ACP agent](#editor-integration-acp) in JetBrains IDEs, Zed and VS Code.
- **Desktop app**: [persuader workbench](https://github.com/UXMichael/persuader-workbench), a repository of its own, is the graphical app. It
  contains persuader; this repository is the agent and its command line.

## Installing release builds

Release artifacts are built for Linux (x86_64 and ARM64), macOS (Apple Silicon), and 64-bit
Windows. The release workflow produces shell and PowerShell installers that install `persuader` under the user's
Cargo home, without requiring administrator permissions.

Requirements of the release builds: Linux needs glibc 2.38 and the libstdc++ of GCC 14 or newer
(Ubuntu 24.04, Debian 13, Fedora 40), Windows the
[Visual C++ Redistributable](https://aka.ms/vs/17/release/vc_redist.x64.exe), macOS 13.4. There is no release build for
Intel Macs, because `ort` has no prebuilt ONNX Runtime for them; build from source without the
`embeddings` feature there (see [Memory](#memory)).

Install the latest release with:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/UXMichael/persuader/releases/latest/download/Persuader-installer.sh | sh
```

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/UXMichael/persuader/releases/latest/download/Persuader-installer.ps1 | iex"
```

Archives for each platform are attached to every
[GitHub release](https://github.com/UXMichael/persuader/releases).

### Publishing a release

Releases are built by `.github/workflows/release.yml` ([dist](https://opensource.axo.dev/cargo-dist/)).
Bump `version` in `Cargo.toml`, merge, then push a matching tag:

```sh
git tag 0.8.0
git push origin 0.8.0
```

The workflow builds all platforms and creates the GitHub release itself. Do not create the release
in the GitHub UI first: the workflow then fails with "a release with the same tag name already
exists". A version with a suffix such as `0.8.1-beta.1` is published as a prerelease.

## Building

You need a recent stable Rust toolchain (Rust 1.95 or newer). Git is optional but
recommended.

```sh
cargo build --release
```

The binary is written to `target/release/persuader` (`persuader.exe` on Windows). You can also
install it into `~/.cargo/bin` (or `%USERPROFILE%\.cargo\bin` on Windows):

```sh
cargo install --path .
```

To run the tests:

```sh
cargo test
```

Integration tests against real servers (local LLMs, IntelliJ MCP, language servers and, with
`claude-cli/<model>`, the Claude Code CLI) are ignored by default; `cargo live-test` runs them. The
Claude Code CLI tests need a signed-in `claude` and skip themselves otherwise. See
[DEVELOP.md](DEVELOP.md#live-integration-tests-local-llms-and-intellij-mcp) for servers and overrides.

## Configuration files

Configuration files are JSON with comments (JSONC, as in VS Code): `//` and `/* */` comments and
trailing commas are allowed. The JSON Schema (draft 2020-12)
[`config/persuader.conf.schema.json`](config/persuader.conf.schema.json) describes every key; the
default config points to it with `"$schema"`, so VS Code and JetBrains IDEs show the descriptions,
complete keys and flag typos. On first run, `persuader` creates a default config (a copy of
[`config/persuader.conf.json`](config/persuader.conf.json)) in a user-writable directory:

| Platform | Default path                                                                                                                     |
|----------|----------------------------------------------------------------------------------------------------------------------------------|
| Linux    | `$XDG_CONFIG_HOME/persuader/.persuader.conf.json`, or `~/.config/persuader/.persuader.conf.json` when `XDG_CONFIG_HOME` is unset |
| macOS    | `~/Library/Application Support/persuader/.persuader.conf.json`                                                                   |
| Windows  | `%APPDATA%\persuader\.persuader.conf.json`                                                                                       |

The installed default can be edited without `sudo` or administrator access. `PERSUADER_RUST_CONFIG_DIR`
can override the config directory on any platform. To create the file before the first normal run,
use `persuader --init-config`; it prints the path and never overwrites an existing file.

Each project can provide `.persuader.conf.json` at its Git root or in the current directory. If both are
present, the current-directory file wins. `--config PATH` loads that project config instead of the
automatically discovered project files; the user default is still loaded underneath it. Objects are
merged key by key. The precedence is command-line options, environment variables, project config, then
user default config. Unsupported keys are ignored and are listed when verbose output is enabled.
TOML configs from earlier versions (`.persuader.conf.toml` in 0.5.3, `.persuader.toml` before) are
still read wherever no `.persuader.conf.json` exists, and `--config` accepts a `*.toml` file.
In a linked Git worktree (`git worktree add`) that does not have the project config, persuader uses the one
of the main checkout. The same goes for `.persuader/memory/`, `.persuader/docs/`, `.persuader/prompts/` and
`.persuader.model.metadata.json`, so notes that are not committed outlive the worktree.
Saving settings in the desktop app writes all values of such a file to a new `.persuader.conf.json`
next to it; the TOML file stays but is no longer read.

Top-level keys are named like the command-line options (`map-tokens` sets `--map-tokens`). The `llm`
object says where requests go: `model`, `api_key`, `base_url`, `model_hint`, `timeout_secs` (60),
`connect_timeout_secs` (10), `max_retries` (3), `load_env` (true), `max_response_bytes`,
`blocked_networks`, `temperature`, `max_tokens`, `headers` and
`providers`. A top-level `model` or `--model` takes precedence over `llm.model`; `--api-key`,
`--api-base` and `--timeout` take precedence over `api_key`, `base_url` and `timeout_secs`.

For example, a project can choose a local model and add files to the chat:

```jsonc
{
    "file": ["src/main.rs"],
    "read": ["README.md"],
    "llm": {
        "model": "openai/qwen3-coder-30b",
        "base_url": "http://localhost:1234/v1",
        "timeout_secs": 600,
    },
}
```

## Configuring an API key

LLM requests go through [adk-rust](https://crates.io/crates/adk-rust): Anthropic and Gemini in their own way, all other providers with the protocol of
OpenAI. persuader knows more than 300 of them (the [provider list](crates/persuader-models/src/providers.json) has their names, addresses and
environment variables). One without an address, such as `azure`, `vertex_ai` or `bedrock`, needs a `base_url` that speaks the protocol of
OpenAI. Set the environment variable for your provider:

```sh
# Linux / macOS
export ANTHROPIC_API_KEY=sk-ant-...
export OPENAI_API_KEY=sk-...
export DEEPSEEK_API_KEY=...
export GEMINI_API_KEY=...        # or GOOGLE_API_KEY
```

```powershell
# Windows PowerShell
$env:ANTHROPIC_API_KEY = "sk-ant-..."
```

You can also pass a key and a custom endpoint directly, for example to use an OpenAI-compatible server:

```sh
persuader --api-key <KEY> --api-base http://localhost:8000/v1 --model openai/my-model
```

If no key is found, the tool still starts. The error, with a hint about the missing key, appears when
the first request is sent.

### Claude subscription without an API key (Claude Code CLI)

With a Claude subscription (Pro, Max, ...) you can use Claude without an API key through the
[Claude Code CLI](https://code.claude.com/docs/en/setup): install it, run `claude` once and sign in
with `/login`, then choose a `claude-cli` model:

```sh
persuader --model claude-cli/sonnet     # or claude-cli/opus, claude-cli/haiku,
                                        # claude-cli/<full model name>, claude-cli (CLI default)
```

persuader then starts the unmodified `claude` binary (`claude -p`) for every request, so the usage
counts against your subscription limits, as Anthropic's terms require for third-party tools; it never
reads the subscription's login token itself. Claude Code serves only as the transport: its own tools,
MCP servers, slash commands and session files are switched off, it runs in the temp directory (no
project `CLAUDE.md`), and `ANTHROPIC_API_KEY` is removed from its environment so the subscription is
used. persuader's tools (MCP, LSP, memory) keep working and still ask for approval: the model writes
them as `<tool_call>` blocks that persuader runs. Each request starts a new `claude` process, which
adds a few seconds of startup time. The startup check reports a missing CLI or a missing sign-in.

## Quick start

Run the tool from the root of your project, ideally a git repository:

```sh
cd my-project
persuader src/main.rs src/lib.rs
```

The files you name on the command line are added to the chat. Then type a request:

```
persuader> add a --verbose flag and print the parsed config when it is set
```

The model's reply is streamed to the terminal. Its edits are applied to the files, and when git is
available and auto-commits are on, they are committed with a message written by the model.

### One-shot mode

Use `--message` (or `-m`) to send one request and exit. This is useful in scripts:

```sh
persuader -m "rename the function foo to bar" src/lib.rs
```

### Read-only context

Files passed with `--read` are shown to the model, but it may not edit them:

```sh
persuader --read docs/CONVENTIONS.md src/main.rs
```

### Several folders

Open other folders besides the project when you work on a library of your own or a design system at the
same time:

```sh
persuader --add-dir ../design-system --add-dir ../shared-library
```

- The agent finds, reads, searches and edits files there with the same tools and [approvals](#approvals) as
  in the project, and names them by their absolute path. The repository map and the semantic search
  cover them, too.
- Each folder keeps its own Git repository. An edit in several of them makes a commit in each, and `/undo`
  takes back all of them or none. `/diff` shows all repositories, `/commit` and `/git` only that of the project.
- The `AGENTS.md`, `CONVENTIONS.md` and `CLAUDE.md` of a folder are read for the work in it.
- Commands start in the project folder. Config, prompts, skills, MCP servers, extensions, notes and documents
  come from the project only.
- `add-dir` in a config file is ignored: reading files asks nobody, so no project may open folders by itself.

The [workbench](https://github.com/UXMichael/persuader-workbench) keeps the folders of each workspace. In ACP they are
`additionalDirectories`.

## Models

Choose a model with `--model`. The default is `ollama/qwen2.5-coder:7b`, a local model that needs no
API key: install [Ollama](https://ollama.com), run `ollama pull qwen2.5-coder:7b`, and persuader
reaches it at Ollama's default URL `http://localhost:11434`. Any model id with provider
prefix works (`<provider>/<model>`, provider names from the [provider list](crates/persuader-models/src/providers.json)), and these
aliases are built in:

| Alias                                       | Model                             |
|---------------------------------------------|-----------------------------------|
| `sonnet`                                    | `anthropic/claude-sonnet-4-6`     |
| `opus`                                      | `anthropic/claude-opus-4-7`       |
| `haiku`                                     | `anthropic/claude-haiku-4-5`      |
| `4o`, `gpt4o`                               | `gpt-4o`                          |
| `4o-mini`, `mini`                           | `gpt-4o-mini`                     |
| `4`, `4-turbo`, `3`, `35turbo`, `35-turbo`  | matching GPT-3.5 / GPT-4 model    |
| `4.1`, `4.1-mini`, `4.1-nano`               | matching GPT-4.1 model            |
| `o1`, `o1-mini`, `o3`, `o3-mini`, `o4-mini` | matching OpenAI reasoning model   |
| `deepseek`                                  | `deepseek/deepseek-chat`          |
| `r1`, `deepseek-r1`                         | `deepseek/deepseek-reasoner`      |
| `flash`                                     | `gemini/gemini-flash-latest`      |
| `flash-lite`                                | `gemini/gemini-2.5-flash-lite`    |
| `gemini-2.5-pro`                            | `gemini/gemini-2.5-pro`           |
| `gemini`, `gemini-3-pro-preview`            | `gemini/gemini-3-pro-preview`     |
| `gemini-exp`                                | `gemini/gemini-2.5-pro-exp-03-25` |
| `grok`, `grok3`                             | `xai/grok-3-beta`                 |
| `quasar`, `optimus`                         | corresponding OpenRouter model    |
| `claude-cli/sonnet`, `claude-cli/opus`, ... | Claude through the Claude Code CLI (subscription, no API key, see above) |

You can also give a full model name. Names that start with `claude-`, `deepseek-` or `gemini-` get
their provider prefix added automatically. Any `provider/model` name is passed through unchanged.

The built-in settings table supplies common models' edit format, editor model, repo-map use,
and prompt reminders. It is not the full upstream settings catalogue. For unrecognized names, the
edit format defaults to `whole`. The selected model also writes commit messages and summarizes long
chat histories; there is no separate weak model, so persuader needs only one model (and one server).

### Model library: provider profiles, own models and prices

`models.json` next to the user config holds what the terminal and the
[desktop app](https://github.com/UXMichael/persuader-workbench) share about models. The app's page "Models" edits it, or you do; it is
JSON with comments:

```jsonc
{
    "profiles": {
        "work": {
            "name": "OpenAI at work",
            "provider": "openai",
            "api_key_env": "WORK_OPENAI_KEY",
        },
        "box": { "provider": "openai", "base_url": "http://192.168.0.10:1234/v1" },
    },
    "models": {
        "box/qwen3-coder-30b": { "context_window": 65536, "input_price": 0, "output_price": 0 },
    },
}
```

- A profile is a provider with its own account or server. Its id is the prefix of its models:
  `--model work/gpt-5` or `/model box/qwen3-coder-30b`. So several accounts of one provider work next
  to each other, and `/model` changes between them. The id must not be the name of a provider.
- `api_key_env` names the environment variable with the API key; the key itself never belongs in this
  file. Without it the provider's usual variable is used, but not when the profile has a `base_url`, so
  that a key never goes to another server.
- `models` describes models that the metadata below does not know, or corrects it: `context_window` and
  `max_output_tokens` in tokens, `input_price` and `output_price` in USD per million tokens.

### Tokens and costs

After each answer persuader shows the tokens and the estimated costs of the answer and the session, the
[desktop app](https://github.com/UXMichael/persuader-workbench) below the answer and below the message field. Counted are all requests:
also commit messages, summaries of the history and the members of a team.

- The prices come from the model library, else from the model metadata below, including those for cached
  input and long requests, else from the price lists of the large providers in `adk-model`. A price in the library counts for every
  id of the same model on the same server: one entered for `box/qwen3-coder-30b` also applies to
  `openai/qwen3-coder-30b` if `base_url` in the config has the address of `box`. The provider's prices are not used for a server with its own `base_url` or
  `api-base`; enter the price of such a model in the library, or under its full name in a metadata
  file. The `claude-cli` models belong to your subscription and have no price.
- Costs are left out when no price is known. If it is missing for some requests, the text says so.
- When the server does not report tokens, they are estimated ("about"). Requests that fail or are
  cancelled are not counted.
- Every request is written down in `~/.persuader/usage/<year>-<month>.jsonl` (`PERSUADER_STATE_DIR`), one
  JSON object per line: time (UTC), project folder (for a Git worktree that of its main checkout), session,
  model, tokens and costs in USD, nothing of the conversation. The
  desktop app sums them up by day, model and project on the page *Usage*. The files stay on your computer; you can delete them at any time.

### Model metadata and context window

Like aider, persuader reads model metadata (context window, output limits, prices) from LiteLLM's
[`model_prices_and_context_window.json`](https://raw.githubusercontent.com/BerriAI/litellm/refs/heads/main/model_prices_and_context_window.json).
The file is downloaded once a day and cached in the `caches` folder next to the user config; when
offline, the cached copy (or a name-based estimate) is used. Download problems are shown with
`--verbose true`.

Models that LiteLLM does not know, such as local models behind llama.cpp, LM Studio or Ollama, can be
described in `.persuader.model.metadata.json`. The file is read from your home directory, the Git root
and the current directory (later files win), plus the file given with `--model-metadata-file` /
`PERSUADER_MODEL_METADATA_FILE`. Entries use the LiteLLM format and override or extend its values:

```json
{
  "openai/qwen/qwen3-coder-30b": {
    "max_input_tokens": 65536,
    "max_output_tokens": 8192,
    "input_cost_per_token": 0,
    "output_cost_per_token": 0,
    "litellm_provider": "openai",
    "mode": "chat"
  }
}
```

Lookups try the full name, the name without the provider prefix and the bare model name.

If the model provider reports its context window, that value takes precedence over the metadata. With
`--api-base` (and for `openrouter/` models) persuader asks the server at startup: llama.cpp `/props`
(`n_ctx`), Lemonade `/v1/health` (`ctx_size` of the loaded model), the OpenAI compatible `/v1/models` list
(`context_length`, vLLM `max_model_len`), LM Studio `/api/v0/models` (`loaded_context_length`) and Ollama
`/api/ps` / `/api/show` (`num_ctx`). `--verbose` shows which value is used.

A server that does not answer in time is asked again before the next message; until then the size it last
reported applies (`context-windows.json` in the state directory). After the first answer of a model
persuader asks once more, because some servers know the size only when the model is loaded. If nobody names a
size, persuader assumes one by the name of the model (32,000 tokens for most) and says so: such a guess
makes requests smaller, but does not refuse any.

The context window bounds the chat history before it is summarized; `/tokens` shows the current value
and how much of it goes to files, chat history and tool definitions. When the chat crosses
`context-compaction-threshold`, the earlier replies are trimmed first, without an LLM call: `<think>` reasoning
is removed, and SEARCH/REPLACE blocks, diffs and code blocks longer than 8 lines are replaced by a
one-line note (the edits are applied, the files can be read again). The prose of each reply stays. Only
if that is not enough is the history summarized.

A request that does not fit the context window is made smaller, one step at a time, and retried. A
single request cannot be split into parts, because the model needs the whole context to answer. Each
step is reported:

1. Reasoning and code are removed from earlier replies, as described above.
2. The chat history before the current message is compacted into a summary (in chunks that fit).
3. Tool definitions are shortened for the rest of the session: tool descriptions to their first
   paragraph (at most 300 characters), parameter descriptions to 120 characters, schema examples and
   titles removed. Names, parameters and types stay, so every tool can still be called. MCP servers
   with many verbose tools (Tableau, IDE servers) often take 20,000 tokens or more otherwise.
4. The repository map is left out of this request.
5. Files added in earlier turns are removed from the
   chat, largest first, until it fits. Files attached to the current message stay. This matters in
   ACP mode, where every prompt can attach files and the editor has no `/drop`.

The steps already run before sending when the context window is too small for the estimated request
(keeping 1/8 of the window for the reply); step 5 only when the size of the window is known, else after the
server rejected the request. Between tool calls the same limit applies: old tool results and the text of
finished calls, such as written files, are offloaded, then the latest results are truncated. If nothing is
left to remove, persuader does not send the request. It shows what takes how many tokens, keeps the chat
without the message and suggests what to reduce.

## Edit formats

The edit format is how the model describes its changes. Choose one with `--edit-format`:

- `tools`: the model changes files only by calling `edit_file` and `write_file`, see
  [Agent tools](#agent-tools). Every edit then goes through your [approvals](#approvals), and nothing that
  the model writes in its reply is applied. This is the default in the desktop app. It needs a model that
  calls tools reliably; choose `diff` or `whole` for one that does not. Edits have a limit of their own, as
  high as `--max-tool-calls`. Without agent tools the format of the model is used instead.
- `diff`: SEARCH/REPLACE blocks. This is the default for most models in the built-in settings table
  (Claude, GPT-4o/4.1, o-series, DeepSeek, Grok). `diff-fenced` (the Gemini default) puts the file
  name inside the fence, `editor-diff` is the variant the editor model uses in architect mode.

  ````
  src/main.rs
  ```rust
  <<<<<<< SEARCH
  fn main() {}
  =======
  fn main() { println!("hi"); }
  >>>>>>> REPLACE
  ```
  ````

  Matching first tries the exact text, then ignores differences in leading whitespace, then accepts
  `...` elisions, and finally falls back to a fuzzy match.
- `whole`: the model returns the complete new content of each file. This is the default for models
  that are not in the settings table (most local models); set `--edit-format diff` for capable ones.
- `udiff`: unified diff hunks inside a ```` ```diff ```` fence.

If an edit cannot be applied, the error is sent back to the model so it can correct the edit. This
happens at most `--max-reflections` times (default 3). Edits in a reply that also calls tools are
written before the tools run, so the tools (and team members) see the edited files.

## Chat modes

- `code` (default): the model edits files.
- `ask`: the model answers questions about the code without changing it.
- `architect`: the model proposes a plan without editing files.

Set the mode at startup with `--chat-mode ask`, or switch during a session with `/ask`, `/code`,
`/architect` or `/chat-mode <mode>`.

Architect mode uses the selected model to produce a plan. The tool asks before sending that plan to
the editor model (`--editor-model`; the default is model-specific) with `--editor-edit-format`; the
editor then applies changes in the normal way.

## Suggested shell commands

Without the [agent tools](#agent-tools) (`--agent-tools false`), code-mode prompts ask the model to
suggest one-line commands in shell fences (enabled by default); with them it calls `run_command`. The tool asks
before running suggested commands, even when `--yes-always true` is set. Afterward, it asks whether
to add their output to the conversation. Use `--suggest-shell-commands false` to disable suggestions.
The `/run` and `/test` commands also offer to add their output to the chat. `--auto-test true` runs
the configured `--test-cmd` after code edits; the default is `cargo test`.

## Agent tools

The model can look at the project, run commands and read web pages with built-in tools, in the
terminal, in the desktop app and in editors:

| Tool          | What it does                                                        | Asks first           |
|---------------|---------------------------------------------------------------------|----------------------|
| `read_file`   | reads a file of the project, or a range of its lines                | only for private files |
| `find_files`  | lists files by glob, e.g. `src/**/*.ts`                             | no                   |
| `search_text` | searches the project's files with a regular expression              | no                   |
| `edit_file`   | replaces text in a file of the project                              | yes                  |
| `write_file`  | creates a file of the project or replaces its content               | yes                  |
| `run_command` | runs a shell command in the project folder, e.g. a build or test    | **always**           |
| `fetch_url`   | reads a web page (as Markdown) or a text file from the web          | yes                  |
| `update_todos` | shows you the steps of a longer task and how far it is             | no                   |

- The file tools never leave the project folder and the [other folders](#several-folders) you have opened, not
  through symlinks either. Files that Git
  ignores, `.env` files and `.git` count as private: finding and searching skip them, and reading
  one asks.
- `run_command` asks for every single command, also with `--yes-always true` and in brave mode,
  unless one of your [own patterns](#approvals) allows it. It
  uses `bash` (or `sh`) on Linux and macOS and PowerShell on Windows. Commands get no input and
  are stopped with everything they started after 120 seconds, unless the model asks for more time
  (at most 30 minutes). What a command changes is not committed and cannot be undone with `/undo`.
- `fetch_url` asks like an MCP tool, so `--yes-always` and brave mode cover it. *Always allow* in an
  editor applies to one server; a redirect to another server asks again.
- `edit_file` and `write_file` show the change before they write it, and are only offered in code
  mode. The edits of one answer are one commit and one step for `/undo`. They never change `.git`,
  and a file that Git ignores is not committed. Unless the [edit format](#edit-formats) is
  `tools`, the model can still make edits in its reply, which do not ask. A file the model has read does not have to be added
  to the chat first.
- `update_todos` keeps one list per chat: above the message field in the desktop app, as the agent's
  plan in editors and as lines in the terminal. Steps that are still open are part of the next request.
  The list goes away with the first message after its last step, and with `/clear`. The model decides
  when a task is worth a list; with `"update_todos": "never"` in the [approvals](#approvals) it makes none.
- When the model ends its reply although steps of the list it works on are open, persuader asks it to go on,
  up to `max-continuations` times (default 10, `0` never) per message. It does not when the model asks you
  something, when you declined its last tool call or when it did nothing since the last time. If steps stay
  open, a notice says so; write "continue" to go on, or use the button in the desktop app.
- `"agent-tools": false` (or `--agent-tools false`) turns these tools off, for example for a small
  local model that gets confused by them.

### Approvals

The config section `approvals` sets for each tool whether it asks. In the desktop app it is the page
*Tools and approvals*.

```jsonc
"approvals": {
    "tools": {
        "edit_file": "always",          // runs without a question
        "edit_file migrations/*": "ask", // but not for these files
        "fetch_url docs.rs": "always",  // one server
        "idea/*": "never"               // the tools of an MCP server
    },
    "allow_commands": ["cargo test *", "git status"],
    "deny_commands": ["git push *"]
}
```

- `always` runs the tool, `ask` asks, also with `--yes-always` and in brave mode, and `never` does not
  offer the tool to the model. Tools without a rule behave as in the table above.
- `*` stands for any characters. MCP tools are named `<server>/<tool>`. The most specific rule wins.
- Private files, and files that steer the agent (`.persuader/`, `.claude/`, `.mcp.json`, project
  configs, `AGENTS.md`, `CLAUDE.md`, `CONVENTIONS.md`), ask in spite of `always`.
- `run_command` cannot be set to `always`. List the commands in `allow_commands`: `cargo test *`
  covers `cargo test` with any arguments. Each part of a line such as `cargo build && cargo test`
  needs a pattern, and lines with variables, redirects (other than `2>&1`) or nested commands always
  ask. A pattern trusts the program with everything it can do: `git *` or `find *` can also run other
  programs or delete files.
- `deny_commands` wins over everything else. It prevents mistakes and is no protection against a
  command that hides what it does.
- The config of a project can come from someone else, so it can only make the rules stricter:
  `always` and `allow_commands` count only in the user config or a file named with `--config`.

## Agent profiles

A profile bundles a model, a chat mode, instructions and rules about tools under a name. Everything it
leaves out is as without a profile. In the desktop app the profiles are on the page *Agent profiles*.

```jsonc
"agent-profile": "careful",             // what a chat starts with; default: none
"profiles": {
    "careful": {
        "description": "Asks before every edit",
        "approvals": { "tools": { "edit_file": "ask", "write_file": "ask" } }
    },
    "reviewer": {
        "description": "Reviews changes for bugs and missing tests",
        "prompt": "You review code. Name the file and line of every finding.",
        "model": "anthropic/claude-opus-4-7",
        "mode": "ask",
        "approvals": { "tools": { "*": "never", "read_file": "always", "search_text": "always" } },
        "subagent": true
    }
}
```

- Choose a profile for the open chat with `/profile reviewer` (`/profile none` for none), in the chat of
  the desktop app or in an editor that supports session config options. A stored chat keeps its profile.
- The model and the mode of the start profile win over `model` and `chat-mode` in the config files, and
  `--model` and `--chat-mode` win over the profile. You can still change both in the chat.
- `prompt` is added to the system prompt; it does not replace it.
- `approvals` has the form of the [section of the config](#approvals) and comes on top of it. `"*":
  "never"` with rules for single tools gives the profile only these tools.
- `knowledge` names the [knowledge areas](#knowledge-areas) in which the profile finds your documents.
- Only the mode `ask` makes sure that a profile edits nothing. The rules about `edit_file` and
  `write_file` do not cover edits the model writes in its answer.
- The config of a project can add profiles and name the one to start with, but like everywhere it can
  only make the rules stricter: `always` and `allow_commands` in its profiles have no effect. If it
  names a profile of your own config, that profile's stricter rules hold at once, and what it allows
  only after you have chosen it yourself.

**Subagents:** with `"subagent": true` the model can hand a task to the profile, for example a review or
a search through many files, and gets only the result. A subagent has its own chat history and
context window, and uses the model of the chat if the profile names none. It works with the rules of
its profile, asks you like the chat does, and edits files only if both its own mode and that of the
chat are `code`. The rules of a subagent that only a project defines come on top of those of the chat.
In [team mode](#team-mode) the members of the team take the place of the subagents.

## Custom prompts

All prompts persuader sends to the model (system prompts, edit-format rules, few-shot examples,
commit-message and summary prompts, ...) are plain text files. The defaults are built into the binary,
and you can replace any of them without rebuilding.

Write the built-in prompts to your user prompt directory as a starting point:

```sh
persuader --init-prompts
```

This creates `prompts/` next to the user config (for example `~/.config/persuader/prompts/` on Linux
or `%APPDATA%\persuader\prompts\` on Windows) with one `.txt` file per prompt and the few-shot
examples in `prompts/examples/`. Existing files are never overwritten. With `--prompts-dir DIR` the
files are written to `DIR` instead.

Prompt files are read from these directories; a file in a later directory wins, and prompts without a
file keep the built-in text:

1. the user prompt directory (`prompts/` next to the user config),
2. `.persuader/prompts/` in the Git root of the project,
3. `.persuader/prompts/` in the current directory,
4. `--prompts-dir DIR` (`PERSUADER_PROMPTS_DIR`, or `prompts-dir` in a config file).

Only keep the files you actually change: a file that is present replaces the built-in prompt, so it
will not pick up improvements in later persuader versions. `--verbose true` lists the custom prompts
in use; unknown file names (typos) and malformed example files are reported at startup and ignored.

Some prompts contain placeholders that persuader fills in, for example `{fence[0]}`/`{fence[1]}` (code
fence), `{final_reminders}`, `{shell_cmd_prompt}`, `{platform}`, `{language}`, `{command}`/`{output}`
(`RUN_OUTPUT`), `{fnames}` (`ADDED_FILES`), `{errors}` (`LSP_ERRORS`), `{memory_index}` (`MEMORY_INDEX`), `{skills}` (`SKILLS_INDEX`), `{root}`/`{folders}` (`FOLDERS`), `{excerpts}` (`RAG_CONTEXT_PREFIX`), `{tools}` (`CLAUDE_CLI_TOOLS`), `{name}`/`{lead}`/`{members}`/`{prompt}`
(`TEAM_LEAD`, `TEAM_MEMBER`, `SUBAGENT`), `{from}`/`{message}` (`TEAM_REQUEST`), `{board}`/`{item}` (`BOARD_ITEM`), `{id}` (`BOARD_UNFINISHED`), `{files}`
(`EDITS_APPLIED_BEFORE_TOOLS`, `UNDONE`) `{error}` (`EDITS_FAILED_BEFORE_TOOLS`) or `{edits_in_reply}` (`AGENT_TOOLS`). Keep them in your version where you want that part to
appear. Example files contain alternating `[user]` and `[assistant]` messages separated by a line
`<<< message >>>`. `--commit-prompt TEXT` still overrides `COMMIT_MESSAGE` for a single run.

| File                                                   | Used for                                          |
|--------------------------------------------------------|---------------------------------------------------|
| `EDITBLOCK_*`, `WHOLEFILE_*`, `UDIFF_*`                | system prompt and rules of each edit format       |
| `examples/*_EXAMPLES`                                  | few-shot examples of each edit format             |
| `EXAMPLES_*`                                           | what sets the examples apart from the real chat   |
| `ASK_MAIN`, `ARCHITECT_MAIN`                           | system prompts of the `ask` and `architect` modes |
| `SHELL_CMD_*`, `NO_SHELL_CMD_PROMPT`, `RENAME_WITH_SHELL`, `GO_AHEAD_TIP` | suggested shell commands       |
| `FILES_*`, `READ_ONLY_*`, `REPO_CONTENT_*`, `ASK_FILES_*`, `ASK_REPO_CONTENT_PREFIX` | how chat files and the repo map are introduced |
| `COMMIT_MESSAGE`                                       | commit messages                                   |
| `SUMMARIZE`, `SUMMARY_PREFIX`                          | chat history summaries                            |
| `RUN_OUTPUT`, `ADDED_FILES`, `UNDONE`                  | command output, `/add` and `/undo` messages       |
| `AGENT_TOOLS`, `EDITS_IN_REPLY`                        | how to use the [agent tools](#agent-tools)        |
| `TOOLS_MAIN`, `TOOLS_REPO_CONTENT_PREFIX`, `EDITS_ONLY_WITH_TOOLS` | the edit format `tools`               |
| `OPEN_TODOS`                                           | reminder of the steps that are still open         |
| `CONTINUE_STEPS`                                       | asks the model to go on while steps are open      |
| `LSP_ERRORS`                                           | language server errors sent back after an edit    |
| `CLAUDE_CLI_SYSTEM`, `CLAUDE_CLI_TOOLS`                | system prompt and tool format for `claude-cli` models |
| `TEAM_LEAD`, `TEAM_MEMBER`, `TEAM_REQUEST`             | roles in team mode and how a request reaches a member |
| `FOLDERS`                                              | which folders are open besides the project ([Several folders](#several-folders)) |
| `BOARD_ITEM`, `BOARD_UNFINISHED`                       | how a team gets a work item of a [Kanban board](#kanban-boards), and the question when it ends without a report |
| `SUBAGENT`                                             | role of an [agent profile](#agent-profiles) that works as a subagent |
| `EDITS_APPLIED_BEFORE_TOOLS`, `EDITS_FAILED_BEFORE_TOOLS` | note to the model when a reply with tool calls also held edits |

## MCP tools

The model can call tools from [Model Context Protocol](https://modelcontextprotocol.io) servers in
`code`, `ask` and `architect` modes. Configure servers under `mcp_servers` in the user config or a
project `.persuader.conf.json` (project entries override user entries with the same name):

```jsonc
{
    "mcp_servers": {
        "fs": {                         // stdio server, started as a child process
            "command": "npx",
            "args": ["-y", "@modelcontextprotocol/server-filesystem", "."],
            "env": { "FOO": "bar" },
        },
        "docs": {                       // streamable-HTTP server
            "url": "https://example.com/mcp",
            "headers": { "Authorization": "Bearer ..." },
        },
        "legacy": {                     // older HTTP+SSE server
            "type": "sse",
            "url": "http://localhost:3001/sse",
        },
        "tableau": {                    // streamable-HTTP server with OAuth sign-in
            "url": "https://mcp.tableau.com",
            "oauth": true,
        },
    },
}
```

- Servers start concurrently at launch; each must initialize within `--timeout` seconds (default 120). A server
  that fails prints a warning and the session continues without it.
- Tools are exposed to the model as `<server>__<tool>`. Before every call the tool prints
  `Tool call: server/tool <arguments>` and asks for approval. A declined call is reported to the
  model as "User declined the tool call".
- **`--yes-always true` approves every tool call automatically.** Only use it with servers you trust.
- **Brave mode (`--brave true`) runs every tool call without confirmation**, while other prompts
  (shell commands, adding output to the chat, ...) still ask. Toggle it at runtime with
  `/brave`, `/brave on` or `/brave off`.
- `--max-tool-calls` (default 25) limits tool calls per request; after that the model must answer
  without tools. It gets as many again each time it goes on with [open steps](#agent-tools).
- `--mcp false` disables MCP entirely. Use `/mcp` to list connected servers and their tools.
- Only tools are supported (no MCP resources, prompts or sampling).
- OAuth: see [OAuth sign-in](#oauth-sign-in-for-mcp-servers) below.
- One MCP server is built in: [SAP ADT](#sap-adt-abap-systems). It is off by default and has its
  own section in the config file (`sap_adt`); an `mcp_servers` entry with the same name replaces it.

### OAuth sign-in for MCP servers

A streamable-HTTP entry with `"oauth": true` signs in with OAuth 2.1 (or OAuth 2.0 with PKCE)
instead of a static `Authorization` header:

- persuader discovers the authorization server (RFC 9728 protected resource metadata, RFC 8414 /
  OpenID Connect metadata), opens the browser for the sign-in and waits up to five minutes. The
  redirect goes to `http://127.0.0.1:33418/callback`.
- The client is identified by a pre-registered `client_id`, otherwise by persuader's
  Client ID Metadata Document when the server supports it, otherwise by dynamic client registration.
- A [Client ID Metadata Document](https://client.dev/) is a JSON file on a public HTTPS URL that is
  also the client id; servers without dynamic client registration, such as Tableau Cloud, need it.
  [`docs/oauth/client-metadata.json`](docs/oauth/client-metadata.json) is persuader's, published by
  GitHub Pages (Settings → Pages: deploy from branch `main`, folder `/docs`) at
  `https://uxmichael.github.io/persuader/oauth/client-metadata.json`. To host it elsewhere, change
  `client_id` in the file and set `client_metadata_url` (below) to the same URL.
- Tokens are cached in `~/.persuader/mcp-oauth/<name>.json` (`PERSUADER_STATE_DIR`) and refreshed
  automatically. Delete the file to sign in again.
- OAuth servers connect one by one once the other servers are up; the sign-in in the browser is
  not limited by `--timeout`, the MCP handshake afterwards is.

Instead of `true`, `oauth` takes an object for servers that need more:

```jsonc
"oauth": {
    "client_id": "my-client",                 // pre-registered client
    "client_secret_env": "MY_CLIENT_SECRET",  // env var with its secret (never the secret itself)
    "scopes": ["read", "write"],              // or "read write"; default: from the server metadata
    "redirect_port": 33418,                   // 0 picks a free port
    "client_metadata_url": "https://...",     // another Client ID Metadata Document
    // plain OAuth 2.0 server without discovery metadata (needs client_id):
    "authorization_endpoint": "https://idp.example.com/authorize",
    "token_endpoint": "https://idp.example.com/token",
    "allow_private_addresses": false,         // true: OAuth endpoints in the LAN are allowed
}
```

`oauth` works only with the streamable HTTP transport and not together with an `Authorization`
header. MCP tool calls still ask for approval as usual.

#### Example: Tableau Cloud

The [hosted Tableau MCP server](https://tableau.github.io/tableau-mcp/docs/hosted-tableau-mcp)
is an ordinary `mcp_servers` entry with OAuth; its tools appear as `tableau__<tool>`:

```jsonc
"mcp_servers": {
    "tableau": { "url": "https://mcp.tableau.com", "oauth": true },
},
```

On the first start the browser opens for the Tableau Cloud sign-in. To switch to another site,
delete `~/.persuader/mcp-oauth/tableau.json` and start persuader again.

### SAP ADT (ABAP systems)

persuader has an integrated MCP server for SAP ABAP systems. It talks to the system through the
ABAP Development Tools (ADT) REST API, the same interface Eclipse ADT uses, and needs nothing
installed on your machine. The tools are a Rust port of the ADT tools of the VS Code extension
[ABAP remote filesystem](https://marcellourbani.github.io/vscode_abap_remote_fs/) (without the parts
that need VS Code, such as the debugger, webviews and test recording). It is off by default:

```jsonc
{
    "sap_adt": {
        "enabled": true,
        "url": "https://sap.example.com:44300", // HTTP(S) port of the system, no path
        "user": "DEVELOPER",
        "client": "100",                        // sap-client; leave out for the system default
        "language": "EN",
        "insecure_tls": false,                  // true accepts self-signed certificates (test systems)
        "edit": true,                           // false hides the editing tool (read-only access)
    },
}
```

The password is only read from the environment variable `PERSUADER_SAP_ADT_PASSWORD` (or
`--sap-adt-password`), never from a config file, so a project `.persuader.conf.json` with the SAP
settings can be committed safely. persuader logs on at startup and prints a warning if the system is
unreachable or the logon fails.

**Requirements on the SAP system.** The ADT backend must be installed and active in the SAP ERP /
S/4HANA system, otherwise every call fails with `404` or `403`:

- SAP NetWeaver AS ABAP 7.31 SP04 or newer, or any S/4HANA / ABAP Platform release. ADT is part of
  the ABAP stack, but its services must be enabled. Some tools need newer releases (for example the
  SQL data preview, ATC runs and where-used snippets); older systems answer those calls with an error.
- The ICF services under `/sap/bc/adt` are active (transaction `SICF`, service path
  `/default_host/sap/bc/adt`), and the HTTP or HTTPS port in `url` is reachable (transaction `SMICM`).
  If Eclipse ADT can connect to the system over HTTP, persuader can too.
- The user has the ADT authorizations, typically through the developer role
  `SAP_BC_DWB_ABAPDEVELOPER`: `S_ADT_RES`, `S_RFC` for the `SADT_*` function groups, `S_DEVELOP`
  (display, and change for editing), table authorizations for SQL queries and a developer key on
  systems that still require one for changes.

Tools (exposed as `sap_adt__<tool>`; every call asks for approval like any MCP tool):

| Tool                            | What it does                                                         |
|---------------------------------|----------------------------------------------------------------------|
| `search_objects`                | find repository objects by name pattern and type                     |
| `get_object_source`             | read source (active or inactive, line range, single class method)   |
| `get_object_by_uri`             | read any ADT resource by URI                                         |
| `get_object_info`               | metadata: package, responsible, last change, line count, includes    |
| `search_object_source`          | text or regex search in the source of one or more objects            |
| `find_usages`                   | where-used list of an object or of a symbol at a position            |
| `get_sql_syntax`                | ABAP SQL guide for the model                                         |
| `run_sql_query`                 | ABAP SQL `SELECT` through the data preview                           |
| `get_abap_diagnostics`          | syntax check                                                         |
| `activate_object`               | activate objects, list inactive objects                              |
| `run_unit_tests`                | run ABAP Unit tests                                                  |
| `run_atc_analysis`              | ABAP Test Cockpit findings (default or given check variant)          |
| `get_object_transport_status`   | lock/transport status of an object                                   |
| `manage_transports`             | transport requests of a user, tasks and objects of a request         |
| `get_version_history`           | versions, source of a version, diff between two versions             |
| `analyze_dumps`                 | runtime errors (ST22): list and full text                            |
| `get_sap_system_info`           | clients, release, S/4HANA or ECC, time zone, software components     |
| `replace_string_in_abap_object` | edit source: lock, save as inactive version, unlock (`edit = true`)  |

Edits only create inactive versions; the model then runs the syntax check and activates. For objects
in a transportable package it has to pass a transport request, which it should only do with one you
chose (`get_object_transport_status` shows the candidates).

## Language servers (LSP)

persuader uses the language servers installed on your machine to check every edit. After the model's
edits are written, the server of each changed file analyses them, and errors that the edit
introduced (compared with a snapshot taken just before the edit) are sent back to the model, which
fixes them in a reflection (up to `max-reflections` times). Errors that already existed do not
trigger a fix. This helps local models in particular, which often produce code that does not compile.

The same servers back built-in tools the model can call without approval (they only read code):

| Tool                     | What it returns                                            |
|--------------------------|------------------------------------------------------------|
| `lsp_diagnostics`        | errors and warnings of a file                              |
| `lsp_definition`         | where a symbol is defined                                  |
| `lsp_references`         | all references to a symbol                                 |
| `lsp_hover`              | type, signature and documentation of a symbol              |
| `lsp_document_symbols`   | outline of a file                                          |
| `lsp_workspace_symbols`  | symbols in the project by name                             |

Positions are given as file, line and symbol name (columns are optional), because models count
columns unreliably.

A server starts the first time a file of its language is edited or queried, once per project root
(the outermost directory with a root marker such as `Cargo.toml` or `tsconfig.json`), and only if
its executable is found on `PATH` (or in the project's `node_modules/.bin`). persuader tells you
once per language when no server is installed. `/lsp` shows which servers are installed and running.

| Language              | Server (first one found is used)                                                    |
|-----------------------|-------------------------------------------------------------------------------------|
| Rust                  | `rust-analyzer` (`rustup component add rust-analyzer`)                              |
| TypeScript/JavaScript | `typescript-language-server --stdio` (TypeScript up to 6), `vtsls`, TypeScript 7: `tsgo --lsp` / `tsc --lsp` |
| ABAP                  | abaplint: the server of the [abaplint VS Code extension](https://marketplace.visualstudio.com/items?itemName=larshp.vscode-abaplint) is found automatically (VS Code, Insiders, VSCodium, Cursor, Windsurf), run with `node` |
| Python                | `pyright-langserver`, `basedpyright-langserver`, `pylsp`                            |
| Go                    | `gopls`                                                                             |
| C/C++                 | `clangd`                                                                            |
| Java, Kotlin, C#      | `jdtls`, `kotlin-language-server`, `csharp-ls`                                      |
| PHP, Ruby, Lua        | `intelephense` / `phpactor`, `ruby-lsp` / `solargraph`, `lua-language-server`       |
| SAP CAP (CDS)         | `cds-lsp` (`npm i -g @sap/cds-lsp`)                                                 |
| Others                | Bash, Zig, Swift, Haskell, Elixir, Dart, Scala, OCaml, Svelte, YAML, JSON, CSS, HTML, Terraform, TOML, Dockerfile |

Settings:

- `"lsp": false` (or `--lsp false`) turns the language servers off.
- `"lsp-timeout": 30` is how long persuader waits for a server to start and finish checking an edit.
  If it takes longer (for example the first `cargo check` of a large project), the edit is not
  checked and you get a notice; raise the value for large projects.
- `lsp_servers.<name>` changes a built-in server or adds one. An entry named like a built-in
  server only changes the keys it sets; `"enabled": false` turns a server off:

```jsonc
{
    "lsp_servers": {
        "rust": {
            // answers workspace/configuration
            "settings": { "rust-analyzer": { "check": { "command": "clippy" } } },
        },
        "abap": {                       // when the abaplint server is somewhere else
            "command": "node",
            "args": ["C:/tools/vscode-abaplint/out-native/server.js", "--stdio"],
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

## Memory

persuader keeps short notes across sessions: project conventions, decisions and their reasons,
corrections and preferences. Each note is a Markdown file with a one-line description:

```markdown
---
description: Tests live next to the code in `mod tests`
---
Unit tests go into `#[cfg(test)] mod tests` in the same file; filesystem tests use `tempfile`.
```

- Project notes are stored in `.persuader/memory/` at the Git root. Commit them to share them with
  your team, or ignore the directory.
- User notes (preferences across projects) are stored in `memory/` next to the user config file.
- Every request carries only the index: name, scope and description of each note (at most 200),
  appended to the system prompt (`MEMORY_INDEX` prompt). The model reads a whole note with the
  built-in `memory_read` tool, which needs no approval.
- The model can save a note with `memory_write`. Like an MCP tool call it asks for approval (unless
  `--yes-always` or brave mode is on), so text from tool results or web pages cannot become a
  permanent instruction unnoticed. In ACP mode the editor asks. Only the first `memory_write` of an
  answer is asked for; further ones in the same answer are refused without a question, because weak
  models tend to save every step of a reply as a note.
- You save notes yourself with `/remember <text>` (`/remember --user <text>` for a user note),
  list them with `/memory`, search them with `/memory <query>` and delete one with
  `/forget <name>`. Notes are plain files: edit them in any editor.
- The model finds notes by meaning with the built-in `memory_search` tool, also notes beyond the 200
  listed in the index and across languages (a German question finds an English note). It ranks them
  by the similarity of local embeddings: a small model runs inside persuader (fastembed, ONNX
  Runtime), no embedding server is needed. The model is downloaded once on the first search into
  `~/.persuader/models` (`PERSUADER_STATE_DIR`); the default `ParaphraseMLMiniLML12V2Q` is
  multilingual and about 120 MB to download. `"memory-embedding-model"` takes any fastembed text model name,
  for example `AllMiniLML6V2` (English, 90 MB) or `BGESmallENV15Q`; `none` ranks by keywords. The
  search also falls back to keywords when the model cannot be loaded (offline) and says so.
- Words that the question and a note share count in addition, rare ones most. So exact names, numbers
  and error codes, which mean nothing to the model, are found as well.
- The vectors are kept in embedded [LanceDB](https://lancedb.com) databases in
  `~/.persuader/knowledge/`, one for your notes and one per project, not in the memory directories. Only
  new or changed notes are embedded again. The notes stay the original: you can delete the databases at
  any time, and the next search builds them again. The text of a deleted note leaves them with the
  next search, and the disk when a note changes more than an hour later. The `.embeddings.json` of older
  versions is deleted with the next search.
- Building without the default `embeddings` cargo feature (`cargo build --no-default-features
  --features lang-rust,...`) leaves out ONNX Runtime; the search then always uses keywords.

Project instruction files at the Git root (`AGENTS.md`, `CONVENTIONS.md`, `CLAUDE.md`) are added to the
chat as read-only files at startup, so their rules apply without `--read`.

Settings: `"memory": false` turns the memory off, `"project-instructions": false` stops adding the
instruction files.

## Claude Code: skills and .mcp.json

In a persuader project, that is a directory (or its Git root) with a `.persuader.conf.json`, persuader
also reads what a project brings along for [Claude Code](https://code.claude.com/docs/en/overview):

**[Skills](https://code.claude.com/docs/en/skills)** from `.claude/skills/<name>/SKILL.md` in the current
directory and its parents up to the Git root, and your personal ones from `~/.claude/skills/`. On a
name clash the personal skill wins, then the nearest one.

- Every request carries the names and descriptions (`SKILLS_INDEX` prompt). The model loads a skill
  that fits the task, and its supporting files, with the built-in `skill` tool.
- `/<skill> [arguments]` uses a skill yourself, `/skills` lists them. persuader's own commands win over
  skills of the same name.
- Supported front matter: `name`, `description`, `when_to_use`, `argument-hint`, `arguments`,
  `disable-model-invocation` and `user-invocable`; in the text `$ARGUMENTS`, `$ARGUMENTS[0]`, `$0`,
  `$name`, `${CLAUDE_SKILL_DIR}` and `${CLAUDE_PROJECT_DIR}`.
- A skill is only text for the model: persuader does not run its `` !`command` `` placeholders and
  ignores `allowed-tools`, so tool calls ask for approval as always. Skills of plugins and
  `.claude/commands/` are not read.

**[MCP servers](https://code.claude.com/docs/en/mcp)** from `.mcp.json` in the same directories.

- The file comes with the repository and can start programs. So persuader shows each server and asks
  before it starts it: for this session, always, not now or never. A lasting choice holds for this
  directory until the definition of the server changes; programs that it starts can change without a new
  question. `/mcp reset` forgets the choices. They are stored in
  `~/.persuader/mcp-project-choices.json`.
- `--yes-always` and brave mode do not answer this question, and without a terminal (scripts, pipes)
  only servers you have always allowed start. In ACP mode the editor asks with the first message.
- `${VAR}` and `${VAR:-default}` are replaced in `command`, `args`, `env`, `url` and `headers`. Servers
  run in the directory of the file, with `CLAUDE_PROJECT_DIR` set to it.
- When a server asks for a sign-in, the [OAuth sign-in](#oauth-sign-in-for-mcp-servers) starts. `clientId`,
  `callbackPort` and `scopes` of `oauth` are used. Not supported are `headersHelper`,
  `authServerMetadataUrl` and servers of the type `ws`.
- Servers in `mcp_servers`, and those an editor passes along, win over those of the same name.

`"claude-skills": false` and `"claude-mcp": false` turn them off.

## Extensions

An extension is a folder that bundles MCP servers, skills, slash commands, agent profiles, prompts and hooks,
so that they are installed, allowed and switched off together. It is in `extensions/` next to the user config
(for all projects) or in `.persuader/extensions/` of a project, where you can commit it for everyone.
[Creating extensions](docs/user-guide/creating-extensions.md) shows step by step how to build one.

```
my-kit/
  extension.json            manifest, the only file that is required
  commands/<name>.md        slash command /<name>: a text for the model
  skills/<name>/SKILL.md    skill, as in Claude Code
  prompts/                  replaces built-in prompts, see "Custom prompts"
```

```jsonc
// extension.json
{
    "name": "my-kit",                       // lower case letters, digits, hyphens
    "version": "1.0.0",
    "description": "Tools for our database",
    "homepage": "https://example.com",      // optional, also "author"
    "requires": "Node.js 20",               // optional, shown to the user
    "mcp_servers": {                        // as in the config
        "db": { "command": "node", "args": ["${PERSUADER_EXTENSION_DIR}/server.js"], "env": { "KEY": "${DB_KEY}" } }
    },
    "profiles": {                           // as in the config
        "dba": { "prompt": "You review SQL.", "mode": "ask", "subagent": true }
    },
    "hooks": {                              // programs that check tool calls, see below
        "before_tool": [
            { "tools": ["edit_file", "write_file"], "command": "node", "args": ["${PERSUADER_EXTENSION_DIR}/guard.js"] }
        ]
    }
}
```

- **Nothing works before you allow it.** persuader shows what a new extension contains and asks: in the
  terminal when it starts, in editors and the desktop app with the next message. `--yes-always` and brave
  mode do not answer this question, and without a terminal only extensions you have allowed are used. The
  answer holds for exactly these files: when one of them changes, persuader asks again. The choices are in
  `~/.persuader/extension-choices.json`, outside of the project.
- **`/extensions`** lists them. `/extensions catalog` shows those that come with persuader (code review,
  tests, release notes, a browser with Playwright, documentation with Context7, and two with hooks:
  `protected-paths` keeps files from being changed, `redact-secrets` hides keys in results), and
  `/extensions install [--project] <source>` installs one from the catalog, a folder or a Git repository
  (`https://example.com/tools.git#folder/in/it`), or from a [persuader-server](#persuader-servers). Then `/extensions enable <name>` allows it, `disable`
  switches it off, `show` tells what it contains and `remove` deletes it. The desktop app has a page for this.
- **`/extensions update <name>`** gets it again from where it was installed from, or from another source that you
  name after it. The new version does nothing until you allow it.
- **No restart needed.** Running sessions take over changes with your next message, also those that were made
  in another session or in the desktop app. Only the prompts of an extension are read when persuader starts.
- **Tool calls still ask.** Allowing an extension starts its servers, it does not approve their tools. The
  servers are named `<extension>-<server>`, which is also the name for rules in `approvals`
  (`"my-kit-db/*": "always"`). Its profiles can only make your rules stricter.
- **Your own things win** over those of the same name in an extension: persuader's commands, your skills and
  those of the project, profiles of the config, and prompt files.
- `${VAR}` and `${VAR:-default}` are replaced in the definitions of servers. Servers run in the project, with
  `PERSUADER_EXTENSION_DIR` (its own folder), `PERSUADER_EXTENSION_DATA` (a folder for files it writes; in its
  own folder they would count as a change) and `PERSUADER_PROJECT_DIR`. In commands `$ARGUMENTS`, `$0` and
  the front matter `description` and `argument-hint` work as in skills.
- A program that a server downloads, for example with `npx`, is not part of the checked files. Pin its
  version.
- Extensions of other programs, such as aider-desk, do not work here.

`"extensions": false` turns all of them off.

### persuader-servers

A [persuader-server](https://github.com/UXMichael/persuader-server) offers extensions to its users.
`/servers login <address>` signs in through the browser, `/servers` lists your servers and `/servers logout <address>`
forgets one. The desktop app uses the same servers. The tokens are in the keychain of the system; where there is
none, as often under WSL, they are in `~/.persuader/servers.json`, which only you can read.

`/extensions offered` lists what the servers offer you, with the command that installs it, and says where the server
has another version than the one you have. The source of such an extension is `persuader+<address>#<name>`, for
example `persuader+https://config.example.com/#my-kit`. What comes from a server does nothing until you
allow it, like any other extension, and nothing is installed or updated without a command of yours.

### Hooks

A hook is a program, or a [WebAssembly component](#hooks-without-access-to-your-computer), that persuader starts before (`before_tool`) or after (`after_tool`) each tool call of the
agent, also of subagents and team members. It can stop a call, change its arguments, or change and withhold
its result.

| Key       | Meaning                                                                                       |
|-----------|-----------------------------------------------------------------------------------------------|
| `tools`   | Names as in `approvals` (`edit_file`, `my-kit-db/*`); without it all tools                    |
| `command` | The program. It is started without a shell and runs in the project                            |
| `wasm`    | Instead of `command`, `args` and `env`: a WebAssembly component in the folder of the extension |
| `args`    | Its arguments; `${VAR}` works as for servers, and the same `PERSUADER_...` variables are set  |
| `env`     | More environment variables                                                                    |
| `timeout` | Seconds, 1 to 600 (default 10)                                                                |

It gets one JSON object on its standard input:

```json
{ "event": "before_tool", "tool": "edit_file", "arguments": { "path": "a.txt" }, "project_dir": "/repo" }
```

`after_tool` also has `result`, the text for the model. The program ends with exit code 0 and writes nothing if
all is well, or one JSON object to its standard output:

| Answer                      | Effect                                                             |
|-----------------------------|--------------------------------------------------------------------|
| `{"block": "reason"}`       | The call does not run, or its result is withheld                   |
| `{"arguments": { ... }}`    | `before_tool`: the call runs with these arguments instead          |
| `{"result": "text"}`        | `after_tool`: the model and you see this result instead            |

Exit code 2 blocks as well, with the error output as the reason.

- **A hook never approves a call.** It runs before your rules and before the question, which then shows the
  changed call.
- **When a hook fails, the call is blocked:** if the program is missing, too slow, ends with another exit code
  or gives an answer that persuader does not understand.
- Edits that the model writes in its reply count as calls of `write_file` with the whole new content for
  `before_tool`. A guard for files must therefore name `write_file`. There is no `after_tool` for them.
- `after_tool` also runs when the call was declined or failed. Files in the chat, the repository map and
  commands you run yourself do not pass through hooks.
- The files of the extension are compared before every run. When they have changed since you allowed it, the
  hook does not run and its calls are blocked until you have looked at them, which persuader asks for
  with your next message. `/extensions disable <name>` lets go of an extension whose folder is gone.
- When a hook changes files itself, `/undo` does not know about it.

#### Hooks without access to your computer

A program can do everything you can. A hook that only has to look at the call does not need that, and can be a
[WebAssembly component](https://component-model.bytecodealliance.org) instead:

```json
{ "tools": ["run_command"], "wasm": "guard.wasm", "timeout": 5 }
```

- It has **no access to files, programs, the network or environment variables**. It sees the tool calls it is
  asked about and nothing else, and you still have to allow the extension.
- One file runs on Windows, macOS and Linux, and nobody needs Node.js or Python for it.
- It gets the same JSON object as a program and returns the same answers, or an empty text if all is well. An
  error, a crash and no answer in time block the call. Each call starts with fresh memory, at most 256 MB.
- The interface is [`hook.wit`](crates/persuader-extensions/wit/hook.wit), which many languages can implement.
  [`redact-wasm`](crates/persuader-extensions/examples/redact-wasm) is a complete example in Rust.
- persuader 0.17.0 or later is needed; older versions refuse the manifest. Without the default `wasm` cargo
  feature, the calls that such a hook checks are blocked.

## Semantic search and documents

The repository map ranks code by the names a message mentions. A question such as "where are
failed requests retried?" names no identifier, and the documentation is not part of the map at
all. The semantic search (a minimal RAG) fills that gap with the local embedding model of the
[memory](#memory):

- **What is indexed**: every definition the repository map extracts (signature and the comment
  above it, plus a file's leading doc comment), the repository's tracked Markdown and text files
  (split into sections at headings), and your documents.
- **Documents**: project documents live in `.persuader/docs/` at the Git root, global documents
  (shared by all projects) in `docs/` next to the user config file. Add files or whole folders with
  `/docs add <path>` (project) or `/docs add --global <path>` (global), or copy them there
  yourself. Supported formats: Markdown, text, reStructuredText, AsciiDoc, Org, TeX and PDF (text
  is extracted; scanned PDFs without a text layer give nothing). `/docs` lists them,
  `/docs remove [--global] <name>` deletes one, `/docs search <query>` shows what the search finds.
  In [team mode](#own-servers-and-documents), `--agent <name>` works with the documents of one agent.
- **Every message** is searched once before it is sent. Matching code ranks higher in the
  repository map (its files and names count as mentioned), matching document sections are added
  as excerpts with their source (`RAG_CONTEXT_PREFIX` prompt), at most `rag-context-tokens` tokens
  (default 1024). Small local models get the relevant context this way without having to call a
  tool. The excerpts are the first thing left out when a request does not fit the context window.
- The model can search further with the built-in `semantic_search` tool (scope `all`, `code` or
  `docs`), which needs no approval.
- The first message in a project embeds everything, which takes a while on the CPU for a large
  repository (persuader says how many chunks it indexed); later only new or changed text is
  embedded. Vectors of the repository are cached per project in `~/.persuader/rag/`
  (`PERSUADER_STATE_DIR`), not in the repository.
- Passages rank by their meaning and by the words they share with the question, rare ones most. So
  "what does ORA-01555 mean?" finds the passage with exactly this code.
- Your documents are kept with their vectors in embedded [LanceDB](https://lancedb.com) databases in
  `~/.persuader/knowledge/`, one for the global documents and one per project. So a PDF is read only
  once, global documents are embedded once for all projects, and several persuaders can use them at
  the same time. The files stay the original: you can delete the directory at any time, and the next
  search builds it again. The text of a deleted document leaves the search at once, but stays on
  the disk until a document changes more than an hour later.
- Building without the default `lancedb` cargo feature makes the program much smaller and the build
  faster. Documents are then read again after every start, and memory notes are embedded again.
- Without an embedding model (`"memory-embedding-model": "none"`, offline, or a build without the
  `embeddings` feature) the search ranks by keywords, and excerpts are only added for close
  matches. PDF support is the `pdf` cargo feature (on by default).

### Knowledge areas

The subfolders of `docs/` are knowledge areas. `.persuader/docs/sap/` and `docs/sap/` next to the user
config together are the area `sap`. An agent whose work needs only a part of the documents names its areas
with `knowledge`, in an [agent profile](#agent-profiles) or for an agent of a [team](#own-servers-and-documents):

```jsonc
"profiles": {
    "abap": { "prompt": "You develop in ABAP.", "knowledge": ["sap"] },
    "sales": { "prompt": "You write offers.", "knowledge": ["sales", "legal"] }
}
```

- `/docs add [--global] --area sap <path>` copies documents into an area and creates it if needed; you can also
  copy them there yourself. `/docs` lists the areas, `/docs search --area sap <query>` searches only there.
- With `knowledge` the agent gets neither excerpts nor search results from other areas, or from documents that
  are directly in `docs/`. Without it everything is searched, with an empty list no shared document.
- The code and documentation of the repository are always searched, as are a team agent's own documents.
- When the lead of a team also has a profile with `knowledge`, it finds what is in the areas of both.
- persuader says so when an area has no documents, for example because its name is misspelled.
- Areas keep the search on topic. They do not protect documents: an agent can still read files with its tools.

### Knowledge of a server

An area can have the documents of a topic on a [persuader-server](https://github.com/UXMichael/persuader-server), so
that everybody works with the same ones. Sign in with `/servers login <address>`, then:

- `/docs topics` shows the topics, `/docs connect [--global] [--area <name>] <topic>` connects one with an area, which
  has the name of the topic unless you give another.
- What is new, changed or deleted on the server comes by itself at every start, and with `/docs sync`. That also lists
  what you changed yourself.
- Your changes go to the server only with `/docs upload --area <name> <document>`, or `--all` for all of the area, and
  only when you may edit the topic there. A document that somebody else has changed in the meantime is never
  overwritten: `/docs keep --area <name> mine|theirs <document>` settles it.
- `/docs disconnect --area <name>` ends the connection. The documents stay on both sides.

Memory notes, the documents of team agents and areas without a connection are never uploaded. What is connected is in
`~/.persuader/topics/`, not in the project, so everybody connects for themselves. The desktop app has the same on the
page "Knowledge".

Settings: `"rag": false` turns the semantic search off, `"rag-context-tokens": 0` keeps the
search as a tool only.

## In-chat commands

| Command                       | Description                                                         |
|-------------------------------|---------------------------------------------------------------------|
| `/add <files/globs>`          | Add files to the chat (supports `*`, `?`, `**`, e.g. `src/**/*.rs`) |
| `/read-only <files>`          | Add files as read-only context                                      |
| `/drop <files>`               | Remove files from the chat                                          |
| `/ls`                         | List the files in the chat                                          |
| `/clear`                      | Clear the conversation history (keep the files)                     |
| `/reset`                      | Clear the history and drop all files                                |
| `/tokens`                     | Show the estimated context size (files, history, tools) and usage   |
| `/undo`                       | Take back the last edit of this session: files and commit (repeatable) |
| `/diff`                       | Show the working-tree diff                                          |
| `/commit [message]`           | Commit all dirty files                                              |
| `/run <command>`              | Run a shell command (asks for confirmation first)                   |
| `/test [command]`             | Run tests (default `cargo test`)                                    |
| `/git <args>`                 | Run a git command in the repository                                 |
| `/ask`, `/code`, `/architect` | Switch the chat mode                                                |
| `/chat-mode [mode]`           | Show or set the chat mode                                           |
| `/model [name]`               | Show or switch the main model                                       |
| `/profile [name\|none]`       | Show or choose the [agent profile](#agent-profiles)                 |
| `/map`, `/map-refresh`        | Print the repository map                                            |
| `/mcp [reset]`                | List connected MCP servers and their tools; `reset` forgets the choices about `.mcp.json` |
| `/skills`                     | List the skills of the project, your personal ones and those of extensions|
| `/extensions [command]`       | List, install, update, allow, switch off or remove [extensions](#extensions)|
| `/servers [login\|logout]`    | List your [persuader-servers](#persuader-servers), sign in to one or forget it |
| `/<skill> [arguments]`        | Use a skill                                                         |
| `/brave [on\|off]`            | Toggle brave mode (tool calls run without confirmation)             |
| `/lsp`                        | Show the installed and running language servers                     |
| `/memory [query]`             | List the memory notes, or search them by meaning                    |
| `/remember [--user] <text>`   | Save a memory note (project, or user with `--user`)                 |
| `/forget <name>`              | Delete a memory note                                                |
| `/docs [add\|remove\|search\|topics\|sync\|upload]` | List, add (`--global` for all projects), remove or search documents, or [sync them with a server](#knowledge-of-a-server); `--agent <name>` for those of a team agent, `--area <name>` for a [knowledge area](#knowledge-areas) |
| `/board [next\|watch]`        | Show the [Kanban board](#kanban-boards) of `--board`; `next` lets the team do the next work item, `watch` all that become ready |
| `/help`                       | List the commands                                                   |
| `/exit`, `/quit`              | Leave (Ctrl-C and Ctrl-D also work)                                 |

Press Tab to complete command names and file paths.

## Editor integration (ACP)

`persuader -acp` (or `--acp`) runs persuader as an [Agent Client Protocol](https://agentclientprotocol.com)
agent: the editor starts it as a subprocess and talks JSON-RPC on stdin/stdout (protocol version 1).
Any editor with ACP support can use it, for example JetBrains IDEs (RustRover, IntelliJ IDEA, ...),
Zed, or VS Code through an ACP client extension.

**JetBrains IDEs**: AI Chat → *Add Custom Agent* creates `~/.jetbrains/acp.json`
(`%USERPROFILE%\.jetbrains\acp.json` on Windows). Add persuader under `agent_servers`:

```json
{
  "agent_servers": {
    "Persuader": {
      "command": "C:\\Users\\me\\.cargo\\bin\\persuader.exe",
      "args": ["-acp"],
      "env": {
        "PERSUADER_MODEL": "openai/qwen/qwen3-coder-30b",
        "PERSUADER_API_BASE": "http://localhost:1234/v1"
      }
    }
  }
}
```

**Zed**: add the same entry to `settings.json` with `"type": "custom"`:

```json
{
  "agent_servers": {
    "Persuader": {
      "type": "custom",
      "command": "persuader",
      "args": ["-acp"],
      "env": {}
    }
  }
}
```

How it behaves:

- All options work as usual. Pass them in `args` or `env` (`PERSUADER_*`), or keep them in the
  config files: persuader reads the user config and the `.persuader.conf.json` of the directory the
  editor starts it in (normally the project).
- Every chat in the editor is a session with its own working directory, git repository and chat
  history. Files you attach or mention in the prompt are added to the chat.
- Replies stream into the editor. Each edit shows up as a diff, and auto-commits work as in the
  terminal.
- MCP tool calls and `fetch_url` ask for approval in the editor (*Allow*, *Always allow* for the rest of the
  session, *Reject*) unless `--yes-always` or `--brave` is on. MCP servers the editor passes along
  (for example the IDE's own MCP server) are connected in addition to `mcp_servers`; a config
  entry with the same name wins. `run_command` asks every time, without *Always allow*.
- The chat modes `code`, `ask` and `architect` are offered as session modes. In architect mode the
  editor asks whether the editor model should implement the plan.
- The model of a chat can be changed in editors that support session config options; offered are
  the configured model and the models described in the
  [model library](#model-library-provider-profiles-own-models-and-prices). The choice lasts for that chat and changes no config file.
- [Agent profiles](#agent-profiles) from the config are a session config option, too.
- In [team mode](#team-mode) every session gets its own team. The members' work shows up as the
  agent's thoughts, and their tool calls ask for approval in the editor like the lead's.
- Clients can list, add, protect and drop the files in the chat with the extension methods
  `_persuader/files/list`, `add`, `drop` and `project` (see `src/acp/files.rs`) and take back edits
  with `_persuader/undo/next` and `run` (see `src/acp/undo.rs`). Memory notes and documents are managed
  with `_persuader/memory/*` and `_persuader/docs/*` (see `src/acp/knowledge.rs`);
  `_persuader/team/get` describes the team with prompts, servers and documents, with `team` one of `teams`. The
  [desktop app](https://github.com/UXMichael/persuader-workbench) uses them.
- `additionalDirectories` in `session/new` and `session/load` are [folders](#several-folders) the agent works in
  besides the working directory. The client sends them every time.
- Sessions are stored in `~/.persuader/sessions/` (`PERSUADER_STATE_DIR`), so editors that support it
  can list, continue and delete them. A continued session has its messages, mode and files again, but
  not its undo steps, "Always allow" decisions or the team members' memory of it. The files hold the
  whole conversation including diffs; the latest 100 sessions are kept, of long ones the last 4 MB.
- Editors that support it (`usage_update`) show how full the context window is and what the session has
  cost. The [tokens and costs](#tokens-and-costs) of an answer and the session follow each answer in
  `_meta.persuader.usage` of a `session_info_update`.
- The steps of `update_todos` arrive as `plan` updates.
- stdout is reserved for the protocol; warnings go to stderr, which editors show in their agent
  logs. Suggested shell commands and `--auto-test` are not available in ACP mode.
- [Slash commands](#in-chat-commands) are offered to the editor, except those that need a terminal:
  `/run`, `/test`, `/git`, `/brave` and `/exit`.

## Team mode

In team mode several agents work on one request. The config defines a **team lead** and one or more
**members**. Each agent has its own prompt (its role) and can have its own model and provider; an
agent without `model`/`llm` uses the default model and the top-level `llm` settings.

```jsonc
"team": {
    "enabled": true,                       // or --team true / PERSUADER_TEAM=true
    "lead": {
        "prompt": "Let the coder implement changes and the reviewer check them before you answer.",
        // "name": "teamlead", "model": "...", "llm": { ... }
    },
    "agents": {
        "coder": {
            "description": "Implements changes in the code",
            "prompt": "You implement the requested changes with small, focused edits.",
        },
        "reviewer": {
            "description": "Reviews changes for bugs and missing tests",
            "prompt": "You review the code for bugs and missing tests. Do not edit files.",
            "mode": "ask",
            "model": "openai/qwen3-coder",
            "llm": { "base_url": "http://localhost:1234/v1" },
        },
    },
}
```

How it works:

- You talk to the team lead, in the terminal and in ACP mode. Its system prompt lists the members
  (name and `description`, or the first line of their prompt) and adds the lead's `prompt`.
- The lead hands out work with the `team_ask` tool (member, message, optional files to add to the
  member's chat) and gets the member's reply as the tool result. It can then ask the next member,
  send a follow-up, or answer you.
- Tasks that do not depend on each other run at the same time: when the lead calls `team_ask` several
  times in one answer, these members work in parallel, see [Agents at the same time](#agents-at-the-same-time).
- Members can ask each other with the same tool, so they work together as their prompts describe.
  Edits in a reply that also calls tools are written before the tools run (in every mode, not only
  in team mode), so a member that edits a file and asks for a review in one reply is reviewed on
  the edited file.
  An agent cannot ask one that is waiting for its own reply, so requests never go around in a circle.
- Every member keeps its own chat history across requests and works like the lead: it edits files
  in its edit format (`mode` `code`, the default) or only answers (`ask`), auto-commits, and uses
  the repo map, language servers, memory and MCP tools. MCP tool calls and memory writes of members
  ask for approval exactly like the lead's. Members do not suggest shell commands.
- A member's `llm` object replaces the top-level `llm` settings for that member (it is not merged),
  so an API key for another provider does not leak to a local server.
- In the terminal, member output is printed with a `[teamlead → coder]` header. In ACP mode it
  appears in the editor as the agent's thoughts, their tool calls and edits as usual, and the lead's
  answer as the reply.
- Team mode needs a `lead` with a `prompt` and at least one agent with a `prompt`; persuader stops
  at startup with an error otherwise. Each agent's requests count towards its own
  `--max-tool-calls`.

### Agents at the same time

The lead decides by the task: members it asks in one answer work at the same time, and it asks for what
depends on a result once it has that result. The same holds for subagents and for members that ask others.
You can say in the lead's `prompt` what should run in parallel, for example "Let the reviewer and the tester
work at the same time".

- `parallel-agents` limits how many agents one agent lets work at the same time (default 4). With `1` they work
  one after the other. Tasks for the same member always do, because it keeps one chat history.
- All members work in the same folder. Who edits a file has it until the change is committed; another member
  that wants to edit it waits and then sees the new content. So no change is lost, every commit holds the
  work of one agent, and `/undo` takes the changes back in the order of the commits.
- Files are only protected against edits with persuader's edit tools and edit blocks. Commands and MCP tools can change any
  file, and a build sees what the others have written so far. Work that needs a folder of its own belongs into
  separate tasks or boards with a Git worktree (desktop app).
- Several members may ask for approval at the same time. The questions name the member and are shown one after
  the other in the terminal and the desktop app; the other members go on meanwhile.
- Text of members is not mixed: while one speaks, the text of the others waits.
- A local server such as LM Studio or Lemonade must be set up to answer several requests at once, or they wait
  there. More agents at the same time use up tokens faster.

### Own servers and documents

The lead and every member can have MCP servers and documents that no other agent sees. The agent then has
fewer tools to choose from, and its search finds what belongs to its role:

```jsonc
"agents": {
    "dba": {
        "prompt": "You know the database. Write fast and safe SQL.",
        "mcp_servers": {
            "postgres": { "command": "npx", "args": ["-y", "my-postgres-mcp"] },
        },
        "shared_mcp_servers": false,       // default true: also the servers all agents share
        "shared_docs": true,               // default true: also the documents all agents share
        "knowledge": ["sql", "sap"],       // of these only the ones in docs/sql/ and docs/sap/; default: all
    },
}
```

- `mcp_servers` takes the same entries as the top-level [`mcp_servers`](#mcp-servers). Shared servers are
  the top-level ones, those of `.mcp.json`, `sap_adt` and those of extensions.
- A server name stands for one server in the whole team, because approvals go by name. Two agents may use
  the same name only with the same definition (it is started once); an own server with the name of a shared one is
  not started, and persuader says so.
- Calls of own servers ask for approval like all others.
- Own documents are in `.persuader/team/<agent>/docs/` (project) and `team/<agent>/docs/` next to the user
  config (all projects). Add them on the page "Team" of the desktop app, with
  `/docs add [--global] --agent <name> <path>`, or copy them there. After renaming an agent in the
  config, rename its folder as well.
- `knowledge` names [knowledge areas](#knowledge-areas), the subfolders of `docs/` in which the agent finds
  shared documents.
- `shared_docs` is about documents only: every agent can search the files of the repository, and memory notes
  belong to the whole team.
- The page "Team" of the desktop app draws the team: who leads it, and the prompt, model, MCP tools and
  documents of each agent.

## Kanban boards

On a Kanban board you collect work for a team, and the team works it off by itself. A project can have
several boards and the config several teams; each board is assigned to one team. The boards are on the page
"Boards" of the [desktop app](https://github.com/UXMichael/persuader-workbench), where you create them and their work items.

| Lane             | What it means                                                                   |
|------------------|---------------------------------------------------------------------------------|
| Backlog          | You collect epics, user stories, bugs and tasks here. The team leaves them alone. |
| Ready            | The team takes the top item as soon as it has nothing else to do.               |
| Work in Progress | The team works on it, or it waits for its parts or for you.                     |
| Review           | The team is done. Check the result.                                             |
| Done             | You accepted it. Only you move items here.                                      |

- When an item is too large, the lead splits it into further items. They are the team's plan: they go to the
  front of Ready, and the item they came from goes to Review once all of them are finished. An item can
  have up to 20 parts, and those can be split once more.
- The agents write comments on the item about what they do. Your comments are part of the task: to have
  something changed, comment on it and move the item back to Ready.
- If the team needs an answer from you, the item stays in progress and is marked. The team goes on with the others.
- After an error, such as a server that does not answer, the team stops and the board says why. After a
  restart it goes on with the item it had begun.
- One item is one turn with a fresh context. The team works like in [team mode](#team-mode), which
  does not have to be on: it edits, commits and asks before tool calls by the same rules.
  The board is no way around an approval; to let a team work without you, set [rules](#approvals).

A board belongs to one project, and its team takes everything from there: config, prompts, skills, MCP
servers of `.mcp.json`, extensions, notes and documents. This also holds when it works in a Git worktree, which
has only what was committed when it was created. The page "Projects" of the app shows the boards of all
projects; in the settings of a board you give it to another one.

More teams have a name each and look like `team`, with a `lead` and `agents`:

```jsonc
"teams": {
    "backend": {
        "lead": { "prompt": "Plan the work and let the coder do it, one step after the other." },
        "agents": { "coder": { "prompt": "You write the server in Rust, with tests." } },
    },
    "web": {
        "lead": { "prompt": "Let the designer describe the page before the coder builds it." },
        "agents": {
            "designer": { "prompt": "You design pages. Do not edit files.", "mode": "ask" },
            "coder": { "prompt": "You write React components with stories." },
        },
    },
}
```

The agents' own documents are in `team/<team>.<agent>/docs/` instead of `team/<agent>/docs/`; add them
with `/docs add --agent <team>.<agent> <path>` or on the page "Team".

In the terminal, `persuader --board <board>` works on a board with its team: `/board` shows it, `/board next`
does the next item and `/board watch` waits for new ones until Ctrl-C. `<board>` is the name of its file in
`~/.persuader/boards/<project>/`. Only one team works on a board at a time. A worktree uses the boards and
teams of the main checkout.

## Repository map

When git is available, the tool builds a compact map of the definitions in the tracked files (functions, structs,
classes, traits, and so on). It ranks files with PageRank over cross-file symbol
references and sends the highest-ranked part of the map to the model within a token budget, which
you set with `--map-tokens` (default 1024). Use `--map-tokens 0` to turn the map off.

Definitions are found with tree-sitter for C, C++, Go, Java, JavaScript, Python, Rust and
TypeScript. ABAP files (`*.abap`, as abapGit stores them) are read by a statement scanner that lists
classes, interfaces, `METHODS` with their signature, `TYPES`, `CONSTANTS`, `FORM`s, function modules
and reports; ABAP names match case-insensitively. Other files fall back to a simple regex.

## Git integration

- The tool finds the repository that contains the current directory. Use `--no-git true` to work
  without git.
- `--auto-commits` (default `true`) commits every applied edit. Only the files that changed are
  committed, so anything else you have staged stays staged.
- `--dirty-commits` (default `false`) commits uncommitted changes before the model edits them.
- `--dry-run true` shows the edits without writing any files.

## Options reference

Boolean behavior options take an explicit value, for example `--stream false`. Options with an environment variable can also be set that way.

| Option                                     | Env var                                     | Default                        |
|--------------------------------------------|---------------------------------------------|--------------------------------|
| `--model <MODEL>`                          | `PERSUADER_MODEL`                           | `ollama/qwen2.5-coder:7b`      |
| `--model-metadata-file <FILE>`             | `PERSUADER_MODEL_METADATA_FILE`             | – (see Model metadata)         |
| `--editor-model <MODEL>`                   | `PERSUADER_EDITOR_MODEL`                    | per model                      |
| `--editor-edit-format <FMT>`               | `PERSUADER_EDITOR_EDIT_FORMAT`              | per model                      |
| `--api-key <KEY>`                          | `PERSUADER_API_KEY`                         | –                              |
| `--api-base <URL>`                         | `PERSUADER_API_BASE`                        | –                              |
| `--config <FILE>`                          | –                                           | auto-discovered project config |
| `--init-config`                            | –                                           | create/print user config path  |
| `--prompts-dir <DIR>`                      | `PERSUADER_PROMPTS_DIR`                     | – (see Custom prompts)         |
| `--init-prompts`                           | –                                           | write built-in prompts to edit |
| `--edit-format <FMT>`                      | `PERSUADER_EDIT_FORMAT`                     | per model                      |
| `--chat-mode <MODE>`                       | `PERSUADER_CHAT_MODE`                       | `code`                         |
| `--agent-profile <NAME>`                   | `PERSUADER_AGENT_PROFILE`                   | `none` (see Agent profiles)    |
| `--auto-commits <BOOL>`                    | `PERSUADER_AUTO_COMMITS`                    | `true`                         |
| `--dirty-commits <BOOL>`                   | `PERSUADER_DIRTY_COMMITS`                   | `false`                        |
| `--dry-run <BOOL>`                         | `PERSUADER_DRY_RUN`                         | `false`                        |
| `--no-git <BOOL>`                          | `PERSUADER_NO_GIT`                          | `false`                        |
| `--map-tokens <N>`                         | `PERSUADER_MAP_TOKENS`                      | `1024`                         |
| `-y, --yes-always <BOOL>`                  | `PERSUADER_YES_ALWAYS`                      | `false`                        |
| `--brave <BOOL>`                           | `PERSUADER_BRAVE`                           | `false`                        |
| `-m, --message <TEXT>`                     | `PERSUADER_MESSAGE`                         | –                              |
| `--acp` (also `-acp`)                      | `PERSUADER_ACP`                             | `false` (ACP agent on stdio)   |
| `--read <FILE>` (repeatable)               | –                                           | –                              |
| `--input-history-file <PATH>`              | `PERSUADER_INPUT_HISTORY_FILE`              | `~/.persuader.input.history`   |
| `--chat-history-file <PATH>`               | `PERSUADER_CHAT_HISTORY_FILE`               | `.persuader.chat.history.md`   |
| `--stream <BOOL>`                          | `PERSUADER_STREAM`                          | `true`                         |
| `--pretty <BOOL>`                          | `PERSUADER_PRETTY`                          | `true` (coloured output, logo) |
| `-v, --verbose <BOOL>`                     | `PERSUADER_VERBOSE`                         | `false`                        |
| `--max-reflections <N>`                    | `PERSUADER_MAX_REFLECTIONS`                 | `3`                            |
| `--suggest-shell-commands <BOOL>`          | `PERSUADER_SUGGEST_SHELL_COMMANDS`          | `true`                         |
| `--test-cmd <COMMAND>`                     | `PERSUADER_TEST_CMD`                        | `cargo test` for `/test`       |
| `--auto-test <BOOL>`                       | `PERSUADER_AUTO_TEST`                       | `false`                        |
| `--commit-prompt <TEXT>`                   | `PERSUADER_COMMIT_PROMPT`                   | built-in prompt                |
| `--attribute-commit-message-author <BOOL>` | `PERSUADER_ATTRIBUTE_COMMIT_MESSAGE_AUTHOR` | `false`                        |
| `--chat-language <LANGUAGE>`               | `PERSUADER_CHAT_LANGUAGE`                   | `English`                      |
| `--max-chat-history-tokens <N>`            | `PERSUADER_MAX_CHAT_HISTORY_TOKENS`         | `0` (model budget)             |
| `--show-diffs <BOOL>`                      | `PERSUADER_SHOW_DIFFS`                      | `false`                        |
| `--lazy <BOOL>`                            | –                                           | per model                      |
| `--overeager <BOOL>`                       | –                                           | per model                      |
| `--git-commit-verify <BOOL>`               | `PERSUADER_GIT_COMMIT_VERIFY`               | `true`                         |
| `--timeout <SECONDS>`                      | `PERSUADER_TIMEOUT`                         | `llm.timeout_secs`; MCP 120    |
| `--mcp <BOOL>`                             | `PERSUADER_MCP`                             | `true`                         |
| `--sap-adt <BOOL>`                         | `PERSUADER_SAP_ADT`                         | `false` (`sap_adt.enabled`)    |
| `--sap-adt-url <URL>`                      | `PERSUADER_SAP_ADT_URL`                     | – (`sap_adt.url`)              |
| `--sap-adt-user <USER>`                    | `PERSUADER_SAP_ADT_USER`                    | – (`sap_adt.user`)             |
| `--sap-adt-password <PASSWORD>`            | `PERSUADER_SAP_ADT_PASSWORD`                | – (environment only)           |
| `--sap-adt-client <CLIENT>`                | `PERSUADER_SAP_ADT_CLIENT`                  | system default                 |
| `--sap-adt-language <LANG>`                | `PERSUADER_SAP_ADT_LANGUAGE`                | `EN`                           |
| `--sap-adt-insecure-tls <BOOL>`            | `PERSUADER_SAP_ADT_INSECURE_TLS`            | `false`                        |
| `--sap-adt-edit <BOOL>`                    | `PERSUADER_SAP_ADT_EDIT`                    | `true`                         |
| `--team <BOOL>`                            | `PERSUADER_TEAM`                            | `false` (`team.enabled`)       |
| `--board <BOARD>`                          | `PERSUADER_BOARD`                           | –                              |
| `--add-dir <DIR>`                          | –                                           | – (command line only)          |
| `--lsp <BOOL>`                             | `PERSUADER_LSP`                             | `true`                         |
| `--lsp-timeout <SECONDS>`                  | `PERSUADER_LSP_TIMEOUT`                     | `30`                           |
| `--memory <BOOL>`                          | `PERSUADER_MEMORY`                          | `true`                         |
| `--memory-embedding-model <MODEL>`         | `PERSUADER_MEMORY_EMBEDDING_MODEL`          | `ParaphraseMLMiniLML12V2Q`     |
| `--claude-skills <BOOL>`                   | `PERSUADER_CLAUDE_SKILLS`                   | `true`                         |
| `--claude-mcp <BOOL>`                      | `PERSUADER_CLAUDE_MCP`                      | `true`                         |
| `--extensions <BOOL>`                      | `PERSUADER_EXTENSIONS`                      | `true`                         |
| `--rag <BOOL>`                             | `PERSUADER_RAG`                             | `true`                         |
| `--rag-context-tokens <N>`                 | `PERSUADER_RAG_CONTEXT_TOKENS`              | `1024` (`0`: tool only)        |
| `--project-instructions <BOOL>`            | `PERSUADER_PROJECT_INSTRUCTIONS`            | `true`                         |
| `--agent-tools <BOOL>`                     | `PERSUADER_AGENT_TOOLS`                     | `true`                         |
| `--max-tool-calls <N>`                     | `PERSUADER_MAX_TOOL_CALLS`                  | `25`                           |
| `--max-continuations <N>`                  | `PERSUADER_MAX_CONTINUATIONS`               | `10` (`0`: never)              |
| `--parallel-agents <N>`                    | `PERSUADER_PARALLEL_AGENTS`                 | `4` (`1`: one after the other) |
| `--context-compaction-threshold <F>`       | `PERSUADER_CONTEXT_COMPACTION_THRESHOLD`    | `0.85` (of the context window) |
| `--tool-offload-tokens <N>`                | `PERSUADER_TOOL_OFFLOAD_TOKENS`             | `20000` (`0` disables)         |
| `--encoding <NAME>`                        | `PERSUADER_ENCODING`                        | –                              |

`--timeout` overrides `llm.timeout_secs` for LLM requests and also limits MCP server startup and
tool calls (120 seconds when unset). `--verbose true` reports ignored config keys, model metadata
download problems, custom prompt files and where the context window comes from. `--encoding` is
accepted but does not currently alter behavior. Run `persuader --help` for the full list.

## Files written by the tool

- `.persuader.chat.history.md`: a Markdown log of the conversation, in the current directory.
- `~/.persuader.input.history`: the history of your prompts, used for arrow-key recall.
- The per-user `.persuader.conf.json` described above, created on the first run.
- The prompt files, only when you run `persuader --init-prompts`.
- Memory notes in `.persuader/memory/` (project) and `memory/` next to the user config, see Memory.
- Documents you add with `/docs add` in `.persuader/docs/` (project) and `docs/` next to the user
  config (global), those of team agents in `team/<agent>/docs/` (`team/<team>.<agent>/docs/` for `teams`) at the same places, and the vectors of the semantic search in `~/.persuader/rag/`.
- The tokens and costs of all requests in `~/.persuader/usage/`, see [Tokens and costs](#tokens-and-costs).
- The [Kanban boards](#kanban-boards) of each project in `~/.persuader/boards/`.
- The model library `models.json` next to the user config, only when you save a profile or model in the
  desktop app, which also keeps its own settings there (`gui.json`).
- The LiteLLM model metadata cache in `caches/` next to the user config.
- Offloaded tool output and chat transcripts in a `persuader-context-*` folder in the system temp
  directory, for the length of the session.
- Your choices about the servers of `.mcp.json` files in `~/.persuader/mcp-project-choices.json`.
- The embedding model of the memory search in `~/.persuader/models` and the OAuth sign-ins of MCP
  servers in `~/.persuader/mcp-oauth/` (both under `PERSUADER_STATE_DIR` when it is set).

You may want to add `.persuader.chat.history.md` to your `.gitignore`; `.persuader/memory/` is meant
to be committed if you want to share the notes.

## Project layout

```
crates/persuader-config/  config files, shared with other frontends
  src/lib.rs       locations, loading and merging (also legacy TOML)
  src/jsonc.rs     JSON with comments and trailing commas
  src/edit.rs      changes single values and keeps comments
crates/persuader-boards/  Kanban boards: lanes, rules and files, shared with other frontends
crates/persuader-models/  what is known about models, shared with other frontends
  src/library.rs   `models.json`: provider profiles, own models and prices
  src/info.rs      LiteLLM's model database: download, cache, lookup
  src/alias.rs     model aliases such as `sonnet`
  src/config.rs    the `llm` object of the config
  src/providers.rs names, addresses and API key variables of the providers (`providers.json`)
  src/price.rs     what a request costs
src/
  main.rs          entry point: startup wiring, interactive loop, follow-ups
  acp/             Agent Client Protocol mode (`--acp`) for editors
    rpc.rs         newline-delimited JSON-RPC transport on stdin/stdout
  cli/             terminal front end
    args.rs        command-line options (clap)
    config.rs      merged config to options, `llm` object, precedence
    spinner.rs     "Thinking" spinner while waiting for the model
    io.rs          terminal input/output, completion, history
    commands.rs    slash-command parsing, glob expansion and handlers
    shell.rs       running /run, /test and suggested shell commands
    approver.rs    console confirmation of MCP tool calls
    errors.rs      user-facing descriptions of request errors
  llm/             LLM backend trait, adk-rust backend, provider routing, test mock, tool-call parsing
    models.rs      model aliases and per-model settings
    model_info.rs  model metadata (context windows) from litellm and providers
    claude_cli.rs  `claude-cli/<model>`: Claude through the Claude Code CLI (subscription)
  team/            team mode and subagents: config, lead and members, the `team_ask` tool
  boards.rs        a team works on a Kanban board (`--board`)
  folders.rs       folders opened besides the project (`--add-dir`)
  tools/           Toolbox: one entry point to offer and run tools, approval policy
    builtin/       built-in tools (read_offloaded_context, memory_read/search, semantic_search,
                   lsp_*, read_file, find_files, search_text, run_command, fetch_url,
                   update_todos)
  lsp/             language servers: client (JSON-RPC over stdio), server list/config, diagnostics
  mcp/             MCP server config and connection manager (external tool provider)
    sap_adt/       integrated SAP ADT MCP server: ADT HTTP client, ABAP tools
    project.rs     servers of Claude's `.mcp.json` and the user's choices about them
    oauth.rs       OAuth sign-in for `mcp_servers` entries (browser login, token cache)
    sse.rs         legacy SSE client transport
  context/         tool-output offloading and context compaction
    embeddings.rs  local embeddings (fastembed) and vector cache of the memory search
    rag.rs         semantic search over code, docs and documents (minimal RAG)
    history.rs     chat history summarization
    trim.rs        removes reasoning and old edits from earlier replies
    memory.rs      memory notes across sessions (index, read, search, write)
    skills.rs      Claude's skills (index, `skill` tool, placeholders)
  repo/            git integration
    map.rs         tree-sitter / regex tag extraction and PageRank repo map
    map/abap.rs    ABAP definitions for the repo map (statement scanner)
  coders/          Coder loop and the diff / whole / udiff edit formats
  profiles.rs      agent profiles: model, mode, instructions and rules under a name
  prompts.rs       prompt loading: built-in defaults and user prompt files
  prompts/         built-in prompt texts (*.txt), examples in prompts/examples/
  utils.rs         helpers
  live_tests.rs    ignored integration tests against real servers (`cargo live-test`)
config/
  persuader.conf.json         default user config (copied on first run)
  persuader.conf.schema.json  JSON Schema of the config
docs/oauth/        OAuth Client ID Metadata Document of persuader (GitHub Pages)
```

## License

Copyright 2026 UXMichael. Licensed under the [Apache License, Version 2.0](LICENSE), like
[aider](https://github.com/aider-AI/aider), which persuader is a port of. Adapted code of
other projects is listed with its license in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
