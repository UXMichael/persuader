// The commands of src-tauri/src (config.rs, agent.rs) and the native dialogs.
import { Channel, invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ask, open } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { Change as ConfigChange, Json, JsonObject } from "./config";

export type LayerId = "user" | "repository" | "project";

export interface Layer {
  id: LayerId;
  path: string;
  exists: boolean;
  values: JsonObject;
  error: string | null;
}

export interface Snapshot {
  layers: Layer[];
  /** The Git root the open project belongs to. */
  repository: string | null;
  environment: string[];
}

export const loadConfig = (project: string | null) =>
  invoke<Snapshot>("load_config", { project });

export const saveConfig = (project: string | null, layer: LayerId, changes: ConfigChange[]) =>
  invoke<Snapshot>("save_config", { project, layer, changes });

/** A built-in provider of liter-llm, chosen with the model prefix `<name>/`. */
export interface Provider {
  name: string;
  label: string;
}

export const listProviders = () => invoke<Provider[]>("list_providers");

/**
 * The models the provider of an `llm` object offers, null if it has no list.
 * `main`: the top-level object, which the CLI's variables apply to.
 */
export const listModels = (config: JsonObject, main: boolean) =>
  invoke<string[] | null>("list_models", { config, main });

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
  /** Whether this version can manage the files in the chat. */
  files: boolean;
  /** Whether this version can take back its edits. */
  undo: boolean;
  /** Whether this version can manage memory notes and documents. */
  memory: boolean;
  docs: boolean;
  /** Whether this version stores its sessions. */
  sessions: boolean;
  sessionId: string;
}

export interface ChatFile {
  /** Relative to the project, absolute outside of it. */
  path: string;
  readOnly: boolean;
  /** Estimated size; null when the file is missing or no text. */
  tokens: number | null;
}

/** Edits the agent wrote together. */
export interface Change {
  id: number;
  files: string[];
  commit: { id: string; message: string } | null;
}

/** The ACP `session/update` kinds the app shows; others are ignored. */
export type SessionUpdate =
  | {
      /** The user's own messages arrive only from a stored session. */
      sessionUpdate: "user_message_chunk" | "agent_message_chunk" | "agent_thought_chunk";
      content: { type: string; text?: string };
    }
  | { sessionUpdate: "available_commands_update"; availableCommands: Command[] }
  | { sessionUpdate: "current_mode_update"; currentModeId: string }
  | ({ sessionUpdate: "tool_call"; title: string } & ToolCall)
  | ({ sessionUpdate: "tool_call_update"; title?: string } & ToolCall);

/** A slash command; it is sent as a message `/name arguments`. */
export interface Command {
  name: string;
  description: string;
  /** Missing if the command takes no arguments. */
  input?: { hint: string } | null;
}

interface ToolCall {
  toolCallId: string;
  status?: string;
  rawInput?: Json;
  content?: ToolContent[];
}

export type ToolContent =
  | { type: "content"; content: { type: string; text?: string } }
  | FileDiff
  | { type: "terminal" };

/** The whole file before (null: it is new) and after an edit. */
export interface FileDiff {
  type: "diff";
  path: string;
  oldText?: string | null;
  newText: string;
}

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

/**
 * Resolves when the agent is ready, rejects with an `AgentError`. With the id
 * of a stored session its conversation arrives as events.
 */
export const startAgent = (
  project: string,
  session: string | null,
  onEvent: (event: AgentEvent) => void,
) => invoke<AgentInfo>("start_agent", { project, session, onEvent: new Channel(onEvent) });

/** A stored session. */
export interface SessionInfo {
  sessionId: string;
  title?: string | null;
  /** ISO 8601 */
  updatedAt?: string | null;
}

/** The latest first. */
export const listSessions = (project: string) =>
  invoke<SessionInfo[]>("list_sessions", { project });

export const deleteSession = (session: string) => invoke<void>("delete_session", { session });

