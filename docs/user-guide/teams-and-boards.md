# Teams and Kanban boards

One agent can plan, code and review by itself. A team lets several agents do it together: a lead
that talks to you and hands out work, and members that each have their own role, prompt, model,
tools and documents. A Kanban board is how a team works while you are away: you collect work items,
the team takes them one by one.

## Team mode

Team mode is on with `--team true` (`PERSUADER_TEAM=true`) or `"team": { "enabled": true }` in the
config. It needs a `lead` with a `prompt` and at least one agent with a `prompt`; persuader stops
with an error otherwise.

```jsonc
"team": {
    "enabled": true,
    "lead": {
        "prompt": "Let the coder implement changes and the reviewer check them before you answer.",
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
        },
    },
}
```

How it works:

- You talk to the **lead**, in the terminal and in ACP mode. Its system prompt lists the members
  with their `description` (or the first line of their prompt).
- The lead hands out work with the **`team_ask`** tool (member, message, optional files for the
  member's chat) and gets the reply as the tool result. Members can ask each other the same way, so
  they work together as their prompts describe. Requests never go around in a circle: an agent that
  waits for a reply cannot be asked.
- Each member keeps its own chat history across requests and works like the lead: it edits files in
  its edit format (`mode` `code`, the default) or only answers (`ask`), auto-commits, and uses the
  repository map, language servers, memory and MCP tools. Members do not suggest shell commands.
- An agent without `model` uses the default model; its own `llm` object replaces the top-level one
  for that agent (it is not merged), so an API key for another provider does not leak to a local
  server. Each agent's requests count towards its own `--max-tool-calls`.
- In the terminal, member output is printed with a `[teamlead → coder]` header. In ACP mode it
  appears in the editor as the agent's thoughts; the lead's answer is the reply.

### Approvals

A team does not loosen any rule. MCP tool calls and `memory_write` of members ask for approval
exactly like the lead's, and the same goes for the board tools below. To let a team work without you
watching, write [approval rules](tools-and-approvals.md) for what it may do.

### Own servers and documents

The lead and every member can have MCP servers and documents that no other agent sees, so each has
fewer tools to choose from and its search finds what belongs to its role:

```jsonc
"agents": {
    "dba": {
        "prompt": "You know the database. Write fast and safe SQL.",
        "mcp_servers": {
            "postgres": { "command": "npx", "args": ["-y", "my-postgres-mcp"] },
        },
        "shared_mcp_servers": false,   // default true: also the servers all agents share
        "shared_docs": true,           // default true: also the documents all agents share
        "knowledge": ["sql", "sap"],   // of these only docs/sql/ and docs/sap/; default: all
    },
}
```

- A server name stands for one server in the whole team, because approvals go by name. Two agents may
  use the same name only with the same definition; an own server with the name of a shared one is not
  started, and persuader says so.
- Own documents live in `.persuader/team/<agent>/docs/` (project) and `team/<agent>/docs/` next to
  the user config (all projects). Add them with `/docs add [--global] --agent <name> <path>`, on the
  page "Team" of the desktop app, or copy them there. After renaming an agent, rename its folder too.
- `knowledge` names [knowledge areas](knowledge.md#knowledge-areas), the subfolders of `docs/` in
  which the agent finds shared documents.
- `shared_docs` is about documents only: every agent can search the files of the repository, and
  memory notes belong to the whole team.

### Subagents without a team

Without team mode, the agent profiles marked `"subagent": true` are the members: the `team_ask` tool
then asks those profiles instead. They only work for the agent of the chat, and they take no more
rights than the chat has — a chat that only answers gives its subagents no edits either.

## Kanban boards

A board is a list of work items for one team. You collect items in the **Backlog**, move them to
**Ready**, and the team works them off by itself:

| Lane             | What it means                                                                    |
|------------------|--------------------------------------------------------------------------------|
| Backlog          | You collect epics, user stories, bugs and tasks here. The team leaves them alone. |
| Ready            | The team takes the top item as soon as it has nothing else to do.               |
| Work in Progress | The team works on it, or it waits for its parts or for you.                     |
| Review           | The team is done. Check the result.                                             |
| Done             | You accepted it. Only you move items here.                                      |

- **One item is one turn** with a fresh context. The team edits, commits and asks before tool calls
  by the same rules as in a chat; the board is no way around an approval.
- When an item is too large, the lead splits it into further items with `board_create_item`. They are
  the team's plan: they go to the front of Ready, and the item they came from goes to Review once all
  of them are finished. An item can have up to 20 parts, and those can be split once more.
- The agents write **comments** on the item about what they do. Your comments are part of the task:
  to have something changed, comment on it and move the item back to Ready.
- If the team needs an answer from you, the item stays in progress and is marked; the team goes on
  with the others. After an error, such as a server that does not answer, the team stops and the
  board says why. After a restart it goes on with the item it had begun.
- Only the user moves an item to **Done**.

The board tools (`board_read`, `board_comment`, `board_create_item`, `board_report`) are offered only
while a work item is in progress and reach nothing but that board, so they need no approval.

### Working on a board

In the terminal, `persuader --board <board>` works on a board with its team: `/board` shows it,
`/board next` does the next item and `/board watch` waits for new ones until Ctrl-C. `<board>` is the
name of its file in `~/.persuader/boards/<project>/`. Only one team works on a board at a time. A
worktree uses the boards and teams of the main checkout.

A board belongs to one project, and its team takes everything from there: config, prompts, skills, MCP
servers of `.mcp.json`, extensions, notes and documents. This also holds when it works in a Git worktree, which
has only what was committed when it was created. The page "Projects" of the app shows the boards of all
projects; in the settings of a board you give it to another one.

Several teams have a name each and look like `team`, with a `lead` and `agents`:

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

Each board is assigned to one team; the agents' own documents are in
`team/<team>.<agent>/docs/` instead of `team/<agent>/docs/`, added with
`/docs add --agent <team>.<agent> <path>`.

## In the desktop app

- The page **"Team"** draws the team: who leads it, and the prompt, model, MCP tools and documents of
  each agent. It also adds the documents of an agent.
- The page **"Projects"** lists the projects you have worked with and their boards. Add a project, open or
  close it, or remove it: that only takes it off the list, its folder and boards stay. Teams of all open
  projects work at the same time.
- The page **"Boards"** is where you create boards and their work items, move them between lanes and
  read the team's comments, and start a team on a board that has work.

## Next steps

- Which tools ask first and how to write rules: [Tools and approvals](tools-and-approvals.md).
- Documents and memory the team shares or keeps for itself: [Knowledge](knowledge.md).
- All commands of this page: [Commands and options](commands-and-options.md).