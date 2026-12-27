# Tools and approvals

## Agent tools

The model can look at the project, run commands and read web pages with built-in tools, in the
terminal, in the desktop app and in editors:

| Tool | What it does | Asks first |
|------|--------------|------------|
| `read_file` | reads a file of the project, or a range of its lines | only for private files |
| `find_files` | lists files by glob, e.g. `src/**/*.ts` | no |
| `search_text` | searches the project's files with a regular expression | no |
| `edit_file` | replaces text in a file of the project | yes |
| `write_file` | creates a file of the project or replaces its content | yes |
| `run_command` | runs a shell command in the project folder, e.g. a build or test | **always** |
| `fetch_url` | reads a web page (as Markdown) or a text file from the web | yes |
| `update_todos` | shows you the steps of a longer task and how far it is | no |

- The file tools never leave the project folder, not through symlinks either. Files that Git ignores,
  `.env` files and `.git` count as private: finding and searching skip them, and reading one asks.
- `run_command` asks for every single command, also with `--yes-always true` and in brave mode, unless
  one of your own patterns allows it. It uses `bash` (or `sh`) on Linux and macOS and PowerShell on
  Windows. Commands get no input and are stopped with everything they started after 120 seconds,
  unless the model asks for more time (at most 30 minutes). What a command changes is not committed
  and cannot be undone with `/undo`.
- `fetch_url` asks like an MCP tool, so `--yes-always` and brave mode cover it.
- `edit_file` and `write_file` show the change before they write it, and are only offered in code
  mode. The edits of one answer are one commit and one step for `/undo`. The model can still make
  edits in its reply with its [edit format](chat-and-edits.md#edit-formats), which do not ask.
- `update_todos` keeps one list per chat: above the message field in the desktop app, as the agent's
  plan in editors and as lines in the terminal. When the model ends its reply although steps are
  open, persuader asks it to go on, up to `max-continuations` times (default 10, `0` never).
- `"agent-tools": false` (or `--agent-tools false`) turns these tools off, for example for a small
  local model that gets confused by them.

## Approvals

The config section `approvals` sets for each tool whether it asks. In the desktop app it is the page
*Tools and approvals*.

```jsonc
"approvals": {
    "tools": {
        "edit_file": "always",           // runs without a question
        "edit_file migrations/*": "ask", // but not for these files
        "fetch_url docs.rs": "always",   // one server
        "idea/*": "never"                // the tools of an MCP server
    },
    "allow_commands": ["cargo test *", "git status"],
    "deny_commands": ["git push *"]
}
```

- `always` runs the tool, `ask` asks — also with `--yes-always` and in brave mode — and `never` does
  not offer the tool to the model. Tools without a rule behave as in the table above.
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

- Choose a profile for the open chat with `/profile reviewer` (`/profile none` for none), in the chat
  of the desktop app or in an editor that supports session config options. A stored chat keeps its
  profile.
- The model and the mode of the start profile win over `model` and `chat-mode` in the config files,
  and `--model` and `--chat-mode` win over the profile.
- `prompt` is added to the system prompt; it does not replace it.
- `approvals` has the form of the section above and comes on top of it. `"*": "never"` with rules for
  single tools gives the profile only these tools.
- `knowledge` names the [knowledge areas](knowledge.md#knowledge-areas) in which the profile finds your
  documents.
- Only the mode `ask` makes sure that a profile edits nothing. The rules about `edit_file` and
  `write_file` do not cover edits the model writes in its answer.
- A project config can add profiles and name the one to start with, but like everywhere it can only
  make the rules stricter.

**Subagents:** with `"subagent": true` the model can hand a task to the profile — for example a review
or a search through many files — and gets only the result. A subagent has its own chat history and
context window, uses the model of the chat if the profile names none, works with the rules of its
profile, asks you like the chat does, and edits files only if both its own mode and that of the chat
are `code`. In [team mode](teams-and-boards.md) the members of the team take the place of the
subagents.

## Next steps

- Tools from outside: [MCP servers and extensions](mcp-and-extensions.md).
- Several agents working together: [Teams and Kanban boards](teams-and-boards.md).