export const stopAgent = () => invoke<void>("stop_agent");

/** Resolves when the prompt is sent; the answer arrives as events. */
export const sendPrompt = (text: string) => invoke<void>("send_prompt", { text });

export const cancelPrompt = () => invoke<void>("cancel_prompt");

export const setMode = (mode: string) => invoke<void>("set_mode", { mode });

// The next six work only between two answers of the agent. The first three
// return the files then in the chat.
export const chatFiles = () => invoke<ChatFile[]>("chat_files");

/** Adds files, or changes whether the model may edit them. */
export const addFiles = (paths: string[], readOnly: boolean) =>
  invoke<ChatFile[]>("add_files", { paths, readOnly });

export const dropFiles = (paths: string[]) => invoke<ChatFile[]>("drop_files", { paths });

/** The latest change of the session that can be undone. */
export const lastChange = () => invoke<Change | null>("last_change");

/** Restores the files and removes the commit; returns the change before. */
export const undoChange = (id: number) => invoke<Change | null>("undo_change", { id });

export const projectFiles = () => invoke<string[]>("project_files");

/** `user`: for all projects. */
export type Scope = "project" | "user";

export interface Note {
  scope: Scope;
  name: string;
  description: string;
  path: string;
}

export interface NoteText {
  description: string;
  text: string;
}

export interface Document {
  scope: Scope;
  /** Path below the folder of its scope. */
  name: string;
  path: string;
  bytes: number;
}

export interface Documents {
  /** Null when the config switches the search off. */
  documents: Document[] | null;
  formats?: string;
}

export interface Excerpt {
  location: string;
  title: string;
  text: string;
}

/** How a search ranked: by meaning, or else by keywords. */
export interface Found {
  semantic: boolean;
  warning: string | null;
}

// Notes and documents; like the files only between two answers.
const knowledge = <T>(method: string, params: Record<string, unknown> = {}) =>
  invoke<T>("knowledge", { method, params });

/** Null when the config switches the memory off. */
export const listNotes = async () =>
  (await knowledge<{ notes: Note[] | null }>("memory/list")).notes;

export const searchNotes = (query: string) =>
  knowledge<Found & { notes: Note[] }>("memory/search", { query });

export const readNote = ({ scope, name }: Note) =>
  knowledge<NoteText>("memory/read", { scope, name });

/** Replaces the note `name`, or creates one when it is null. */
export const writeNote = (scope: Scope, name: string | null, text: NoteText) =>
  knowledge<unknown>("memory/write", { scope, ...(name !== null && { name }), ...text });

export const deleteNote = ({ scope, name }: Note) =>
  knowledge<unknown>("memory/delete", { scope, name });

export const listDocuments = () => knowledge<Documents>("docs/list");

export const searchDocuments = (query: string) =>
  knowledge<Found & { excerpts: Excerpt[] }>("docs/search", { query });

/** Copies files and folders to the documents. */
export const addDocuments = (scope: Scope, paths: string[]) =>
  knowledge<unknown>("docs/add", { scope, paths });

export const deleteDocument = ({ scope, name }: Document) =>
  knowledge<unknown>("docs/delete", { scope, name });

/** Answers a permission request; without an option it is rejected. */
export const answerPermission = (id: number, option: string | null) =>
  invoke<void>("answer_permission", { id, option });

/** Opens a link in the browser. */
export const openLink = (url: string) => openUrl(url);

export const chooseFolder = () => open({ directory: true, title: "Open project folder" });

export const chooseFiles = (project: string) =>
  open({ multiple: true, defaultPath: project, title: "Add files to the chat" });

export const chooseDocuments = (folder: boolean) =>
  open({ multiple: true, directory: folder, title: "Add documents" });

export const confirmDelete = (name: string) =>
  ask(`“${name}” will be deleted. This cannot be undone.`, {
    title: "Delete?",
    kind: "warning",
    okLabel: "Delete",
    cancelLabel: "Keep",
  });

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
