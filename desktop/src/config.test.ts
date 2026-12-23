import { describe as suite, expect, test } from "vitest";
import {
  describe,
  diff,
  environmentVariable,
  merge,
  normalize,
  resolve,
  schema,
  type JsonObject,
} from "./config";
import { keysOf, pageOf, pages, splitKey } from "./sections";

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

test("descriptions lose the command line part, which names the variable", () => {
  const node = schema.properties!["map-tokens"]!;
  expect(environmentVariable(node)).toBe("PERSUADER_MAP_TOKENS");
  expect(describe(node)).toBe("Token budget for the repository map (0 disables the map).");
});

test("every schema key is on exactly one page", () => {
  const keys = pages.flatMap(keysOf);
  expect(new Set(keys).size).toBe(keys.length);
  const spread = new Set(keys.map(splitKey).flatMap(([top, name]) => (name ? [top] : [])));
  const expected = Object.keys(schema.properties!)
    .filter((key) => key !== "$schema" && key !== "no-git")
    .flatMap((key) =>
      spread.has(key)
        ? Object.keys(resolve(schema.properties![key]!).properties!).map((name) => `${key}.${name}`)
        : [key],
    );
  expect([...keys].sort()).toEqual(expected.sort());
});

test("a path leads to the page with its field", () => {
  expect(pageOf("llm.max_retries")?.id).toBe("requests");
  expect(pageOf("llm.provider")?.id).toBe("provider");
  expect(pageOf("llm.providers[1].name")?.id).toBe("provider");
  expect(pageOf("team.agents.a.llm.model")?.id).toBe("members");
  // The object as a whole is wrong.
  expect(pageOf("llm")?.id).toBe("provider");
  expect(pageOf("unknown")).toBeUndefined();
});
