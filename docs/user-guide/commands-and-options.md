# Commands and options

A reference of what you can type in the chat, what you can pass to `persuader` on the command line,
and the files it writes. Everything here also works in [editors](editor-integration.md) and the
[desktop app](https://github.com/UXMichael/persuader-workbench), except the commands marked as terminal-only.

## In-chat commands

Press Tab to complete command names and file paths.

### Files in the chat

| Command | Description |
|---------|-------------|
| `/add <files/globs>` | Add files to the chat (supports `*`, `?`, `**`, e.g. `src/**/*.rs`) |
| `/read-only <files>` | Add files as read-only context |
| `/drop <files>` | Remove files from the chat |
| `/ls` | List the files in the chat |

### Conversation

| Command | Description |
|---------|-------------|
| `/clear` | Clear the conversation history (keep the files) |
| `/reset` | Clear the history and drop all files |
| `/tokens` | Show the estimated context size (files, history, tools) and usage |
| `/undo` | Take back the last edit of this session: files and commit (repeatable) |
| `/diff` | Show the working-tree diff |
| `/commit [message]` | Commit all dirty files |

### Running things

| Command | Description |
|---------|-------------|
| `/run <command>` | Run a shell command (asks for confirmation first) |
| `/test [command]` | Run tests (default `cargo test`) |
| `/git <args>` | Run a git command in the repository |

These three need a terminal and are not offered to editors.

### Model, mode and profile

| Command | Description |
|---------|-------------|
| `/ask`, `/code`, `/architect` | Switch the chat mode |
| `/chat-mode [mode]` | Show or set the chat mode |
| `/model [name]` | Show or switch the main model |
| `/profile [name\|none]` | Show or choose the [agent profile](tools-and-approvals.md) |
| `/brave [on\|off]` | Toggle brave mode (tool calls run without confirmation) |

`/brave` needs a terminal and is not offered to editors.

### Project knowledge

| Command | Description |
|---------|-------------|
| `/map`, `/map-refresh` | Print the repository map |
| `/memory [query]` | List the memory notes, or search them by meaning |
| `/remember [--user] <text>` | Save a memory note (project, or user with `--user`) |
| `/forget <name>` | Delete a memory note |
| `/docs [add\|remove\|search]` | List, add (`--global` for all projects), remove or search documents; `--agent <name>` for those of a team agent, `--area <name>` for a [knowledge area](knowledge.md#knowledge-areas) |
| `/skills` | List the skills of the project, your personal ones and those of extensions |
| `/<skill> [arguments]` | Use a skill |

### Servers and extensions

| Command | Description |
|---------|-------------|
| `/mcp [reset]` | List connected MCP servers and their tools; `reset` forgets the choices about `.mcp.json` |
| `/extensions [command]` | List, install, allow, switch off or remove extensions |
| `/lsp` | Show the installed and running language servers |

### Board and session

| Command | Description |
|---------|-------------|
| `/board [next\|watch]` | Show the Kanban board of `--board`; `next` lets the team do the next work item, `watch` all that become ready |
| `/help` | List the commands |
| `/exit`, `/quit` | Leave (Ctrl-C and Ctrl-D also work) |

`/exit`, `/quit` and `/board watch` work only in the terminal.

## Options reference

Boolean options take an explicit value, for example `--stream false`. Options with an environment
variable can also be set that way. The config keys behind them are described in
[Configuration](configuration.md); the CLI always wins over the environment and the config files.

### Model and provider

| Option | Env var | Default |
|--------|---------|---------|
| `--model <MODEL>` | `PERSUADER_MODEL` | `ollama/qwen2.5-coder:7b` |
| `--model-metadata-file <FILE>` | `PERSUADER_MODEL_METADATA_FILE` | – |
| `--editor-model <MODEL>` | `PERSUADER_EDITOR_MODEL` | per model |
| `--editor-edit-format <FMT>` | `PERSUADER_EDITOR_EDIT_FORMAT` | per model |
| `--api-key <KEY>` | `PERSUADER_API_KEY` | – |
| `--api-base <URL>` | `PERSUADER_API_BASE` | – |
| `--timeout <SECONDS>` | `PERSUADER_TIMEOUT` | `llm.timeout_secs`; MCP 120 |
| `--stream <BOOL>` | `PERSUADER_STREAM` | `true` |
| `--chat-language <LANGUAGE>` | `PERSUADER_CHAT_LANGUAGE` | `English` |

### Config, prompts and output

| Option | Env var | Default |
|--------|---------|---------|
| `--config <FILE>` | – | auto-discovered project config |
| `--init-config` | – | create/print user config path |
| `--prompts-dir <DIR>` | `PERSUADER_PROMPTS_DIR` | – |
| `--init-prompts` | – | write built-in prompts to edit |
| `--pretty <BOOL>` | `PERSUADER_PRETTY` | `true` (coloured output, logo) |
| `-v, --verbose <BOOL>` | `PERSUADER_VERBOSE` | `false` |
| `--encoding <NAME>` | `PERSUADER_ENCODING` | – (accepted, no effect today) |

### Chat and edits

| Option | Env var | Default |
|--------|---------|---------|
| `--edit-format <FMT>` | `PERSUADER_EDIT_FORMAT` | per model |
| `--chat-mode <MODE>` | `PERSUADER_CHAT_MODE` | `code` |
| `--agent-profile <NAME>` | `PERSUADER_AGENT_PROFILE` | `none` |
| `--auto-commits <BOOL>` | `PERSUADER_AUTO_COMMITS` | `true` |
| `--dirty-commits <BOOL>` | `PERSUADER_DIRTY_COMMITS` | `false` |
| `--dry-run <BOOL>` | `PERSUADER_DRY_RUN` | `false` |
| `--no-git <BOOL>` | `PERSUADER_NO_GIT` | `false` |
| `--show-diffs <BOOL>` | `PERSUADER_SHOW_DIFFS` | `false` |
| `--commit-prompt <TEXT>` | `PERSUADER_COMMIT_PROMPT` | built-in prompt |
| `--attribute-commit-message-author <BOOL>` | `PERSUADER_ATTRIBUTE_COMMIT_MESSAGE_AUTHOR` | `false` |
| `--git-commit-verify <BOOL>` | `PERSUADER_GIT_COMMIT_VERIFY` | `true` |
| `--map-tokens <N>` | `PERSUADER_MAP_TOKENS` | `1024` |
| `--max-chat-history-tokens <N>` | `PERSUADER_MAX_CHAT_HISTORY_TOKENS` | `0` (model budget) |
| `--context-compaction-threshold <F>` | `PERSUADER_CONTEXT_COMPACTION_THRESHOLD` | `0.85` |
| `--max-reflections <N>` | `PERSUADER_MAX_REFLECTIONS` | `3` |
| `--suggest-shell-commands <BOOL>` | `PERSUADER_SUGGEST_SHELL_COMMANDS` | `true` |
| `--test-cmd <COMMAND>` | `PERSUADER_TEST_CMD` | `cargo test` for `/test` |
| `--auto-test <BOOL>` | `PERSUADER_AUTO_TEST` | `false` |

### Approvals and tools

| Option | Env var | Default |
|--------|---------|---------|
| `-y, --yes-always <BOOL>` | `PERSUADER_YES_ALWAYS` | `false` |
| `--brave <BOOL>` | `PERSUADER_BRAVE` | `false` |
| `--agent-tools <BOOL>` | `PERSUADER_AGENT_TOOLS` | `true` |
| `--max-tool-calls <N>` | `PERSUADER_MAX_TOOL_CALLS` | `25` |
| `--max-continuations <N>` | `PERSUADER_MAX_CONTINUATIONS` | `10` (`0`: never) |
| `--tool-offload-tokens <N>` | `PERSUADER_TOOL_OFFLOAD_TOKENS` | `20000` (`0` disables) |
| `--mcp <BOOL>` | `PERSUADER_MCP` | `true` |
| `--extensions <BOOL>` | `PERSUADER_EXTENSIONS` | `true` |
| `--claude-mcp <BOOL>` | `PERSUADER_CLAUDE_MCP` | `true` |
| `--lsp <BOOL>` | `PERSUADER_LSP` | `true` |
| `--lsp-timeout <SECONDS>` | `PERSUADER_LSP_TIMEOUT` | `30` |

### Knowledge and search

| Option | Env var | Default |
|--------|---------|---------|
| `--memory <BOOL>` | `PERSUADER_MEMORY` | `true` |
| `--memory-embedding-model <MODEL>` | `PERSUADER_MEMORY_EMBEDDING_MODEL` | `ParaphraseMLMiniLML12V2Q` |
| `--claude-skills <BOOL>` | `PERSUADER_CLAUDE_SKILLS` | `true` |
| `--rag <BOOL>` | `PERSUADER_RAG` | `true` |
| `--rag-context-tokens <N>` | `PERSUADER_RAG_CONTEXT_TOKENS` | `1024` (`0`: tool only) |
| `--project-instructions <BOOL>` | `PERSUADER_PROJECT_INSTRUCTIONS` | `true` |

### Team, board and SAP ADT

| Option | Env var | Default |
|--------|---------|---------|
| `--team <BOOL>` | `PERSUADER_TEAM` | `false` (`team.enabled`) |
| `--board <BOARD>` | `PERSUADER_BOARD` | – |
| `--sap-adt <BOOL>` | `PERSUADER_SAP_ADT` | `false` (`sap_adt.enabled`) |
| `--sap-adt-url <URL>` | `PERSUADER_SAP_ADT_URL` | – |
| `--sap-adt-user <USER>` | `PERSUADER_SAP_ADT_USER` | – |
| `--sap-adt-password <PASSWORD>` | `PERSUADER_SAP_ADT_PASSWORD` | – (environment only) |
| `--sap-adt-client <CLIENT>` | `PERSUADER_SAP_ADT_CLIENT` | system default |
| `--sap-adt-language <LANG>` | `PERSUADER_SAP_ADT_LANGUAGE` | `EN` |
| `--sap-adt-insecure-tls <BOOL>` | `PERSUADER_SAP_ADT_INSECURE_TLS` | `false` |
| `--sap-adt-edit <BOOL>` | `PERSUADER_SAP_ADT_EDIT` | `true` |

### Starting persuader

| Option | Env var | Default |
|--------|---------|---------|
| `-m, --message <TEXT>` | `PERSUADER_MESSAGE` | – (one-shot mode) |
| `--acp` (also `-acp`) | `PERSUADER_ACP` | `false` (ACP agent on stdio) |
| `--read <FILE>` (repeatable) | – | – |
| `--input-history-file <PATH>` | `PERSUADER_INPUT_HISTORY_FILE` | `~/.persuader.input.history` |
| `--chat-history-file <PATH>` | `PERSUADER_CHAT_HISTORY_FILE` | `.persuader.chat.history.md` |
| `--lazy <BOOL>` / `--overeager <BOOL>` | – | per model |

`--verbose true` reports ignored config keys, model metadata download problems, custom prompt files
and where the context window comes from. Run `persuader --help` for the full list.

## Files written by the tool

| Where | What |
|-------|------|
| `.persuader.chat.history.md` | Markdown log of the conversation, in the current directory |
| `~/.persuader.input.history` | History of your prompts, for arrow-key recall |
| `.persuader.conf.json` (user config) | Created on the first run |
| `models.json`, `gui.json` | Model library and the desktop app's own settings, next to the user config |
| `caches/` | LiteLLM model metadata cache, next to the user config |
| `.persuader/memory/`, `memory/` | [Memory notes](knowledge.md) of the project and of the user |
| `.persuader/docs/`, `docs/` | Documents you added with `/docs add`; team agents in `team/<agent>/docs/` |
| `~/.persuader/rag/` | Vectors of the semantic search in the repository, per project |
| `~/.persuader/knowledge/` | Databases of your documents and memory notes, global and per project; built again when deleted |
| `~/.persuader/models` | The embedding model of the memory search |
| `~/.persuader/usage/` | Tokens and costs of all requests |
| `~/.persuader/boards/` | The Kanban boards of each project |
| `~/.persuader/sessions/` | Stored ACP sessions |
| `~/.persuader/mcp-oauth/` | OAuth sign-ins of MCP servers |
| `~/.persuader/mcp-project-choices.json` | Your choices about the servers of `.mcp.json` files |
| temp folder `persuader-context-*` | Offloaded tool output and chat transcripts, for the session |

`PERSUADER_STATE_DIR` moves `~/.persuader` elsewhere. You may want to add
`.persuader.chat.history.md` to your `.gitignore`; `.persuader/memory/` is meant to be committed if
you want to share the notes.

## Next steps

- How the options relate to the config files: [Configuration](configuration.md).
- What asks for approval before it runs: [Tools and approvals](tools-and-approvals.md).
- Back to the [index](README.md).