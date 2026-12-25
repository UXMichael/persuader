# Chat and edits

## Chat modes

- `code` (default): the model edits files.
- `ask`: the model answers questions about the code without changing it.
- `architect`: the model proposes a plan without editing files.

Set the mode at startup with `--chat-mode ask`, or switch during a session with `/ask`, `/code`,
`/architect` or `/chat-mode <mode>`.

Architect mode uses the selected model to produce a plan. persuader asks before sending that plan to
the editor model (`--editor-model`, model-specific by default) with `--editor-edit-format`; the editor
then applies changes in the normal way.

## Edit formats

The edit format is how the model describes its changes. Choose one with `--edit-format`:

- `diff`: SEARCH/REPLACE blocks. This is the default for most models in the built-in settings table
  (Claude, GPT-4o/4.1, o-series, DeepSeek, Grok). `diff-fenced` (the Gemini default) puts the file
  name inside the fence; `editor-diff` is the variant the editor model uses in architect mode.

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

Language servers check every edit and send new errors back to the model — see
[Language servers](language-servers.md).

## Suggested shell commands

Without the [agent tools](tools-and-approvals.md) (`--agent-tools false`), code-mode prompts ask the
model to suggest one-line commands in shell fences (enabled by default); with them it calls
`run_command`. persuader asks before running suggested commands, even when `--yes-always true` is set,
and afterward asks whether to add their output to the conversation. `--suggest-shell-commands false`
disables suggestions. `/run` and `/test` also offer to add their output to the chat.
`--auto-test true` runs the configured `--test-cmd` after code edits (default `cargo test`).

## Repository map

When git is available, persuader builds a compact map of the definitions in the tracked files
(functions, structs, classes, traits, ...) and ranks files with PageRank over cross-file symbol
references. The highest-ranked part of the map goes to the model within a token budget
(`--map-tokens`, default 1024; `0` turns it off). `/map` prints it, `/map-refresh` rebuilds it.

Definitions are found with tree-sitter for C, C++, Go, Java, JavaScript, Python, Rust and
TypeScript; ABAP files are read by a statement scanner; other files fall back to a simple regex.

## Git integration

- persuader finds the repository that contains the current directory; `--no-git true` works without git.
- `--auto-commits` (default `true`) commits every applied edit. Only the files that changed are
  committed, so anything else you have staged stays staged.
- `--dirty-commits` (default `false`) commits uncommitted changes before the model edits them.
- `--dry-run true` shows the edits without writing any files.

Every change is a normal git commit, so you can review it with `git diff` or `/diff`, and take it back
with `/undo` (repeatable). `/commit [message]` commits all dirty files yourself.

## Long sessions

Large tool output is offloaded to files instead of filling the chat, and the chat history is trimmed
and summarized before it outgrows the context window — see
[Models: when the chat gets too long](models.md#when-the-chat-gets-too-long).

## Next steps

- What the model may do on its own: [Tools and approvals](tools-and-approvals.md).
- All slash commands: [Commands and options](commands-and-options.md).