// The commands of src-tauri/src (config.rs, agent.rs) and the native dialogs.
import { Channel, invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ask, open } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { Change, Json, JsonObject } from "./config";

export type LayerId = "user" | "repository" | "project";

export interface Layer {
  id: LayerId;
  path: string;
  exists: boolean;
  legacy: boolean;
  values: JsonObject;
  error: string | null;
}

export interface Snapshot {
  layers: Layer[];
  environment: string[];
}

export type { Change, Json };

export const loadConfig = (project: string | null) =>
  invoke<Snapshot>("load_config", { project });

export const saveConfig = (project: string | null, layer: LayerId, changes: Change[]) =>
  invoke<Snapshot>("save_config", { project, layer, changes });

export interface AgentError {
  message: string;
  /** The last lines of the agent's stderr. */
  log: string[];
}

export interface Mode {
  id: string;
  name: string;
  description?: string;
}

export interface AgentInfo {
  version: string;
  modes: { currentModeId: string; availableModes: Mode[] };
}

/** The ACP `session/update` kinds the app shows; others are ignored. */
export type SessionUpdate =
  | {
      sessionUpdate: "agent_message_chunk" | "agent_thought_chunk";
      content: { type: string; text?: string };
    }
  | { sessionUpdate: "tool_call"; toolCallId: string; title: string; status?: string }
  | { sessionUpdate: "tool_call_update"; toolCallId: string; title?: string; status?: string };

/** A tool call the agent runs only if the user allows it. */
export interface Permission {
  id: number;
  title: string;
  input: Json;
  options: { optionId: string; name: string; kind: string }[];
}

export type AgentEvent =
  | { type: "update"; update: SessionUpdate }
  | ({ type: "permission" } & Permission)
  | { type: "turnEnded"; stopReason: string | null; error: string | null }
  | ({ type: "exited" } & AgentError);

/** Resolves when the agent is ready, rejects with an `AgentError`. */
export const startAgent = (project: string, onEvent: (event: AgentEvent) => void) =>
  invoke<AgentInfo>("start_agent", { project, onEvent: new Channel(onEvent) });

export const stopAgent = () => invoke<void>("stop_agent");

/** Resolves when the prompt is sent; the answer arrives as events. */
export const sendPrompt = (text: string) => invoke<void>("send_prompt", { text });

export const cancelPrompt = () => invoke<void>("cancel_prompt");

export const setMode = (mode: string) => invoke<void>("set_mode", { mode });

/** Answers a permission request; without an option it is rejected. */
export const answerPermission = (id: number, option: string | null) =>
  invoke<void>("answer_permission", { id, option });

/** Opens a link in the browser. */
export const openLink = (url: string) => openUrl(url);

export const chooseFolder = () => open({ directory: true, title: "Open project folder" });

export const confirmDiscard = () =>
  ask("Unsaved changes will be lost.", {
    title: "Discard changes?",
    kind: "warning",
    okLabel: "Discard",
    cancelLabel: "Keep editing",
  });

/** Asks before the window closes while `hasChanges` returns true. */
export const guardClose = (hasChanges: () => boolean) =>
  getCurrentWindow().onCloseRequested(async (event) => {
    if (hasChanges() && !(await confirmDiscard())) event.preventDefault();
  });
