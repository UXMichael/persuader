# Knowledge

persuader remembers things between sessions and can find them again by meaning: short notes about
your project, your own documents, the code of the repository, and skills that describe how to do a
kind of task. Everything here is plain text in your project or in your config folder, so you can
read and edit it yourself.

## Memory notes

A note is a Markdown file with a one-line description in its front matter:

```markdown
---
description: Tests live next to the code in `mod tests`
---
Unit tests go into `#[cfg(test)] mod tests` in the same file; filesystem tests use `tempfile`.
```

- Project notes live in `.persuader/memory/` at the Git root — commit them to share them with your
  team, or ignore the folder. User notes (your preferences across all projects) live in `memory/`
  next to the user config file.
- Every request carries only the index: the name, scope and description of each note (at most 200,
  the newest kept). The model reads a whole note when it needs it.
- You save a note with `/remember <text>`, or `/remember --user <text>` for a user note. `/memory`
  lists the notes, `/memory <query>` searches them, `/forget <name>` deletes one.

| Tool | What it does | Asks first |
|------|--------------|------------|
| `memory_read` | reads one note of the index | no |
| `memory_search` | finds notes by meaning, also beyond the 200 listed | no |
| `memory_write` | saves a note | yes |

`memory_write` asks like an MCP tool, because a note reaches into every later session: text from a
tool result or a web page must not become a permanent instruction without you noticing. Only the
first `memory_write` of an answer is asked for; further ones in the same answer are refused without
a question, since weak models tend to save every step of a reply.

The search ranks notes by the similarity of local embeddings: a small model runs inside persuader
(fastembed, ONNX Runtime), no embedding server is needed. It is downloaded once on the first search
into `~/.persuader/models` (`PERSUADER_STATE_DIR`); the default `ParaphraseMLMiniLML12V2Q` is
multilingual and about 120 MB. `"memory-embedding-model"` takes any fastembed text model name, for
example `AllMiniLML6V2` (English, 90 MB) or `BGESmallENV15Q`; `none` ranks by keywords. A German
question finds an English note. Words that the question and a note share count in addition, rare ones
most, so exact names, numbers and error codes are found as well. When the model cannot be loaded (offline) the search falls back to
keywords and says so. The vectors are in databases in `~/.persuader/knowledge/`, not beside the notes.
The notes stay the original, so you can delete the databases at any time.

## Semantic search and documents

The repository map ranks code by the names a message mentions, so "where are failed requests
retried?" finds nothing unless it names the identifier, and documentation is not in the map at all.
The semantic search closes that gap with the same embedding model:

- **Indexed**: every definition the repository map extracts (signature and the comment above it),
  the tracked Markdown and text files of the repository (split at headings), and your documents.
- **Documents**: project documents live in `.persuader/docs/` at the Git root, global documents
  (shared by all projects) in `docs/` next to the user config file. Add files or folders with
  `/docs add <path>` or `/docs add --global <path>`, or copy them there yourself. Supported:
  Markdown, text, reStructuredText, AsciiDoc, Org, TeX and PDF (the `pdf` feature, on by default;
  scanned PDFs without a text layer give nothing). `/docs` lists them, `/docs remove [--global]
  <name>` deletes one, `/docs search <query>` shows what the search finds.
- **Every message** is searched once before it is sent: matching code ranks higher in the repository
  map, matching document sections are added as excerpts with their source, at most
  `rag-context-tokens` tokens (default 1024). Small local models get the relevant context without
  having to call a tool.
- **Ranking**: passages rank by their meaning and by the words they share with the question, rare ones
  most. So "what does ORA-01555 mean?" finds the passage with exactly this code.
- The model can search further with `semantic_search` (scope `all`, `code` or `docs`), which needs
  no approval.

The first message in a project embeds everything, which takes a while on the CPU for a large
repository; later only new or changed text is embedded. Vectors are cached per project in
`~/.persuader/rag/` and, for your documents, `~/.persuader/knowledge/`, not in the repository. `"rag": false` turns the search off,
`"rag-context-tokens": 0` keeps it as a tool only. In [team mode](teams-and-boards.md) an agent can
have documents of its own (`--agent <name>`).

### Knowledge areas

The subfolders of `docs/` are knowledge areas. `.persuader/docs/sap/` and `docs/sap/` next to the user
config together are the area `sap`. An agent whose work needs only a part of the documents names its areas
with `knowledge`, in an [agent profile](tools-and-approvals.md#agent-profiles) or for an agent of a [team](teams-and-boards.md):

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

## Claude skills

A skill is a folder with a `SKILL.md` (YAML front matter and Markdown) and optional supporting
files. persuader reads the skills made for Claude Code, but only in a persuader project:

- your personal ones from `~/.claude/skills/` (`CLAUDE_CONFIG_DIR` instead of `~/.claude` when set),
- the project's from `.claude/skills/` in the working directory and its parents up to the Git root.

On a name clash the personal skill wins, then the nearer one. Every request carries only names and
descriptions; the model loads a fitting skill with the built-in `skill` tool, and you use one with
`/<skill> [arguments]` (`/skills` lists them). persuader's own commands win over a skill of the same
name.

- Placeholders work as in Claude Code: `$ARGUMENTS`, `$0`/`$1` or `$name` for the arguments, and
  `${CLAUDE_SKILL_DIR}` / `${CLAUDE_PROJECT_DIR}` for the folders.
- `disable-model-invocation: true` keeps a skill away from the model, `user-invocable: false` keeps
  it away from you; `argument-hint` and `arguments` describe the arguments.
- A skill is only text: persuader does not run its `` !`command` `` placeholders, `allowed-tools`
  grants nothing, and links that lead out of the project are not followed. Supporting files can be
  read with the `skill` tool, but never outside the skill's own folder.

`"claude-skills": false` turns them off.

## Offloaded context

Long tool output — a big build log, a large file — is moved out of the conversation into a file and
replaced by a preview, so a long session does not fill the context window. The model reads the rest
back with `read_offloaded_context` (by line range or by a search pattern), which needs no approval.
These files live in a temporary folder that is deleted when the chat ends.

## Next steps

- Which of these tools ask first: [Tools and approvals](tools-and-approvals.md).
- Skills and documents that come from an extension: [MCP servers and extensions](mcp-and-extensions.md).
- All commands of this page: [Commands and options](commands-and-options.md).