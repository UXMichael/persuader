# Creating extensions

An extension is a folder with a file `extension.json`. It can give the agent tools, instructions, agent profiles and
checks, which users install, allow and switch off together. This page shows how to build one, test it and pass it on. How to use
extensions of others is in [MCP servers and extensions](mcp-and-extensions.md#extensions).

Everything here is part of a complete example that you can install and copy:
[`todo-kit`](../../crates/persuader-extensions/examples/todo-kit).

## What you need

- A text editor. Commands, skills, agent profiles and prompts are only text.
- For tools (MCP servers) and hooks: any language whose programs read standard input and write standard output. The
  examples use Node.js. What you use, your users must have installed, too, so name it in `requires`.
- For hooks without access to the computer: a language that builds WebAssembly components, for example Rust.

## Choose the parts

| You want to | Use | Terminal and editors (ACP) | Desktop app (persuader-workbench) |
|---|---|---|---|
| give the agent new tools or data | [MCP server](#tools-an-mcp-server) | yes | yes, but without OAuth and the old SSE transport |
| offer a role with its own prompt, model and rules | [agent profile](#agent-profile) | yes | yes |
| save a request that you type often | [command](#command) | yes | no |
| explain how something is done, read only when needed | [skill](#skill) | yes | no |
| stop or change calls of tools, or check their results | [hook](#hooks) | yes | no, see below |
| change the built-in instructions of persuader | [prompts](#prompts) | yes | no |

Hooks do not run in the desktop app. Where a `before_tool` hook would check a tool, the app asks the user before each call
instead. For an `after_tool` hook there is no such replacement: **results are not checked there**. A runner of a
persuader-server uses no extensions at all.

## Your first extension

This one has a single command and takes two files:

```
hello-kit/
  extension.json
  commands/explain.md
```

`extension.json`:

```json
{
  "name": "hello-kit",
  "version": "1.0.0",
  "description": "Explains files in simple words"
}
```

`commands/explain.md`:

```markdown
---
description: Explain a file in simple words
argument-hint: "<file>"
---
Explain $ARGUMENTS to somebody who is new to this project. Start with what it is for. Do not change any files.
```

Install it from its folder, allow it, and use it:

```
/extensions install /path/to/hello-kit
/extensions enable hello-kit
/explain src/main.rs
```

`/extensions install --project ...` installs it into `.persuader/extensions/` of the project instead, where you can commit
it for everyone who works on it.

## The manifest

`extension.json` is JSON and may have comments.

| Key | Meaning |
|---|---|
| `name` | Required. Begins with a lower case letter; lower case letters, digits and hyphens; at most 40 characters |
| `version`, `description`, `author` | Shown to users |
| `homepage` | Shown to users, begins with `https://` |
| `requires` | What must be installed, for example `"Node.js 18 or later"`. Only shown, not checked |
| `mcp_servers` | [Tools](#tools-an-mcp-server) |
| `profiles` | [Agent profiles](#agent-profile) |
| `hooks` | [Hooks](#hooks) |

Commands, skills and prompts are not in the manifest; persuader finds them in the folders `commands/`, `skills/` and
`prompts/`. An unknown key has no effect, and `/extensions show <name>` names it, which helps to find typing mistakes. Unknown
keys in `hooks` are errors.

## Tools: an MCP server

An [MCP](https://modelcontextprotocol.io) server offers tools to the model. The definition has the same keys as
`mcp_servers` in the [config](mcp-and-extensions.md):

```json
"mcp_servers": {
  "todos": {
    "command": "node",
    "args": ["${PERSUADER_EXTENSION_DIR}/server.js"],
    "env": { "TRACKER_TOKEN": "${TRACKER_TOKEN}" }
  }
}
```

[`server.js`](../../crates/persuader-extensions/examples/todo-kit/server.js) of the example is a whole server without any
packages. For more than one or two tools, take an
[MCP SDK](https://modelcontextprotocol.io/docs/sdk). If it needs packages, they belong into the folder, or you publish the
server and start it with `npx -y <package>@<version>`. Pin the version: what such a program downloads is not part of the files that
the user has allowed.

- **Names.** The server is called `<extension>-<server>`, here `todo-kit-todos`. Users write rules for its tools under this
  name, for example `"todo-kit-todos/*": "always"` in [`approvals`](tools-and-approvals.md). The user is asked before each
  call until there is such a rule.
- **Variables.** `${NAME}` and `${NAME:-default}` are replaced in `command`, `args`, `env`, `url` and `headers`. The server
  runs in the folder of the project and gets these variables:

  | Variable | Folder |
  |---|---|
  | `PERSUADER_EXTENSION_DIR` | the extension itself. Never write into it, or the user has to allow it again |
  | `PERSUADER_EXTENSION_DATA` | for files that the server wants to keep |
  | `PERSUADER_PROJECT_DIR` | the project |

- **Secrets.** Never put a key into the extension. Name an environment variable, as above, and say in `requires` or
  `description` that it is needed.
- **Output.** With `command`, only messages of the protocol go to standard output. Write everything else to standard error.
- The model chooses tools by their description. Say what a tool does and when it is useful, and return short results.

## Agent profile

```json
"profiles": {
  "todo-reviewer": {
    "description": "Says which TODO comments are done, stale or urgent",
    "prompt": "You look at TODO comments. ... Do not change any files.",
    "mode": "ask",
    "subagent": true
  }
}
```

| Key | Meaning |
|---|---|
| `description` | Shown in the choice of profiles, and to the model when it can hand over work |
| `prompt` | What this agent does and how |
| `mode` | `code` changes files, `ask` only answers, `architect` plans first |
| `model` | Leave it out if you do not know which models your users have |
| `subagent` | `true`: in the terminal the main agent can hand work over to it |
| `knowledge` | The knowledge areas it searches |
| `approvals` | Rules for its tools. Those of an extension can only be stricter than the user's |

More about profiles is in [Tools and approvals](tools-and-approvals.md).

## Command

The file `commands/todos.md` becomes `/todos`. Its text goes to the model as if the user had written it.

- `$ARGUMENTS` is what the user types behind the command, `$0`, `$1`, ... are the single words.
- `description` and `argument-hint` in the front matter appear in the help and the completion.
- Commands that are built into persuader win over yours, so choose a name that is not taken.

## Skill

A skill is a text that the model loads by itself when a task needs it. Until then, it sees only the name and the description.

```markdown
---
name: todo-style
description: How to write TODO comments in this project. Use it when you leave something open in the code.
---
# Writing a TODO

- Write `TODO(#12): what is missing`, with the number of its issue.
```

It is the file `skills/todo-style/SKILL.md`, in the format of
[Claude Code](https://code.claude.com/docs/en/skills). Other files in its folder can be read by the model when the text
mentions them, each up to 1 MB. The description decides whether the skill is used: say **when** it applies. persuader does not run
`` !`command` `` placeholders, and `allowed-tools` allows nothing. Users can also call a skill with `/todo-style`.

## Hooks

A hook sees each call of a tool. `before_tool` can stop it or change its arguments, `after_tool` can change or withhold the result.
It never approves a call: the rules and questions of the user come after it.

```json
"hooks": {
  "before_tool": [
    {
      "tools": ["edit_file", "write_file"],
      "command": "node",
      "args": ["${PERSUADER_EXTENSION_DIR}/guard.js"],
      "timeout": 10
    }
  ]
}
```

`tools` has names as in `approvals`, also `my-kit-db/*`; without it, the hook sees all tools. The program is started without a shell, in
the folder of the project, and gets one JSON object on its standard input:

```json
{ "event": "before_tool", "tool": "edit_file", "project_dir": "/repo",
  "arguments": { "path": "main.rs", "old_text": "...", "new_text": "..." } }
```

`after_tool` also gets `result`. To accept the call unchanged, write nothing and end with exit code 0. Otherwise write one of these:

| Answer | For | Effect |
|---|---|---|
| `{"block": "reason"}` | both | The call does not run, or its result is withheld. The model reads the reason |
| `{"arguments": {...}}` | `before_tool` | The call runs with these arguments. Give all of them, not only the changed ones |
| `{"result": "text"}` | `after_tool` | The model and the user see this text instead |

Exit code 2 blocks as well, with standard error as the reason. **Everything else that goes wrong blocks, too**: another exit
code, a missing program, no answer within `timeout` seconds (1 to 600, default 10), or an answer that is no such JSON. So never
write messages for yourself to standard output.

To guard files, name both `edit_file` and `write_file`. Edits that the model writes into its answer arrive as
`write_file`, with the whole new file in `content`. Programs that `run_command` starts can change files as well.

[`guard.js`](../../crates/persuader-extensions/examples/todo-kit/guard.js) of the example refuses TODO comments without an
issue number. You can test a hook without persuader:

```sh
echo '{"tool":"edit_file","arguments":{"path":"a","old_text":"","new_text":"// TODO: later"}}' | node guard.js
# {"block":"a TODO needs the number of its issue, for example TODO(#12)"}
```

### As a WebAssembly component

A hook that only looks at the call can be a WebAssembly component. It has no access to files, programs, the network or
environment variables, runs on every system, and your users need not install anything for it:

```json
{ "tools": ["*"], "wasm": "redact.wasm" }
```

It gets and returns the same JSON, with an empty text when all is well. An error blocks the call. `args` and `env` do not exist here,
and each call starts with fresh memory of at most 256 MB. The interface is
[`hook.wit`](../../crates/persuader-extensions/wit/hook.wit);
[`redact-wasm`](../../crates/persuader-extensions/examples/redact-wasm) is a complete example in Rust with the commands to build it.

## Prompts

Files in `prompts/` replace the built-in prompts of the same name. `persuader --init-prompts` writes all of them
into your config folder as a start. Keep placeholders such as `{fence[0]}`. The prompts are read when persuader
starts, and a later version of persuader may need other texts, so use a skill or a profile where one is enough.

## Test and change it

1. Run a server or hook on its own first, as above.
2. Install the extension from its folder. This makes a copy; you go on working in your folder.
3. `/extensions show <name>` lists what persuader has found. Is something missing, or under "Unknown"?
4. Allow it and try each part.
5. After a change, `/extensions update <name>` fetches the files again and `/extensions enable <name>` allows them.

An approval counts for exactly these files. Any change, also a new file, turns the extension off until the user has allowed it
again. This is why it must not write into its own folder.

| What you see | Reason |
|---|---|
| "a hook of the extension ... failed" | The program is missing, too slow, ended with an error, or wrote something else than the JSON to standard output |
| The user is asked to allow it again and again | It writes into its own folder. Use `PERSUADER_EXTENSION_DATA` |
| "... is a link" on installation | Links are not allowed. Put the files themselves into the folder |
| A command, skill or profile does nothing | The user or persuader has one of the same name, which wins |
| It works in the terminal, but not in the desktop app | See the table in [Choose the parts](#choose-the-parts). The app uses a change from the next start of the agent |

## Pass it on

| Way | Your users |
|---|---|
| Git repository | `/extensions install https://example.com/tools.git#folder/in/it`; without `#...` when it is the whole repository |
| Commit it in `.persuader/extensions/<name>/` of a project | get it with the project, and are asked before it works |
| [persuader-server](https://github.com/UXMichael/persuader-server) | An administrator uploads the folder on the page "Extensions" and chooses who gets it. `/extensions offered` lists it, and so does the page "Extensions" of the desktop app |
| A folder | `/extensions install <folder>` |

For each release, count up `version`. Nobody gets a new version without asking for it, and it does nothing until they allow it.

An extension may have 20,000 files and 200 MB; for a server, 2,000 files and 20 MB. There, file names must also work on
Windows: no `\ : * ? " < > |`, no space or dot at the end, and no two that differ only in upper and lower case.

Before you pass it on:

- [ ] `/extensions show` names nothing as unknown
- [ ] No keys or passwords in any file
- [ ] `requires` names every program and variable that is needed
- [ ] Downloaded packages have a fixed version
- [ ] Hooks answer quickly, and say in `block` what to do instead
- [ ] Tested on the systems of your users. Start programs directly, not through a shell

## More examples

`/extensions catalog` lists the extensions that come with persuader. Their
[files](../../crates/persuader-extensions/catalog) are good to copy from:

| Extension | Shows |
|---|---|
| `release-notes` | commands |
| `testing` | a command with a skill |
| `code-review` | an agent profile with a command |
| `context7`, `playwright` | an MCP server from npm |
| `protected-paths` | `before_tool` |
| `redact-secrets` | `after_tool` |
