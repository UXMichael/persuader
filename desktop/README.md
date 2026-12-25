# persuader desktop

Desktop app for persuader (Tauri 2, React, TypeScript, Vite). It chats with the agent, which
runs as a separate `persuader --acp` process, and manages the config files. What is
missing is in [the plan](../docs/gui-implementation-plan.md).

- Edits the user config and, with a project open, the configs of the project folder and its Git
  root. Each setting shows where its value comes from and what overrides it.
- The settings are spread over pages by topic; the search covers all of them. The page "Provider" has
  a provider field with all chat providers of liter-llm and the custom ones from
  `providers`, and a model field with the models the provider lists. Both take only entries of the
  list; without one the model is typed. Both are stored in `llm.model` as `<provider>/<model>`. A
  server that only a project config names is asked when you press "Load models", because the request
  carries the API key.
- Writes only the values you changed; comments and layout of the file stay.
- The form is generated from `config/persuader.conf.schema.json`, so new options appear by themselves
  (on the page "Other" until `src/sections.ts` puts them on another one).
- Mistakes are shown at their field; the bar at the bottom and the pages lead to them, and "Save"
  goes to the first new one instead of writing the file. The checks (`src/validation.ts`, Zod) come
  from the same schema, plus rules across keys that persuader checks when it starts. Mistakes that
  were already in the file do not keep you from saving something else.
- "Overridden by PERSUADER_..." refers to the environment of the app, which can differ from that of
  your terminal.

- Recognizes a project by the `.persuader.conf.json` in the opened folder or its Git root. A Git
  repository without one can be set up in a few steps (`src/Setup.tsx`); the file is written with the
  last one and holds only the values you chose. Skipping is remembered per folder, "Set up project"
  in the header brings the form back.

- Works on several tasks at the same time (`src/tasks.tsx`). The list on the left shows the open projects
  with their tasks and what each one is doing; a task has an agent and a chat of its own and goes on
  while another one is in front. "New task" asks what the agent should do, sends that to it and creates the task
  - in a Git worktree of its own: a second copy of the project on the new branch `persuader/<name>`, so
    that tasks do not get in each other's way. It starts from the last commit. The worktrees are in
    `~/.persuader/worktrees/` (`PERSUADER_STATE_DIR`) and appear again after a restart of the app.
  - or in the project folder, together with the other tasks there.

  The description of a task with a worktree is kept with its branch. As long as its chat is empty, the task
  shows it with the button "Start implementation", which sends it to the agent, for example after a restart of
  the app.

- Offers the agent profiles of the config next to the mode and the model. The choice holds for the chat of
  one task and can bring another mode and model. The page "Agent profiles" of the settings edits them.

- The page "Team" draws the team of the config (`src/TeamView.tsx`, `TeamChart` of the component library): who
  leads it, and the prompt, model, MCP tools and documents of each agent. Choosing an agent shows everything
  it knows and manages its own documents; "Edit" opens it in the settings.

- The page "Projects" (`src/ProjectsView.tsx`, `SummaryCard` of the component library) lists the known projects
  with their boards. It adds, opens and closes projects. Removing one only takes it off the list. Teams work on
  the boards of all open projects.

