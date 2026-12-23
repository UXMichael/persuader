// How the settings are grouped. Schema keys that no section names show up under
// "Other", so a new option is editable without a change here.
import { schema } from "./config";

export interface Section {
  title: string;
  keys: string[];
}

const named: Section[] = [
  {
    title: "Model",
    keys: [
      "model", "editor-model", "chat-mode", "edit-format", "editor-edit-format", "api-base",
      "api-key", "timeout", "lazy", "overeager", "model-metadata-file",
    ],
  },
  { title: "LLM client", keys: ["llm"] },
  {
    title: "Chat and context",
    keys: [
      "chat-language", "file", "read", "project-instructions", "claude-skills", "prompts-dir", "stream",
      "max-reflections", "map-tokens", "max-chat-history-tokens", "context-compaction-threshold",
      "tool-offload-tokens",
    ],
  },
  {
    title: "Git",
    keys: [
      "git", "auto-commits", "dirty-commits", "git-commit-verify",
      "attribute-commit-message-author", "commit-prompt",
    ],
  },
  {
    title: "Approvals and testing",
    keys: [
      "yes-always", "brave", "suggest-shell-commands", "dry-run", "auto-test", "test-cmd",
      "max-tool-calls",
    ],
  },
  {
    title: "Memory and search",
    keys: ["memory", "memory-embedding-model", "rag", "rag-context-tokens"],
  },
  { title: "Team", keys: ["team"] },
  { title: "MCP servers", keys: ["mcp", "mcp_servers", "claude-mcp"] },
  { title: "SAP ADT", keys: ["sap_adt"] },
  { title: "Language servers", keys: ["lsp", "lsp-timeout", "lsp_servers"] },
];

const known = new Set(named.flatMap((section) => section.keys));

/** Not offered: the schema link, and `no-git`, which is `git` inverted. */
const hidden = new Set(["$schema", "no-git"]);

export const sections: Section[] = [
  ...named,
  {
    title: "Other",
    keys: Object.keys(schema.properties ?? {}).filter((key) => !known.has(key) && !hidden.has(key)),
  },
];
