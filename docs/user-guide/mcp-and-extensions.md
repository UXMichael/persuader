# MCP servers and extensions

## MCP tools

The model can call tools from [Model Context Protocol](https://modelcontextprotocol.io) servers in
`code`, `ask` and `architect` mode. Configure servers under `mcp_servers` in the user config or a
project `.persuader.conf.json`; a project entry overrides a user entry with the same name:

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

- Servers start at launch; each must initialize within `--timeout` seconds (default 120). A server
  that fails prints a warning and the session continues without it.
- Tools are exposed to the model as `<server>__<tool>`. Before every call persuader prints the tool
  and its arguments and asks for approval; a declined call is reported to the model.
- `--yes-always true` approves every tool call automatically — only use it with servers you trust.
  Brave mode (`--brave true`, toggled with `/brave`) runs every tool call without confirmation while
  other prompts still ask.
- `--max-tool-calls` (default 25) limits tool calls per request; `--mcp false` disables MCP
  entirely. `/mcp` lists the connected servers and their tools.
- Only tools are supported (no MCP resources, prompts or sampling).

## OAuth sign-in

A streamable-HTTP entry with `"oauth": true` signs in with OAuth 2.1 (or 2.0 with PKCE) instead of a
static header: persuader discovers the authorization server, opens the browser and waits up to five
minutes; the redirect goes to `http://127.0.0.1:33418/callback`. Tokens are cached in
`~/.persuader/mcp-oauth/<name>.json` and refreshed automatically — delete the file to sign in again.

Servers that need more than `true` take an object: `client_id` (a pre-registered client),
`client_secret_env` (the name of the environment variable with the secret, never the secret
itself), `scopes`, `redirect_port`, `client_metadata_url`, or the plain `authorization_endpoint`
and `token_endpoint` for servers without discovery metadata. `oauth` works only with the
streamable HTTP transport and not together with an `Authorization` header.

## SAP ADT (ABAP systems)

persuader has an integrated MCP server for SAP ABAP systems. It talks to the system through the
ABAP Development Tools (ADT) REST API and needs nothing installed on your machine. It is off by
default:

```jsonc
{
    "sap_adt": {
        "enabled": true,
        "url": "https://sap.example.com:44300", // HTTP(S) port of the system, no path
        "user": "DEVELOPER",
        "client": "100",                        // sap-client; leave out for the system default
        "language": "EN",
        "insecure_tls": false,                  // true accepts self-signed certificates
        "edit": true,                           // false hides the editing tool (read-only)
    },
}
```

The password is only read from the environment variable `PERSUADER_SAP_ADT_PASSWORD` (or
`--sap-adt-password`), never from a config file, so a project config with the SAP settings can be
committed safely. The tools (`sap_adt__<tool>`) cover searching and reading repository objects,
where-used lists, ABAP SQL queries, syntax checks, activation, ABAP Unit tests, ATC runs, transport
requests, version history and dumps; every call asks for approval like any MCP tool. Edits only
create inactive versions; the model then runs the syntax check and activates. The README has the
full tool table and the requirements on the SAP system (active ADT services, authorizations).

## Claude's `.mcp.json`

In a persuader project — a directory with a `.persuader.conf.json` — persuader also reads the MCP
servers of Claude Code from `.mcp.json` in the current directory and its parents up to the Git root.
The file comes with the repository and can start programs, so persuader shows each server and asks
before it starts it: for this session, always, not now or never. A lasting choice holds until the
definition of the server changes; `/mcp reset` forgets the choices. `--yes-always` and brave mode do
not answer this question. `${VAR}` and `${VAR:-default}` are replaced in the definitions. Servers in
`mcp_servers`, and those an editor passes along, win over those of the same name.
`"claude-mcp": false` turns this off.

## Extensions

An extension is a folder that bundles MCP servers, skills, slash commands, agent profiles, prompts
and hooks, so that they are installed, allowed and switched off together. It lives in `extensions/`
next to the user config (for all projects) or in `.persuader/extensions/` of a project, where you
can commit it for everyone. The only required file is the manifest:

```jsonc
// extension.json
{
    "name": "my-kit",                       // lower case letters, digits, hyphens
    "version": "1.0.0",
    "description": "Tools for our database",
    "mcp_servers": {                        // as in the config
        "db": { "command": "node", "args": ["${PERSUADER_EXTENSION_DIR}/server.js"] }
    },
    "profiles": {                           // as in the config
        "dba": { "prompt": "You review SQL.", "mode": "ask", "subagent": true }
    },
    "hooks": {                              // programs that check tool calls
        "before_tool": [
            { "tools": ["edit_file", "write_file"], "command": "node", "args": ["${PERSUADER_EXTENSION_DIR}/guard.js"] }
        ]
    }
}
```

[Creating extensions](creating-extensions.md) shows step by step how to build one.

Beside the manifest it can hold `commands/<name>.md` (a slash command), `skills/<name>/SKILL.md`
(as in Claude Code) and `prompts/` (replaces built-in prompts).

- **Nothing works before you allow it.** persuader shows what a new extension contains and asks —
  in the terminal at startup, in editors and the desktop app with the first message. `--yes-always`
  and brave mode do not answer this question. The answer holds for exactly these files: when one of
  them changes, persuader asks again. The choices are in `~/.persuader/extension-choices.json`,
  outside of the project.
- **`/extensions`** lists them. `/extensions catalog` shows those that come with persuader (code
  review, tests, release notes, a browser with Playwright, documentation with Context7, and two with
  hooks), and `/extensions install [--project] <source>` installs one from the catalog, a folder or
  a Git repository. Then `enable`, `disable`, `show` and `remove`. Running
  sessions take over changes with your next message; only prompts need a new start. The desktop app has a
  page for all of this.
- **Tool calls still ask.** Allowing an extension starts its servers, it does not approve their
  tools. The servers are named `<extension>-<server>`, which is also the name for rules in
  `approvals` (`"my-kit-db/*": "always"`).
- **Your own things win** over those of the same name in an extension: persuader's commands, your
  skills and those of the project, profiles of the config, and prompt files.
- Servers run in the project, with `PERSUADER_EXTENSION_DIR` (its own folder),
  `PERSUADER_EXTENSION_DATA` (a folder for files it writes) and `PERSUADER_PROJECT_DIR` set.
- `"extensions": false` turns all of them off. Extensions of other programs, such as aider-desk, do
  not work here.

### Hooks

A hook is a program that persuader starts before (`before_tool`) or after (`after_tool`) each tool
call of the agent, also of subagents and team members. It can stop a call, change its arguments, or
change and withhold its result. It gets one JSON object on its standard input — the event, the tool
name, its arguments, the project directory, and for `after_tool` the result — and answers with exit
code 0 and nothing if all is well, or one JSON object: `{"block": "reason"}`,
`{"arguments": {...}}` (before) or `{"result": "text"}` (after). Exit code 2 blocks as well.

- A hook never approves a call: it runs before your rules and before the question, which then shows
  the changed call.
- When a hook fails — missing program, too slow, unknown answer — the call is blocked.
- Edits that the model writes in its reply count as calls of `write_file` for `before_tool`, so a
  guard for files must name `write_file`. There is no `after_tool` for them.
- The files of the extension are compared before every run; when they have changed since you allowed
  it, the hook does not run and its calls are blocked until you have looked at them.