# persuader desktop

Desktop app for persuader (Tauri 2, React, TypeScript, Vite). It chats with the agent, which
runs as a separate `persuader --acp` process, and manages the config files. What is
missing is in [the plan](../docs/gui-implementation-plan.md).

- Edits the user config and, with a project open, the configs of the project folder and its Git
  root. Each setting shows where its value comes from and what overrides it.
- Writes only the values you changed; comments and layout of the file stay.
- The form is generated from `config/persuader.conf.schema.json`, so new options appear by themselves
  (under "Other" until `src/sections.ts` names them).
- "Overridden by PERSUADER_..." refers to the environment of the app, which can differ from that of
  your terminal.

- Starts the agent for the open project on request: the `persuader` next to the app, else the one on
  the `PATH`. If it fails, the app shows what it wrote to stderr.

- Asks before the agent calls an external tool. "Always allow" lasts until the agent stops; without a
  decision the tool does not run. `yes-always` and `brave` in the config switch the questions off.

## Development

Needs Node.js, pnpm and the [Tauri prerequisites](https://tauri.app/start/prerequisites/).

```sh
pnpm install
pnpm tauri dev                 # run with hot reload
pnpm test                      # frontend tests
pnpm build                     # type check and build the frontend into dist/
cargo test -p persuader-desktop   # Rust side; needs dist/, so run `pnpm build` once before
pnpm tauri build               # installers in target/release/bundle/
```

In development the agent is `target/debug/persuader`; build it with `cargo build` in the root.

`PERSUADER_RUST_CONFIG_DIR=<dir>` makes the app use another user config directory, for trying things
out without touching your own.
