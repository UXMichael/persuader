# Models

## Choosing a model

Choose a model with `--model` or `/model` during a session. The default is
`ollama/qwen2.5-coder:7b`, a local model that needs no API key: install
[Ollama](https://ollama.com), run `ollama pull qwen2.5-coder:7b`, and persuader reaches it at
`http://localhost:11434`.

Model ids follow the `<provider>/<model>` pattern of
[liter-llm](https://crates.io/crates/liter-llm); the provider names come from its
[provider registry](https://github.com/xberg-io/liter-llm/blob/main/schemas/providers.json).
Built-in aliases save typing:

| Alias | Model |
|-------|-------|
| `sonnet` | `anthropic/claude-sonnet-4-6` |
| `opus` | `anthropic/claude-opus-4-7` |
| `haiku` | `anthropic/claude-haiku-4-5` |
| `4o`, `gpt4o` | `gpt-4o` |
| `4o-mini`, `mini` | `gpt-4o-mini` |
| `deepseek` | `deepseek/deepseek-chat` |
| `r1`, `deepseek-r1` | `deepseek/deepseek-reasoner` |
| `flash` | `gemini/gemini-flash-latest` |
| `grok`, `grok3` | `xai/grok-3-beta` |
| `claude-cli/sonnet`, `claude-cli/opus`, ... | Claude through the Claude Code CLI |

The full table is in the [README](../../README.md#models). Names that start with `claude-`,
`deepseek-` or `gemini-` get their provider prefix added automatically; any `provider/model` name is
passed through unchanged.

persuader needs only one model: the selected model also writes commit messages and summarizes long
chat histories. For models it does not know, the edit format defaults to `whole`; set
`--edit-format diff` for capable ones.

## Claude subscription without an API key

Models with the `claude-cli/` prefix run through the
[Claude Code CLI](https://docs.anthropic.com/en/docs/claude-code) instead of an API: `claude -p` is
started with your prompt, so the request is billed to your Claude subscription. You need the `claude`
CLI installed and logged in; no API key is involved.

## Model library: provider profiles, own models and prices

`models.json` next to the user config holds what the terminal and the desktop app share about models.
The desktop app's page "Models" edits it, or you edit the file directly (it is JSON with comments):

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
  `--model work/gpt-5` or `/model box/qwen3-coder-30b`. Several accounts of one provider work next to
  each other, and `/model` changes between them.
- `api_key_env` names the environment variable with the API key; the key itself never belongs in this
  file. Without it the provider's usual variable is used, but not when the profile has a `base_url`,
  so a key never goes to another server.
- `models` describes models that the metadata does not know, or corrects it: `context_window` and
  `max_output_tokens` in tokens, `input_price` and `output_price` in USD per million tokens.

## Tokens and costs

After each answer persuader shows the tokens and the estimated costs of the answer and the session.
Counted are all requests: also commit messages, history summaries and the members of a team.

- Prices come from the model library, else from the model metadata (below). Servers with their own
  `base_url` have no known prices: enter them in the library. `claude-cli` models belong to your
  subscription and have no price.
- When the server does not report tokens, they are estimated ("about"). Failed or cancelled requests
  are not counted.
- Every request is logged in `~/.persuader/usage/<year>-<month>.jsonl` (`PERSUADER_STATE_DIR`): time,
  project folder, session, model, tokens and costs — nothing of the conversation. The desktop app
  sums them up on the page *Usage*. You can delete the files at any time.

## Model metadata and context window

persuader reads model metadata (context window, output limits, prices) from LiteLLM's
[`model_prices_and_context_window.json`](https://raw.githubusercontent.com/BerriAI/litellm/refs/heads/main/model_prices_and_context_window.json).
The file is downloaded once a day and cached next to the user config; offline, the cached copy (or a
name-based estimate) is used.

Models LiteLLM does not know — most local models — can be described in
`.persuader.model.metadata.json`, read from your home directory, the Git root and the current
directory, plus the file given with `--model-metadata-file`:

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

If the provider reports its context window, that value wins. With `--api-base` (and for `openrouter/`
models) persuader asks the server at startup (llama.cpp `/props`, OpenAI-compatible `/v1/models`, LM
Studio, Ollama); `--verbose` shows which value is used.

## When the chat gets too long

The context window bounds the chat history. `/tokens` shows the current value and how much goes to
files, history and tool definitions. When the chat crosses `context-compaction-threshold`, earlier
replies are trimmed first without an LLM call: reasoning is removed and long SEARCH/REPLACE blocks,
diffs and code blocks become one-line notes. Only if that is not enough is the history summarized.

A request that does not fit is made smaller step by step and retried: trim old replies, summarize the
history, shorten tool definitions, drop the repository map, and only after the server rejected the
request, remove files added in earlier turns (largest first). If nothing is left to remove, persuader
reports the sizes and suggests what to reduce.

## Next steps

- How the model's edits reach your files: [Chat and edits](chat-and-edits.md).
- Let the model work on its own with [tools and approvals](tools-and-approvals.md).