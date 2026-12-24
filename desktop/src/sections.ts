// The pages of the settings, ordered by topic, and the parts of a page. A part
// lists keys of the schema; `llm.max_retries` is a key of the object `llm`, so
// that a large object can be spread over several pages. What no page names shows
// up under "Other", so a new option is editable without a change here.
import { resolve, schema, type Schema } from "./config";
import { isWithin } from "./validation";

export interface Part {
  /** Left out when the only field of the part has a heading itself. */
  title?: string;
  description?: string;
  keys: string[];
}

export interface Page {
  id: string;
  title: string;
  /** The topic that groups the pages in the navigation. */
  group: string;
  description: string;
  parts: Part[];
}

const named: Page[] = [
  {
    id: "model",
    title: "Model",
    group: "Models",
    description: "Which model answers and how it writes its edits.",
    parts: [
      { title: "Main model", keys: ["model", "api-key", "api-base", "timeout"] },
      { title: "Architect mode", keys: ["editor-model", "editor-edit-format"] },
      { title: "Edits", keys: ["edit-format", "lazy", "overeager", "model-metadata-file"] },
    ],
  },
  {
    id: "provider",
    title: "Provider",
    group: "Models",
    description: "The service or local server that runs the model. The options on the page “Model” win over these.",
    parts: [
      {
        title: "Connection",
        keys: ["llm.model", "llm.api_key", "llm.base_url", "llm.model_hint", "llm.load_env"],
      },
      { keys: ["llm.providers"] },
      { keys: ["llm.bedrock"] },
    ],
  },
  {
    id: "requests",
    title: "Requests",
    group: "Models",
    description: "What is sent to the model and how long persuader waits for it.",
    parts: [
      { title: "Generation", keys: ["llm.temperature", "llm.max_tokens"] },
      {
        title: "Timeouts and retries",
        keys: ["llm.timeout_secs", "llm.connect_timeout_secs", "llm.max_retries"],
      },
      { title: "Network", keys: ["llm.blocked_networks", "llm.max_response_bytes"] },
      { keys: ["llm.headers"] },
      { keys: ["llm.extra_headers"] },
    ],
  },
  {
    id: "limits",
    title: "Limits and cache",
    group: "Models",
    description:
      "Costs, rate limits and the response cache of the LLM client. persuader is built without these functions at present, so the values have no effect.",
    parts: [
      {
        title: "Monitoring",
        keys: ["llm.cost_tracking", "llm.tracing", "llm.cooldown_secs", "llm.health_check_secs"],
      },
      { keys: ["llm.budget"] },
      { keys: ["llm.rate_limit"] },
      { keys: ["llm.in_flight_limit"] },
      { keys: ["llm.cache"] },
    ],
  },
  {
    id: "conversation",
    title: "Conversation",
    group: "Chat",
    description: "How a chat starts and how the model answers.",
    parts: [
      { title: "Answers", keys: ["chat-mode", "chat-language", "stream", "max-reflections"] },
      { title: "In the chat from the start", keys: ["project-instructions", "claude-skills", "file", "read"] },
      { title: "Prompts", keys: ["prompts-dir"] },
    ],
  },
  {
    id: "context",
    title: "Context",
    group: "Chat",
    description: "How much of the context window each kind of content may use.",
    parts: [
      { title: "Repository map", keys: ["map-tokens"] },
      {
        title: "History and tool output",
        keys: ["max-chat-history-tokens", "context-compaction-threshold", "tool-offload-tokens"],
      },
    ],
  },
  {
    id: "memory",
    title: "Memory and search",
    group: "Chat",
    description: "What persuader remembers across chats and finds in code and documents.",
    parts: [
      { title: "Memory", keys: ["memory", "memory-embedding-model"] },
      { title: "Semantic search", keys: ["rag", "rag-context-tokens"] },
    ],
  },
  {
    id: "git",
    title: "Git",
    group: "Project",
    description: "Whether and how changes are committed.",
    parts: [
      { title: "Repository", keys: ["git", "auto-commits", "dirty-commits", "git-commit-verify"] },
      { title: "Commit message", keys: ["attribute-commit-message-author", "commit-prompt"] },
    ],
  },
  {
    id: "testing",
    title: "Testing",
    group: "Project",
    description: "How changes are checked.",
    parts: [{ title: "Tests", keys: ["auto-test", "test-cmd", "dry-run"] }],
  },
  {
    id: "approvals",
    title: "Tools and approvals",
    group: "Agents and tools",
    description: "What the agent may do on its own, what needs your consent and what is off limits.",
    parts: [
      { title: "General", keys: ["agent-tools", "max-tool-calls", "max-continuations"] },
      { keys: ["approvals.tools"] },
      {
        title: "Commands",
        keys: ["approvals.allow_commands", "approvals.deny_commands", "suggest-shell-commands"],
      },
      {
        title: "Without questions",
        description: "Both answer every question about tools with yes, except for commands and tools set to ask.",
        keys: ["yes-always", "brave"],
      },
    ],
  },
  {
    id: "profiles",
    title: "Agent profiles",
    group: "Agents and tools",
    description:
      "A model, a chat mode, instructions and rules about tools under a name, to choose in the chat. The agent can hand tasks to a profile that is a subagent.",
    parts: [{ title: "Start", keys: ["agent-profile"] }, { keys: ["profiles"] }],
  },
  {
    id: "team",
    title: "Team",
    group: "Agents and tools",
    description: "Several agents work together: you talk to the lead, who hands tasks to the members.",
    parts: [{ title: "Team mode", keys: ["team.enabled"] }, { keys: ["team.lead"] }],
  },
  {
    id: "members",
    title: "Team members",
    group: "Agents and tools",
    description: "The agents the team lead can ask. They work only in team mode.",
    parts: [{ keys: ["team.agents"] }],
  },
  {
    id: "mcp",
    title: "MCP servers",
    group: "Agents and tools",
    description: "Servers that offer the model more tools.",
    parts: [{ title: "Connection", keys: ["mcp", "claude-mcp", "extensions"] }, { keys: ["mcp_servers"] }],
  },
  {
    id: "sap",
    title: "SAP ADT",
    group: "Agents and tools",
    description: "The built-in server for ABAP development on an SAP system.",
    parts: [
      { title: "Server", keys: ["sap_adt.enabled", "sap_adt.edit"] },
      {
        title: "SAP system",
        keys: ["sap_adt.url", "sap_adt.user", "sap_adt.client", "sap_adt.language", "sap_adt.insecure_tls"],
      },
    ],
  },
  {
    id: "lsp",
    title: "Language servers",
    group: "Agents and tools",
    description: "They check every edit for errors.",
    parts: [{ title: "Checks", keys: ["lsp", "lsp-timeout"] }, { keys: ["lsp_servers"] }],
  },
  {
    id: "terminal",
    title: "Terminal",
    group: "Application",
    description: "Output and history of persuader in the terminal. They do not change this app.",
    parts: [
      { title: "Output", keys: ["pretty", "show-diffs", "verbose"] },
      { title: "History files", keys: ["input-history-file", "chat-history-file"] },
    ],
  },
];

