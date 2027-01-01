# persuader user guide

persuader is an AI pair programmer for your terminal: you chat with a large language model about
the files of your project, it applies the edits to your files and commits each change in git so you
can review or undo it. On top of that it runs tools (MCP servers, language servers, memory), works
as an agent in editors, and can coordinate a team of agents.

This guide explains what persuader does and how to use it, topic by topic.

## Contents

1. [Getting started](getting-started.md) — install, first run, quick start
2. [Configuration](configuration.md) — config files, precedence, API keys
3. [Models](models.md) — choosing a model, aliases, the model library, tokens and costs
4. [Chat and edits](chat-and-edits.md) — chat modes, edit formats, git integration, long sessions
5. [Tools and approvals](tools-and-approvals.md) — agent tools, approval rules, agent profiles
6. [MCP servers and extensions](mcp-and-extensions.md) — MCP tools, OAuth, SAP ADT, extensions, hooks
7. [Creating extensions](creating-extensions.md) — build, test and share an extension of your own
8. [Language servers](language-servers.md) — automatic edit checking, LSP tools
9. [Knowledge](knowledge.md) — memory, semantic search, documents, Claude skills
10. [Teams and Kanban boards](teams-and-boards.md) — team mode, subagents, boards
11. [Editor integration](editor-integration.md) — ACP mode in JetBrains, Zed, VS Code
12. [Commands and options](commands-and-options.md) — slash commands, CLI options, files written by the tool

## The idea in one paragraph

Run `persuader` in a git repository, name the files you want the model to work on, and type what
you want done. The model answers with edits; persuader applies them to your files and commits them.
Every change is a normal git commit, so you can review it with `git diff` or take it back with
`/undo`. The model can also look at the project itself (search files, read code, run commands —
each with your approval), remember notes across sessions, and hand work to other agents.

## Status

Version 0.8.0. A working core, not full parity with upstream [aider](https://github.com/aider-AI/Aider):
there are no images, voice, web scraping or browser UI. Everything described in this guide is
implemented; the [README](../../README.md) has the full option reference.