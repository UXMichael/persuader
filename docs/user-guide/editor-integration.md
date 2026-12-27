# Editor integration

persuader is a terminal program, but it also runs inside your editor as an
[ACP agent](https://agentclientprotocol.com): the editor starts `persuader --acp` as a subprocess
and talks JSON-RPC on stdin/stdout. Every chat in the editor is a session with its own working
directory, git repository and chat history, so edits, auto-commits, the repository map and MCP tools
work as in the terminal.

## Setting up an editor

Any editor with ACP support can use it — for example JetBrains IDEs (RustRover, IntelliJ IDEA, ...),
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

All options work as usual: pass them in `args` or in `env` (`PERSUADER_*`), or keep them in the
config files — persuader reads the user config and the `.persuader.conf.json` of the directory the
editor starts it in (normally the project).

## What the editor shows

- Replies stream into the editor; each edit shows up as a diff, and auto-commits work as in the
  terminal.
- The steps of `update_todos` arrive as a plan.
- Editors that support `usage_update` show how full the context window is and what the session has
  cost; the tokens and costs of an answer follow it in `_meta.persuader.usage`.
- [Slash commands](commands-and-options.md) are offered to the editor, except those that need a
  terminal: `/run`, `/test`, `/git`, `/brave` and `/exit`.
- stdout is reserved for the protocol; warnings go to stderr, which editors show in their agent logs.
  Suggested shell commands and `--auto-test` are not available in ACP mode.

## Approval in the editor

MCP tool calls, `fetch_url` and `memory_write` ask in the editor (*Allow*, *Always allow* for the
rest of the session, *Reject*) unless your [approval rules](tools-and-approvals.md), `--yes-always`
or `--brave` decide. `run_command` asks every time, without *Always allow*. The question carries the
kind of the call and, for an edit, its diff.

MCP servers the editor passes along (for example the IDE's own MCP server) are connected in addition
to `mcp_servers`; a config entry with the same name wins. Servers of the project's `.mcp.json` and
new or changed [extensions](mcp-and-extensions.md) are asked for with the first message, because
only then the editor knows the session.

## Modes, models and profiles

- The chat modes `code`, `ask` and `architect` are offered as session modes. In architect mode the
  editor asks whether the editor model should implement the plan.
- The model of a chat can be changed in editors that support session config options; offered are the
  configured model and the models of the [model library](../../README.md#model-library-provider-profiles-own-models-and-prices).
  The choice lasts for that chat and changes no config file.
- [Agent profiles](../../README.md#agent-profiles) from the config are a session config option, too.
- In [team mode](teams-and-boards.md) every session gets its own team. The members' work shows up as
  the agent's thoughts, and their tool calls ask for approval in the editor like the lead's.

## Stored sessions

Sessions are stored in `~/.persuader/sessions/` (`PERSUADER_STATE_DIR`), so editors that support it
can list, continue and delete them. A continued session has its messages, mode and files again, but
not its undo steps, "Always allow" decisions or the team members' memory of it. The files hold the
whole conversation including diffs; the latest 100 sessions are kept, of long ones the last 4 MB.

## Extension methods

What ACP itself lacks, persuader adds as extension methods, which clients such as the desktop app
use:

- `_persuader/files/list`, `add`, `drop` and `project`: list, add, protect and drop the files in the
  chat.
- `_persuader/undo/next` and `run`: take back edits.
- `_persuader/memory/*` and `_persuader/docs/*`: manage [memory notes and documents](knowledge.md).
- `_persuader/team/get`: describes the team with prompts, servers and documents, also when team mode
  is off; `team` names another team of the config, `teams` in the result are the names of all.

## The desktop app

The [desktop app](https://github.com/UXMichael/persuader-workbench) is an ACP client like your editor: everything beyond the config
files goes through `persuader --acp`, never around it. That is why its chat, undo, files, notes,
documents and team pages behave exactly like an editor session.

## Next steps

- Which tools ask first and how to write rules: [Tools and approvals](tools-and-approvals.md).
- Notes, documents and skills the editor can manage: [Knowledge](knowledge.md).
- All commands and options: [Commands and options](commands-and-options.md).