import { describe as suite, expect, test } from "vitest";
import {
  describe,
  diff,
  environmentVariable,
  merge,
  normalize,
  schema,
  validate,
  type JsonObject,
} from "./config";
import { sections } from "./sections";

suite("diff", () => {
  test("names only the keys that changed", () => {
    const raw = { rag: true, llm: { model: "a", timeout_secs: 60 }, read: ["x"] };
    const draft = { llm: { model: "b", timeout_secs: 60 }, read: ["x", "y"], brave: false };
    expect(diff(raw, draft)).toEqual([
      { kind: "set", path: ["llm", "model"], value: "b" },
      { kind: "set", path: ["read"], value: ["x", "y"] },
      { kind: "set", path: ["brave"], value: false },
      { kind: "remove", path: ["rag"] },
    ]);
    expect(diff(raw, raw)).toEqual([]);
  });

  test("a short sap_adt is written as an object only when it changes", () => {
    const raw: JsonObject = { sap_adt: true };
    expect(diff(raw, normalize(raw))).toEqual([]);
    const value = { enabled: true, url: "https://sap" };
    expect(diff(raw, { sap_adt: value })).toEqual([{ kind: "set", path: ["sap_adt"], value }]);
    expect(diff(raw, {})).toEqual([{ kind: "remove", path: ["sap_adt"] }]);
  });
});

test("merge works key by key and replaces lists", () => {
  expect(
    merge({ llm: { model: "a", max_retries: 3 }, read: ["x"] }, { llm: { model: "b" }, read: [] }),
  ).toEqual({ llm: { model: "b", max_retries: 3 }, read: [] });
});

suite("validate", () => {
  const messages = (config: JsonObject) =>
    validate(schema, config).map(({ path, message }) => `${path}: ${message}`);

  test("accepts what persuader accepts", () => {
    expect(
      messages({
        read: "README.md",
        "context-compaction-threshold": 1,
        mcp_servers: { docs: { url: "https://example.com", oauth: { scopes: "a b" } } },
        lsp_servers: { rust: { settings: { any: [1] } } },
      }),
    ).toEqual([]);
  });

  test("explains mistakes", () => {
    expect(
      messages({
        "map-tokens": -1,
        "lsp-timeout": 1.5,
        "context-compaction-threshold": 0,
        "chat-mode": "chat",
        typo: 1,
        mcp_servers: { docs: { oauth: { redirect_port: 70000 } } },
        team: { agents: { reviewer: {} } },
      }),
    ).toEqual([
      "map-tokens: must be at least 0",
      "lsp-timeout: expected a whole number",
      "context-compaction-threshold: must be greater than 0",
      "chat-mode: must be one of code, ask, architect",
      "typo: is not a known key",
      "mcp_servers.docs: needs command or url",
      "mcp_servers.docs.oauth.redirect_port: must be at most 65535",
      "team.agents.reviewer: needs prompt",
    ]);
  });
});

test("descriptions lose the command line part, which names the variable", () => {
  const node = schema.properties!["map-tokens"]!;
  expect(environmentVariable(node)).toBe("PERSUADER_MAP_TOKENS");
  expect(describe(node)).toBe("Token budget for the repository map (0 disables the map).");
});

test("every schema key is in exactly one section", () => {
  const keys = sections.flatMap((section) => section.keys);
  expect(new Set(keys).size).toBe(keys.length);
  const expected = Object.keys(schema.properties!).filter(
    (key) => key !== "$schema" && key !== "no-git",
  );
  expect([...keys].sort()).toEqual(expected.sort());
});
