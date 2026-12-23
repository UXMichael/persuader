// The commands of src-tauri/src (config.rs, agent.rs) and the native dialogs.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ask, open } from "@tauri-apps/plugin-dialog";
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

/** Resolves when the agent is ready, rejects with an `AgentError`. */
export const startAgent = (project: string) =>
  invoke<{ id: number; version: string }>("start_agent", { project });

export const stopAgent = () => invoke<void>("stop_agent");

/** Reports an agent that ended without being stopped. */
export const onAgentExited = (handler: (exit: AgentError & { id: number }) => void) =>
  listen<AgentError & { id: number }>("agent-exited", (event) => handler(event.payload));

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