/** Not offered: the schema link, and `no-git`, which is `git` inverted. */
const hidden = new Set(["$schema", "no-git"]);

/** The key in the file that `key` is in, and its name there if that is an object. */
export function splitKey(key: string): [top: string, name?: string] {
  const dot = key.indexOf(".");
  return dot < 0 ? [key] : [key.slice(0, dot), key.slice(dot + 1)];
}

/** The description of a key that a part lists. */
export function nodeOf(key: string): Schema {
  const [top, name] = splitKey(key);
  const node = resolve(schema.properties![top]!);
  return name === undefined ? node : resolve(node.properties![name]!);
}

/** The keys the named pages leave out, also those of the objects they spread. */
function others(): string[] {
  const known = new Set(named.flatMap(keysOf));
  const spread = new Set([...known].map(splitKey).flatMap(([top, name]) => (name ? [top] : [])));
  return Object.keys(schema.properties ?? {})
    .filter((key) => !hidden.has(key))
    .flatMap((key) =>
      spread.has(key) ? Object.keys(nodeOf(key).properties!).map((name) => `${key}.${name}`) : [key],
    )
    .filter((key) => !known.has(key));
}

export const keysOf = (page: Page) => page.parts.flatMap(({ keys }) => keys);

export const pages: Page[] = [
  ...named,
  {
    id: "other",
    title: "Other",
    group: "Application",
    description: "Options that are rarely useful in a config file.",
    parts: [{ title: "Options", keys: others() }],
  },
];

/** The page with the field at `path`; for a whole object the first one that shows a part of it. */
export function pageOf(path: string): Page | undefined {
  // The provider and the model share the key `llm.model`.
  const at = path === "llm.provider" ? "llm.model" : path;
  return (
    pages.find((page) => keysOf(page).some((key) => isWithin(at, key))) ??
    pages.find((page) => keysOf(page).some((key) => isWithin(key, at)))
  );
}
