# Getting started

## What you need

- A large language model to talk to. persuader works with 170+ providers through
  [liter-llm](https://crates.io/crates/liter-llm): cloud APIs (Anthropic, OpenAI, ...), local
  servers (Ollama, LM Studio, llama.cpp, Lemonade, ...) or Claude through your
  [Claude subscription](models.md#claude-subscription-without-an-api-key).
- Git is optional but recommended: persuader commits every change it makes, so you can review and
  undo it.
- Windows, Linux and macOS are supported.

## Install

### Release builds

Release installers exist for Linux (x86_64 and ARM64), macOS (Apple Silicon) and 64-bit Windows.
They install `persuader` under your Cargo home and need no administrator rights.

Linux / macOS:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/UXMichael/persuader/releases/latest/download/Persuader-installer.sh | sh
```

Windows PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/UXMichael/persuader/releases/latest/download/Persuader-installer.ps1 | iex"
```

Requirements of the release builds: Linux needs glibc 2.38 and the libstdc++ of GCC 14 or newer
(Ubuntu 24.04, Debian 13, Fedora 40), Windows the
[Visual C++ Redistributable](https://aka.ms/vs/17/release/vc_redist.x64.exe), macOS 13.4. Archives
for each platform are attached to every [GitHub release](https://github.com/UXMichael/persuader/releases).

### Build from source

You need a recent stable Rust toolchain (edition 2024, so Rust 1.89 or newer):

```sh
cargo install --path .
```

This puts the binary `persuader` into `~/.cargo/bin` (or `%USERPROFILE%\.cargo\bin`).

## First run

On the first run persuader creates a default config file (see [Configuration](configuration.md)):

| Platform | Path |
|----------|------|
| Linux    | `~/.config/persuader/.persuader.conf.json` |
| macOS    | `~/Library/Application Support/persuader/.persuader.conf.json` |
| Windows  | `%APPDATA%\persuader\.persuader.conf.json` |

Set an API key for your provider, or use a local model that needs none:

```sh
# cloud provider
export ANTHROPIC_API_KEY=sk-ant-...

# or a local model with Ollama (the default model)
ollama pull qwen2.5-coder:7b
```

## Quick start

Run persuader from the root of your project, ideally a git repository. The files you name on the
command line are added to the chat:

```sh
cd my-project
persuader src/main.rs src/lib.rs
```

Then type a request:

```
persuader> add a --verbose flag and print the parsed config when it is set
```

The model's reply is streamed to the terminal. Its edits are applied to your files and committed
with a message written by the model.

Useful things to try in a session:

- `/help` lists all in-chat commands.
- `/undo` takes back the last edit, including its commit.
- `/diff` shows what changed in the working tree.
- `/tokens` shows how full the context window is.
- `/exit` leaves (Ctrl-C and Ctrl-D also work).

## One-shot mode

`--message` (or `-m`) sends one request and exits, which is useful in scripts:

```sh
persuader -m "rename the function foo to bar" src/lib.rs
```

## Read-only context

Files passed with `--read` are shown to the model but may not be edited:

```sh
persuader --read docs/CONVENTIONS.md src/main.rs
```

Instruction files at the Git root (`AGENTS.md`, `CONVENTIONS.md`, `CLAUDE.md`) are added
automatically as read-only files, so their rules apply without `--read`.

## Next steps

- Choose a model that fits your needs: [Models](models.md).
- Let the model work on its own with [tools and approvals](tools-and-approvals.md).
- Use persuader inside your IDE: [Editor integration](editor-integration.md).