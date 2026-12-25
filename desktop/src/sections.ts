// The pages of the settings, ordered by topic, and the parts of a page. A part
// lists keys of the schema; `llm.max_retries` is a key of the object `llm`, so
// that a large object can be spread over several pages. What no page names shows
// up under "Other", so a new option is editable without a change here. The texts
// are in locales/<language>/pages.json, here are their keys.
import { resolve, schema, type Schema } from "./config";
import type { Key } from "./i18n";
import { isWithin } from "./validation";

export interface Part {
  /** Left out when the only field of the part has a heading itself. */
  title?: Key<"pages">;
  description?: Key<"pages">;
  keys: string[];
}

export interface Page {
  id: string;
  title: Key<"pages">;
  /** The topic that groups the pages in the navigation. */
  group: Key<"pages">;
  description: Key<"pages">;
  parts: Part[];
}

const named: Page[] = [
  {
    id: "model",
    title: "model.title",
    group: "group.models",
    description: "model.description",
    parts: [
      { title: "model.part.main", keys: ["model", "api-key", "api-base", "timeout"] },
      { title: "model.part.architect", keys: ["editor-model", "editor-edit-format"] },
      { title: "model.part.edits", keys: ["edit-format", "lazy", "overeager", "model-metadata-file"] },
    ],
  },
  {
    id: "provider",
    title: "provider.title",
    group: "group.models",
    description: "provider.description",
    parts: [
      {
        title: "provider.part.connection",
        keys: ["llm.model", "llm.api_key", "llm.base_url", "llm.model_hint", "llm.load_env"],
      },
      { keys: ["llm.providers"] },
      { keys: ["llm.bedrock"] },
    ],
  },
  {
    id: "requests",
    title: "requests.title",
    group: "group.models",
    description: "requests.description",
    parts: [
      { title: "requests.part.generation", keys: ["llm.temperature", "llm.max_tokens"] },
      {
        title: "requests.part.timeouts",
        keys: ["llm.timeout_secs", "llm.connect_timeout_secs", "llm.max_retries"],
      },
      { title: "requests.part.network", keys: ["llm.blocked_networks", "llm.max_response_bytes"] },
      { keys: ["llm.headers"] },
      { keys: ["llm.extra_headers"] },
    ],
  },
  {
    id: "limits",
    title: "limits.title",
    group: "group.models",
    description: "limits.description",
    parts: [
      {
        title: "limits.part.monitoring",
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
    title: "conversation.title",
    group: "group.chat",
    description: "conversation.description",
    parts: [
      { title: "conversation.part.answers", keys: ["chat-mode", "chat-language", "stream", "max-reflections"] },
      { title: "conversation.part.start", keys: ["project-instructions", "claude-skills", "file", "read"] },
      { title: "conversation.part.prompts", keys: ["prompts-dir"] },
    ],
  },
  {
    id: "context",
    title: "context.title",
    group: "group.chat",
    description: "context.description",
    parts: [
      { title: "context.part.map", keys: ["map-tokens"] },
      {
        title: "context.part.history",
        keys: ["max-chat-history-tokens", "context-compaction-threshold", "tool-offload-tokens"],
      },
    ],
  },
  {
    id: "memory",
    title: "memory.title",
    group: "group.chat",
    description: "memory.description",
    parts: [
      { title: "memory.part.memory", keys: ["memory", "memory-embedding-model"] },
      { title: "memory.part.search", keys: ["rag", "rag-context-tokens"] },
    ],
  },
  {
    id: "git",
    title: "git.title",
    group: "group.project",
    description: "git.description",
    parts: [
      { title: "git.part.repository", keys: ["git", "auto-commits", "dirty-commits", "git-commit-verify"] },
      { title: "git.part.message", keys: ["attribute-commit-message-author", "commit-prompt"] },
    ],
  },
  {
    id: "testing",
    title: "testing.title",
    group: "group.project",
    description: "testing.description",
    parts: [{ title: "testing.part.tests", keys: ["auto-test", "test-cmd", "dry-run"] }],
  },
  {
    id: "approvals",
    title: "approvals.title",
    group: "group.agents",
    description: "approvals.description",
    parts: [
      { title: "approvals.part.general", keys: ["agent-tools", "max-tool-calls", "max-continuations", "parallel-agents"] },
      { keys: ["approvals.tools"] },
      {
        title: "approvals.part.commands",
        keys: ["approvals.allow_commands", "approvals.deny_commands", "suggest-shell-commands"],
      },
      {
        title: "approvals.part.withoutQuestions",
        description: "approvals.part.withoutQuestionsHint",
        keys: ["yes-always", "brave"],
      },
    ],
  },
  {
    id: "profiles",
    title: "profiles.title",
    group: "group.agents",
    description: "profiles.description",
    parts: [{ title: "profiles.part.start", keys: ["agent-profile"] }, { keys: ["profiles"] }],
  },
  {
    id: "team",
    title: "team.title",
    group: "group.agents",
    description: "team.description",
    parts: [{ title: "team.part.mode", keys: ["team.enabled"] }, { keys: ["team.lead"] }],
  },
  {
    id: "members",
    title: "members.title",
    group: "group.agents",
    description: "members.description",
    parts: [{ keys: ["team.agents"] }],
  },
  {
    id: "teams",
    title: "teams.title",
    group: "group.agents",
    description: "teams.description",
    parts: [{ keys: ["teams"] }],
  },
  {
    id: "mcp",
    title: "mcp.title",
    group: "group.agents",
    description: "mcp.description",
    parts: [{ title: "mcp.part.connection", keys: ["mcp", "claude-mcp", "extensions"] }, { keys: ["mcp_servers"] }],
  },
  {
    id: "sap",
    title: "sap.title",
    group: "group.agents",
    description: "sap.description",
    parts: [
      { title: "sap.part.server", keys: ["sap_adt.enabled", "sap_adt.edit"] },
      {
        title: "sap.part.system",
        keys: ["sap_adt.url", "sap_adt.user", "sap_adt.client", "sap_adt.language", "sap_adt.insecure_tls"],
      },
    ],
  },
  {
    id: "lsp",
    title: "lsp.title",
    group: "group.agents",
    description: "lsp.description",
    parts: [{ title: "lsp.part.checks", keys: ["lsp", "lsp-timeout"] }, { keys: ["lsp_servers"] }],
  },
  {
    id: "terminal",
    title: "terminal.title",
    group: "group.application",
    description: "terminal.description",
    parts: [
      { title: "terminal.part.output", keys: ["pretty", "show-diffs", "verbose"] },
      { title: "terminal.part.history", keys: ["input-history-file", "chat-history-file"] },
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
    title: "other.title",
    group: "group.application",
    description: "other.description",
    parts: [{ title: "other.part.options", keys: others() }],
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
