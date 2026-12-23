// The commands of src-tauri/src/config.rs and the native dialogs.
import { invoke } from "@tauri-apps/api/core";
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
