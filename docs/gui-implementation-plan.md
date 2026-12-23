# Desktop app plan (Tauri)

Goal: everything persuader can do is possible in a graphical app, on Windows, macOS and Linux. The
app is a separate program in `desktop/` (Tauri 2, React, TypeScript, Vite), not a mode of the CLI.

## Decisions

- **Separate process.** The app starts `persuader --acp` and talks JSON-RPC over stdio, like an
  editor. The CLI stays small and works without a display, a crash on one side does not take down
  the other, and every ACP extension helps other clients, too.
- **Two interfaces only.** Config files go through the `persuader-config` crate, because settings
  must be editable before any model works. For the same reason the app asks liter-llm itself for the
  providers and their models, and edits the model library through `persuader-models`. Everything else
  goes through ACP.
- **App settings are separate, the agent's are shared.** Only what the terminal has no use for
  (appearance, projects, favorites) is in the app's `gui.json`. The config files and `models.json` hold
  for app and terminal, because both run the same agent.
- **The agent decides what needs approval**, the app only shows the question. No answer, a closed
  window or a lost connection means "rejected".
- **Opening a folder runs nothing.** A project config can name programs (`mcp_servers`,
  `lsp_servers`), so the agent starts only when the user asks for it.
- **Model output is untrusted.** Markdown is rendered without raw HTML, links open in the browser,
  and the CSP allows no foreign scripts. Inline styles are allowed, because the terminal emulator needs them.
- **Design system "Glut"**. `packages/glut` has its styles and React components, for this app and
  others; missing components are added to the system first. The fonts are bundled.
- **One project, one agent process.** The app has one project open at a time for now.
- Tauri 2 until version 3 is stable. The egui window (`--gui`) is not developed further and goes
  away once the app can chat.

## Steps

1. **Config** (done): form generated from the schema, origin of each value, edits that keep comments.
2. **Agent process** (done): start and stop, handshake with version check, errors and crashes with
   the agent's stderr.
3. **Chat** (done): prompt input, streamed Markdown, thoughts, stop button (`session/cancel`), chat modes.
4. **Approvals** (done): `session/request_permission` with tool name and arguments; allow once, always for
   this session, or reject.
5. **Tool calls and diffs** (done): collapsible calls with their output, one diff per edited file.
6. **ACP extensions** for what the protocol lacks: files in the chat (done: `_persuader/files/*`),
   undo (done: `_persuader/undo/*`), slash commands (done, with ACP's own
   `available_commands_update`), memory notes and documents (done: `_persuader/memory/*`,
   `_persuader/docs/*`), repo map, team members. Each gets methods named
   `_persuader/...` in `src/acp/` with tests, and is announced in `agentCapabilities._meta.persuader`
   so the app can tell what an older CLI lacks.
7. **Sessions**: listing, reopening and deleting old ones (done, with ACP's own `session/list`,
   `session/load`, `session/delete`); several at a time.
8. **Model library** (done): provider profiles, own models and prices in `models.json`, favorites,
   the model of a chat with ACP's session config options.
9. **Workspace** (done): the steps of a task (ACP's `plan`), comments on changes, a terminal for each
   task, and the usage by day, model and project. Terminal and usage work without an agent, so they are on
   the app's Rust side; the usage is summed up in `persuader-models`.
10. **Extensions** (done, without hooks and own UI): page to install, allow, turn off and remove
   packages. Reading, installing and the choices are in `persuader-extensions`, which the CLI uses, too.
11. **Packaging**: the matching CLI bundled as a Tauri sidecar and the Windows installer (done:
   `pnpm bundle`); macOS and Linux packages, own release workflow (cargo-dist builds only the CLI),
   signing.

## Agent process

- The CLI next to the app is used first (bundled app, and `target/debug` in development), then the
  one on `PATH`. Its version must be at least `MIN_VERSION` in `desktop/src-tauri/src/agent.rs`.
- It runs in the project folder, so it reads the same configs the settings view shows.
- Stopping closes stdin, which lets the agent shut down its MCP servers. It is killed only when it
  does not exit within a few seconds.
- Config changes need a restart of the agent; the app offers it after saving.

## Open points

- Apps started from the macOS Dock or a Linux menu lack the variables of the shell, such as
  `ANTHROPIC_API_KEY`. The app has to say so or read them from a login shell.
- API keys come only from environment variables. The system's keychain would spare setting them.

## Testing

- Rust: the protocol client against a fake agent process, no network.
- Frontend: Vitest with a mocked `api.ts`.
- By hand before a release: the built app with `PERSUADER_RUST_CONFIG_DIR` set to an empty folder.
