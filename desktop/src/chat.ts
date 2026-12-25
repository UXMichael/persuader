// The conversation as a list of items, built from the agent's events.
import type { AgentEvent, FileDiff, SessionUpdate, ToolContent, Usage } from "./api";
import type { Json } from "./config";
import { t } from "./i18n";

export type Item =
  | { kind: "user" | "agent" | "thought"; text: string }
  | ToolItem
  | { kind: "note"; text: string; error?: boolean }
  /** What the answer above used. */
  | { kind: "usage"; usage: Usage };

export interface ToolItem {
  kind: "tool";
  id: string;
  title: string;
  /** The team member or subagent that made the call. */
  agent?: string;
  status: string;
  input?: Json;
  output: string;
  diffs: FileDiff[];
}

/** Splits the content of a tool call into its text and the edited files. */
function details(content: ToolContent[]): Pick<ToolItem, "output" | "diffs"> {
  return {
    output: content
      .flatMap((part) => (part.type === "content" ? [part.content.text ?? ""] : []))
      .join("\n"),
    diffs: content.filter((part) => part.type === "diff"),
  };
}

export function applyEvents(items: Item[], events: AgentEvent[]): Item[] {
  const next = [...items];
  for (const event of events) {
    switch (event.type) {
      case "update":
        applyUpdate(next, event.update);
        break;
      case "turnEnded":
        if (event.error) next.push({ kind: "note", text: event.error, error: true });
        else if (event.stopReason === "cancelled") next.push({ kind: "note", text: t("agent:note.stopped") });
        break;
    }
  }
  return next;
}

/** Changes the list, but never an item: unchanged items are not rendered again. */
function applyUpdate(items: Item[], update: SessionUpdate) {
  switch (update.sessionUpdate) {
    case "user_message_chunk":
      items.push({ kind: "user", text: update.content.text ?? "" });
      break;
    case "agent_message_chunk":
    case "agent_thought_chunk": {
      const kind = update.sessionUpdate === "agent_message_chunk" ? "agent" : "thought";
      const text = update.content.text ?? "";
      const last = items.at(-1);
      if (last?.kind === kind) items[items.length - 1] = { kind, text: last.text + text };
      else items.push({ kind, text });
      break;
    }
    case "session_info_update": {
      const usage = update._meta?.persuader?.usage;
      if (usage) items.push({ kind: "usage", usage: usage.answer });
      break;
    }
    case "tool_call":
      items.push({
        kind: "tool",
        id: update.toolCallId,
        title: update.title,
        agent: update._meta?.persuader?.agent,
        status: update.status ?? "pending",
        input: update.rawInput,
        ...details(update.content ?? []),
      });
      break;
    case "tool_call_update": {
      // Ids start again with every session, so the latest one counts.
      const index = items.findLastIndex(
        (item) => item.kind === "tool" && item.id === update.toolCallId,
      );
      const item = items[index];
      if (item?.kind !== "tool") break;
      items[index] = {
        ...item,
        title: update.title ?? item.title,
        status: update.status ?? item.status,
        input: update.rawInput ?? item.input,
        ...(update.content && details(update.content)),
      };
      break;
    }
  }
}

/**
 * Text for a decision: characters that are invisible or change the reading
 * direction are written as escapes, so they cannot disguise a tool call.
 */
export const visible = (text: string) =>
  text.replace(
    /[\u0000-\u0009\u000b-\u001f\u007f-\u009f\u00ad\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/g,
    (char) => `\\u${char.charCodeAt(0).toString(16).padStart(4, "0")}`,
  );

/** Like `visible` for the text of a file, where tabs and line endings are normal. */
export const visibleFile = (text: string) =>
  text.replace(/\r\n/g, "\n").split("\t").map(visible).join("\t");
