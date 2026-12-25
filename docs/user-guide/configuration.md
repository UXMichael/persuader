# Configuration

## Config files

persuader reads JSON with comments (JSONC, as in VS Code): `//` and `/* */` comments and trailing
commas are allowed. The JSON Schema
[`config/persuader.conf.schema.json`](../../config/persuader.conf.schema.json) describes every key,
so your editor completes keys and flags typos.

There are two kinds of config files:

- **User config** — created on the first run, a copy of
  [`config/persuader.conf.json`](../../config/persuader.conf.json):

  | Platform | Path |
  |----------|------|
  | Linux    | `$XDG_CONFIG_HOME/persuader/.persuader.conf.json`, or `~/.config/persuader/.persuader.conf.json` |
  | macOS    | `~/Library/Application Support/persuader/.persuader.conf.json` |
  | Windows  | `%APPDATA%\persuader\.persuader.conf.json` |

  `PERSUADER_RUST_CONFIG_DIR` overrides the config directory on any platform.
  `persuader --init-config` creates the file before the first normal run and prints its path; it
  never overwrites an existing file.

- **Project config** — `.persuader.conf.json` at the Git root or in the current directory (the
  current-directory file wins). `--config PATH` loads that file instead of the automatically
  discovered ones. Objects are merged key by key.

In a linked Git worktree that has no project config, persuader uses the one of the main checkout;
the same goes for `.persuader/memory/`, `.persuader/docs/`, `.persuader/prompts/` and
`.persuader.model.metadata.json`.

## Precedence

From strongest to weakest:

1. Command-line options
2. Environment variables (`PERSUADER_*`, one per option)
3. Project config (`.persuader.conf.json`)
4. User default config

Unsupported keys are ignored and listed when verbose output is enabled (`--verbose true`).

A project config can come from someone else, so it can only make things **stricter**: approval
rules such as `always` and `allow_commands` count only in the user config or a file named with
`--config`.

## Structure

Top-level keys are named like the command-line options: `"map-tokens"` sets `--map-tokens`. The
`llm` object is liter-llm's own client configuration with the same keys, units and defaults:
`model`, `api_key`, `base_url`, `model_hint`, `timeout_secs` (60), `connect_timeout_secs` (10),
`max_retries` (3), `load_env` (true), `temperature`, `max_tokens`, `headers`, `providers`,
`bedrock`. A top-level `model` or `--model` takes precedence over `llm.model`.

Example — a project that uses a local model and adds files to the chat:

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

## API keys

LLM requests go through [liter-llm](https://crates.io/crates/liter-llm). Set the environment
variable for your provider:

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

You can also pass a key and endpoint directly, for example for an OpenAI-compatible server:

```sh
persuader --api-key <KEY> --api-base http://localhost:8000/v1 --model openai/my-model
```

If no key is found, the tool still starts; the error with a hint about the missing key appears when
the first request is sent.

**Never commit secrets.** API keys come from environment variables or `--api-key`. OAuth tokens of
MCP servers live in `~/.persuader/mcp-oauth/`, never in the repository.

## Claude subscription without an API key

With a Claude subscription (Pro, Max, ...) you can use Claude without an API key through the
[Claude Code CLI](https://code.claude.com/docs/en/setup): install it, run `claude` once and sign in
with `/login`, then choose a `claude-cli` model:

```sh
persuader --model claude-cli/sonnet     # or claude-cli/opus, claude-cli/haiku, claude-cli/<full name>
```

persuader starts the unmodified `claude` binary (`claude -p`) for every request, so the usage
counts against your subscription limits. Claude Code serves only as the transport: its own tools,
MCP servers, slash commands and session files are switched off. persuader's tools keep working and
still ask for approval. Each request starts a new `claude` process, which adds a few seconds.

## Environment variables

Every command-line option with an environment variable is listed in the
[options reference](commands-and-options.md). The most important ones:

| Variable | Sets |
|----------|------|
| `PERSUADER_MODEL` | `--model` |
| `PERSUADER_API_KEY` | `--api-key` |
| `PERSUADER_API_BASE` | `--api-base` |
| `PERSUADER_RUST_CONFIG_DIR` | the config directory |
| `PERSUADER_STATE_DIR` | `~/.persuader` (usage log, OAuth tokens, boards, sessions, ...) |
| `PERSUADER_TEAM` | `--team` |
| `PERSUADER_SAP_ADT_PASSWORD` | the SAP ADT password (environment only, never in a config file) |

## Related topics

- [Models](models.md) — model library, aliases, prices
- [Tools and approvals](tools-and-approvals.md) — the `approvals` config section
- [Commands and options](commands-and-options.md) — the full option table