- The page "Boards" (`src/BoardsView.tsx`, `KanbanBoard`, `Drawer` and `CommentList` of the component
  library) shows the [Kanban boards](../README.md#kanban-boards) of the open projects. Cards move by dragging or
  with Alt and an arrow key. Every board has a task in the list of tasks: the chat with its team, where you answer
  questions about tool calls, stop the team at once and merge its worktree. As long as the app is open,
  `src/boards.ts` starts the agent of a board when there is something to do and sends it `/board next` for each item.
  Stopping the agent pauses the board. Every board belongs to a project; its settings give it to another one,
  where the team starts only when the user says so.

- "Merge into <branch>" takes the commits of a worktree over into the branch of the project folder. It
  needs both sides committed, and takes a merge with conflicts back.

- "Delete task", also the bin in the list of tasks, deletes the worktree after a question that names the files with uncommitted changes, the
  commits without a branch and the ignored files. If anything changes after the question, nothing is
  deleted. A branch with commits that are not merged stays.

- Starts the agent of a task on request: the `persuader` next to the app, else the one on
  the `PATH`. If it fails, the app shows what it wrote to stderr.

- Shows the steps of a longer task above the message field; the agent ticks them off.

- Takes comments on the lines of a change in the chat: the button at the line number, or the arrow keys
  from line to line. They are collected and go to the agent with the next message.

- "Terminal" opens a shell in the folder of the task, on Windows PowerShell, elsewhere your login shell.
  It is yours alone: the agent neither sees nor uses it. What runs in it goes on while it is hidden or
  another task is in front, and ends with "Close", with the task or with the app. There is one for each task.

- Lists the files in the chat with their size in tokens. Add project files by a part of their path or
  any text file with "Browse…"; the model cannot edit those marked read-only. The list can change only
  between two answers and starts anew (with `file` and `read` of the config) when the agent restarts.

- Undoes the agent's last change, one after the other: the files get the content they had before, and
  the commit is removed. It refuses when a file was changed since, or when the commit is not the
  latest one or already pushed. Only changes of the running session can be undone.

- Lists the earlier chats of the project, to continue or delete them. Restarting the agent continues
  the chat shown; "New chat" begins another one.

- The panel on the right has a tab each for the files, the last change and the chats. It collapses to a
  narrow bar with the button at its top; the app remembers that for the next start.

- "Knowledge" lists, searches, adds and deletes the memory notes and the documents of the semantic
  search, for the project or for all projects. It needs the running agent.

- Offers the slash commands of the terminal when a message starts with `/`, except `/run`, `/test`,
  `/git`, `/brave` and `/exit`. Enter or Tab completes the name, Enter then sends it.

- "Models" lists the models of the configured provider, of the Claude Code CLI and of your provider
  profiles with context window and prices. Profiles, own models and prices are stored in `models.json`
  and work in the terminal, too (see the [README](../README.md#model-library-provider-profiles-own-models-and-prices)).
  A profile names the environment variable with its API key, never the key. Stars mark favorites, and
  hidden models are not offered in the chat.

- "Extensions" installs packages of MCP servers, skills, commands, agent profiles and prompts from the
  catalog, a folder or a Git repository, shows what they contain, and allows, turns off or removes
  them. It works without a running agent; a change applies when the agent starts the next time. The chat
  asks about an extension the project brings. See [Extensions](../README.md#extensions).

- Shows below each answer its tokens and estimated costs, and below the message field those of the
  session and how full the context window is. The numbers in detail appear when the pointer rests on
  them. See [Tokens and costs](../README.md#tokens-and-costs).

- "Usage" sums up tokens and costs of app and terminal by day or month, by model and by project. The
  numbers come from the log in `~/.persuader/usage/`.

- The model next to the message field changes the model of this chat only, not the config.

- Its own settings (appearance, open projects, favorite and hidden models) are in `gui.json` next to the
  user config; "Settings" > "This app" shows them. What the agent does stays in the config files that
  the terminal reads, too.

- Asks before the agent calls an external tool. "Always allow" lasts until the agent stops; without a
  decision the tool does not run. `yes-always` and `brave` in the config switch most questions off, the page “Tools and approvals” sets it for each tool.

- Speaks English and German. "This app" in the settings changes the language at once; without a choice
  the app follows the system. Names of options, answers of the model and messages of persuader itself
  (errors, output of commands) stay as they are.

## Languages

The texts are in `src/locales/<language>/` (i18next with react-i18next), a file for each area: `chat`,
`tasks`, `sidebar`, `settings` (the form), `pages` (titles of the settings pages), `validation`, `models`,
`knowledge`, `team`, `extensions`, `usage`, `setup`, `dialogs`, `agent` (the bar with the agent and its notes), `app`
(header), `components` (texts of the component library) and `common` (words that every area uses, such as "Save").

- A component gets its texts with `const t = useTexts()` and `t("chat:composer.send")`, other code with `t` from
  `src/i18n.ts`. The compiler knows the keys. Numbers and dates go through `formatNumber` and `formatDate`.
- Texts that come from persuader in English have their translation in `locales/de/sources/`, with the English text
  as the key: descriptions of the config schema (`config.json`), names of modes, commands and answers
  (`agent.json`) and the extension catalog (`catalog.json`). An unknown text is shown in English. After a change of
  such a text `src/i18n.test.tsx` fails until its translation follows.
- For another language: a folder in `src/locales/` like `de/`, its entries in `src/i18n.ts` (`LANGUAGES`,
  `resources`, `SOURCES`) and in `Language` of `src-tauri/src/settings.rs`.

## Development

Needs Node.js, pnpm and the [Tauri prerequisites](https://tauri.app/start/prerequisites/).

```sh
pnpm install
pnpm tauri dev                 # run with hot reload
pnpm test                      # frontend tests
pnpm build                     # type check and build the frontend into dist/
cargo test -p persuader-desktop   # Rust side; needs dist/, so run `pnpm build` once before
pnpm bundle                    # installer with the CLI inside, in target/release/bundle/
```

Buttons, fields, navigation and the other building blocks come from the component library in
[`packages/glut`](../packages/glut/README.md); `pnpm storybook` there shows them all. What is useful
without persuader belongs there, `src/styles.css` only arranges the parts.
The bundled fonts are under the SIL Open Font License, see `public/licenses/`.

The logo is `app-icon.svg` (window header and favicon); after a change, `pnpm tauri icon app-icon.svg`
regenerates `src-tauri/icons/` (keep only the files that are there now). `src/cli/banner.rs` shows the
same motif as ASCII art in the terminal, `ForgeSymbol` in `packages/glut` is the animated version that
the app shows while the model thinks (a test compares the shapes).

`pnpm bundle` builds the CLI, puts it next to the app and packs both, on Windows with the Visual C++
runtime the CLI needs (`src-tauri/tauri.bundle.conf.json`). The Windows installer needs no
administrator rights; it loads the WebView2 runtime if Windows lacks it. It is not signed, so
SmartScreen warns when it was downloaded. macOS and Linux packages are untested. `pnpm tauri build`
packs the app without the CLI.

In development the agent is `target/debug/persuader`. `pnpm tauri dev` builds it when it starts; after
changes to the CLI while the app runs, call `cargo build` in the root and start the agent again.

`PERSUADER_RUST_CONFIG_DIR=<dir>` makes the app use another user config directory, for trying things
out without touching your own.
