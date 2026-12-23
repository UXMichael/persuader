import { expect, test } from "vitest";
import type { AgentEvent, SessionUpdate } from "./api";
import { applyEvents, visible, type Item } from "./chat";

const update = (update: SessionUpdate): AgentEvent => ({ type: "update", update });
const chunk = (kind: "message" | "thought", text: string) =>
  update({ sessionUpdate: `agent_${kind}_chunk`, content: { type: "text", text } });

test("chunks of one kind are joined, tool calls separate them", () => {
  const before: Item[] = [{ kind: "user", text: "hi" }];
  const items = applyEvents(before, [
    chunk("thought", "hm"),
    chunk("message", "a"),
    chunk("message", "b"),
    update({ sessionUpdate: "tool_call", toolCallId: "tool-0", title: "fs/read", rawInput: { path: "x" } }),
    update({ sessionUpdate: "tool_call_update", toolCallId: "tool-0", status: "completed", content: [{ type: "content", content: { type: "text", text: "text" } }] }),
    chunk("message", "c"),
  ]);
  expect(items).toEqual([
    { kind: "user", text: "hi" },
    { kind: "thought", text: "hm" },
    { kind: "agent", text: "ab" },
    {
      kind: "tool",
      id: "tool-0",
      title: "fs/read",
      status: "completed",
      input: { path: "x" },
      output: "text",
      diffs: [],
    },
    { kind: "agent", text: "c" },
  ]);
  expect(items[0]).toBe(before[0]);
  expect(before).toHaveLength(1);
});

test("an update belongs to the latest call with its id", () => {
  const call = update({ sessionUpdate: "tool_call", toolCallId: "tool-0", title: "x" });
  const failed = update({ sessionUpdate: "tool_call_update", toolCallId: "tool-0", status: "failed" });
  const statuses = applyEvents([], [call, call, failed]).map((item) =>
    item.kind === "tool" ? item.status : "",
  );
  expect(statuses).toEqual(["pending", "failed"]);
});

test("the end of a turn is only mentioned when something is unusual", () => {
  const end = (stopReason: string | null, error: string | null) =>
    applyEvents([], [{ type: "turnEnded", stopReason, error }]);
  expect(end("end_turn", null)).toEqual([]);
  expect(end("cancelled", null)).toEqual([{ kind: "note", text: "Stopped." }]);
  expect(end(null, "no model")).toEqual([{ kind: "note", text: "no model", error: true }]);
});

test("disguising characters become visible, normal text stays", () => {
  expect(visible("rm \u202etxt.exe\u200b")).toBe("rm \\u202etxt.exe\\u200b");
  expect(visible("größe 日本 👍\n  ok")).toBe("größe 日本 👍\n  ok");
});
