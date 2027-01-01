# Third-party notices

persuader is licensed under the [Apache License, Version 2.0](LICENSE). It contains code and text
adapted from the projects below, which stay under their own licenses.

## aider

- Source: <https://github.com/aider-AI/aider>
- License: Apache License, Version 2.0, the same text as in [LICENSE](LICENSE). aider has no `NOTICE` file.
- Used in: persuader is a Rust port of aider. Most of the prompts in `src/prompts/` and `src/prompts/examples/`
  for the edit formats, ask and architect mode, files in the chat, shell commands, commit messages and summaries
  are taken from aider, many of them word for word. They are compiled into the program.
- Changes: aider's Python code was rewritten in Rust. The prompts were moved from Python strings into text files,
  and some of them were shortened, extended or reworded. The prompts for tools, memory, skills, teams and boards
  are persuader's own.

## ABAP remote filesystem

- Source: <https://github.com/marcellourbani/vscode_abap_remote_fs>
- Used in: `src/mcp/sap_adt/` (the SAP ADT tools are a Rust port, `sql_syntax.md` is adapted from its
  ABAP SQL guide)

```text
MIT License

Copyright (c) 2018 Marcello Urbani

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## liter-llm

- Source: <https://github.com/xberg-io/liter-llm>
- Used in: `crates/persuader-models/src/providers.json` (the list of providers, taken from `schemas/providers.json` of
  version 3.3.1, shortened and changed since)

```text
Copyright 2026 Kreuzberg, Inc.

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```
