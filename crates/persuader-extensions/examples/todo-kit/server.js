// An MCP server with one tool, on standard input and output: one JSON-RPC message per line. It needs no packages, so
// that the example works as it is. For a server of your own, an MCP SDK saves you this part.
const fs = require("fs");
const path = require("path");
const readline = require("readline");

const ROOT = process.env.PERSUADER_PROJECT_DIR || process.cwd();
const SKIPPED = new Set([".git", ".persuader", "node_modules", "target", "dist", "build"]);
const MAX_BYTES = 1 << 20;
const MAX_FOUND = 200;

const TOOL = {
  name: "list_todos",
  description: "Lists the TODO and FIXME comments of the project with file and line.",
  inputSchema: {
    type: "object",
    properties: { folder: { type: "string", description: "Only below this folder of the project" } },
  },
};

function listTodos(folder = ".") {
  const start = path.resolve(ROOT, folder);
  const inside = path.relative(ROOT, start);
  if (inside.startsWith("..") || path.isAbsolute(inside)) throw new Error("the folder is not in the project");
  const found = [];
  const pending = [start];
  while (pending.length > 0 && found.length < MAX_FOUND) {
    const current = pending.pop();
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const file = path.join(current, entry.name);
      if (entry.isDirectory() && !SKIPPED.has(entry.name)) pending.push(file);
      if (!entry.isFile() || fs.statSync(file).size > MAX_BYTES) continue;
      fs.readFileSync(file, "utf8").split("\n").forEach((line, index) => {
        if (/\b(TODO|FIXME)\b/.test(line)) found.push(`${path.relative(ROOT, file)}:${index + 1}: ${line.trim()}`);
      });
    }
  }
  return found.slice(0, MAX_FOUND).join("\n") || "There are none.";
}

function answer({ method, params }) {
  switch (method) {
    case "initialize":
      return {
        protocolVersion: params.protocolVersion,
        capabilities: { tools: {} },
        serverInfo: { name: "todos", version: "1.0.0" },
      };
    case "ping":
      return {};
    case "tools/list":
      return { tools: [TOOL] };
    case "tools/call":
      if (params.name !== TOOL.name) throw new Error(`there is no tool ${params.name}`);
      try {
        return { content: [{ type: "text", text: listTodos(params.arguments?.folder) }] };
      } catch (error) {
        // For the model, which can try something else.
        return { content: [{ type: "text", text: error.message }], isError: true };
      }
    default:
      throw new Error(`unknown method ${method}`);
  }
}

// Only messages of the protocol go to standard output; use console.error for everything else.
readline.createInterface({ input: process.stdin }).on("line", (line) => {
  const request = JSON.parse(line);
  // A notification gets no answer.
  if (request.id === undefined) return;
  const reply = { jsonrpc: "2.0", id: request.id };
  try {
    reply.result = answer(request);
  } catch (error) {
    reply.error = { code: -32601, message: error.message };
  }
  process.stdout.write(`${JSON.stringify(reply)}\n`);
});
