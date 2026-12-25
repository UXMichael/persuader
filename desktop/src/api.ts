// The commands of src-tauri/src and the native dialogs. What concerns a running
// agent names the task it belongs to first.
import { Channel, invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ask, open } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { Theme } from "@uxmichael/glut";
import type { Change as ConfigChange, Json, JsonObject } from "./config";
import { t, type LanguageChoice } from "./i18n";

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

/** The app's own settings, `gui.json`; see src-tauri/src/settings.rs. */
export interface Settings {
  theme: Theme;
  language: LanguageChoice;
  /** The one in front. */
  project: string | null;
  openProjects: string[];
  /** All known ones, the one opened last first. */
  projects: string[];
  setupSkipped: string[];
  sidePanelCollapsed: boolean;
  taskListCollapsed: boolean;
  favoriteModels: string[];
  hiddenModels: string[];
}

export interface LoadedSettings {
  path: string;
  settings: Settings;
  error: string | null;
}

export type SettingsChange =
  | { kind: "theme"; theme: Theme }
  | { kind: "language"; language: LanguageChoice }
  | { kind: "openProject"; path: string }
  | { kind: "closeProject"; path: string }
  | { kind: "forgetProject"; path: string }
  | { kind: "skipSetup"; path: string; on: boolean }
  | { kind: "collapseSidePanel"; on: boolean }
  | { kind: "collapseTaskList"; on: boolean }
  | { kind: "favoriteModel" | "hideModel"; model: string; on: boolean };

export const loadSettings = () => invoke<LoadedSettings>("load_settings");

export const changeSettings = (change: SettingsChange) =>
  invoke<Settings>("change_settings", { change });

/** Where models come from; its id is the prefix of their ids. */
export interface ModelSource {
  id: string;
  kind: "config" | "claudeCli" | "profile";
  name: string;
  provider: string;
  baseUrl: string | null;
  apiKeyEnv: string | null;
  /** The variable `apiKeyEnv` is not set for the app. */
  keyMissing: boolean;
}

export interface Library {
  path: string;
  sources: ModelSource[];
  error: string | null;
}

/** An entry of `models.json`, prices in USD per million tokens. */
export interface ModelValues {
  context_window?: number;
  max_output_tokens?: number;
  input_price?: number;
  output_price?: number;
}

export interface LibraryModel {
  id: string;
  /** The provider's own name of the model. */
  name: string;
  /** What the user entered. */
  own: ModelValues | null;
  /** That, completed with what is known. */
  values: ModelValues;
}

/** `problem`: why the provider's list is missing. */
export interface SourceModels {
  models: LibraryModel[];
  problem: string | null;
}

export interface Profile {
  name?: string;
  provider: string;
  base_url?: string;
  api_key_env?: string;
}

/** Why something was not saved; `field` is the key of the wrong value. */
export interface Refused {
  field: string | null;
  message: string;
}

export const loadLibrary = () => invoke<Library>("load_library");

export const libraryModels = (source: string) =>
  invoke<SourceModels>("library_models", { source });

/** Rejects with `Refused`, like `saveModel`. */
export const saveProfile = (id: string, profile: Profile, create: boolean) =>
  invoke<Library>("save_profile", { id, profile, create });

export const deleteProfile = (id: string) => invoke<Library>("delete_profile", { id });

export const saveModel = (id: string, model: ModelValues) =>
  invoke<void>("save_model", { id, model });

export const deleteModel = (id: string) => invoke<void>("delete_model", { id });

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
  /** Null if this version cannot change it. */
  model: string | null;
  /** What can be chosen for the chat; the agent profiles only if the config has some. */
  options: ConfigOption[];
  /** Whether this version can manage the files in the chat. */
  files: boolean;
  /** Whether this version can take back its edits. */
  undo: boolean;
  /** Whether this version can manage memory notes and documents. */
  memory: boolean;
  docs: boolean;
  /** Whether this version shows the team. */
  team: boolean;
  /** Whether this version stores its sessions. */
  sessions: boolean;
  sessionId: string;
}

/** An ACP session config option, such as the agent profile. */
export interface ConfigOption {
  id: string;
  currentValue: Json;
  options?: { value: string; name: string; description?: string }[];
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

/** What requests to models used, including commit messages and team members. */
export interface Usage {
  requests: number;
  promptTokens: number;
  completionTokens: number;
  /** The part of `promptTokens` the provider had in its cache. */
  cachedTokens: number;
  /** USD; null if no price is known. */
  cost: number | null;
  /** Requests that are missing in `cost`. */
  unpriced: number;
  /** Requests whose tokens the server did not report. */
  estimated: number;
}

/** The ACP `session/update` kinds the app shows; others are ignored. */
export type SessionUpdate =
  | {
      /** The user's own messages arrive only from a stored session. */
      sessionUpdate: "user_message_chunk" | "agent_message_chunk" | "agent_thought_chunk";
      content: { type: string; text?: string };
    }
  | { sessionUpdate: "available_commands_update"; availableCommands: Command[] }
  /** Tokens in the context window. */
  | { sessionUpdate: "usage_update"; used: number; size: number }
  | {
      sessionUpdate: "session_info_update";
      _meta?: { persuader?: { usage?: { answer: Usage; session: Usage } } };
    }
  /** The steps of the task, all of them every time. */
  | { sessionUpdate: "plan"; entries: Todo[] }
  | { sessionUpdate: "current_mode_update"; currentModeId: string }
  | { sessionUpdate: "config_option_update"; configOptions: ConfigOption[] }
  | ({ sessionUpdate: "tool_call"; title: string; _meta?: { persuader?: { agent?: string } } } & ToolCall)
  | ({ sessionUpdate: "tool_call_update"; title?: string } & ToolCall);

/** A step of a longer task. */
export interface Todo {
  content: string;
  status: "pending" | "in_progress" | "completed";
}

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

/** A part of the config section `approvals`. */
export interface ApprovalRules {
  tools?: Record<string, string>;
  allow_commands?: string[];
}

/** A tool call the agent runs only if the user allows it. */
export interface Permission {
  id: number;
  title: string;
  input: Json;
  /** The kind of the call: `edit`, `execute`, `fetch`, ... */
  kind?: string | null;
  /** The change an edit would make. */
  content?: ToolContent[] | null;
  /** The `approvals` section that would answer this question. */
  rule?: ApprovalRules | null;
  /** The team member or subagent that asks. */
  agent?: string | null;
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
  task: string,
  project: string,
  session: string | null,
  onEvent: (event: AgentEvent) => void,
  /** The Kanban board whose team the agent leads. */
  board: string | null,
) => invoke<AgentInfo>("start_agent", { task, project, session, board, onEvent: new Channel(onEvent) });

/** A stored session. */
export interface SessionInfo {
  sessionId: string;
  title?: string | null;
  /** ISO 8601 */
  updatedAt?: string | null;
}

/** The latest first. */
export const listSessions = (task: string, project: string) =>
  invoke<SessionInfo[]>("list_sessions", { task, project });

export const deleteSession = (task: string, session: string) =>
  invoke<void>("delete_session", { task, session });

export const stopAgent = (task: string) => invoke<void>("stop_agent", { task });

/** Stops the agents and closes the terminals of all tasks. */
export const stopAgents = () => invoke<void>("stop_agents");

/** Resolves when the prompt is sent; the answer arrives as events. */
export const sendPrompt = (task: string, text: string) =>
  invoke<void>("send_prompt", { task, text });

/** The user's comment on a line of a change. */
export interface ReviewComment {
  path: string;
  /** The number of the line in the new file, for a removed one in the old. */
  line: number;
  removed: boolean;
  /** The text of the line. */
  code: string;
  text: string;
}

/** The comments and `text` as one message for the agent that works in `folder`. */
export const reviewMessage = (folder: string, comments: ReviewComment[], text: string) =>
  invoke<string>("review_message", { folder, comments, text });

export const cancelPrompt = (task: string) => invoke<void>("cancel_prompt", { task });

export const setMode = (task: string, mode: string) => invoke<void>("set_mode", { task, mode });

/** Changes the model of the open chat and returns the one then in use. */
export const setModel = (task: string, model: string) =>
  invoke<string>("set_model", { task, model });

/** Chooses the agent profile of the open chat, which can bring another mode and model. */
export const setProfile = (task: string, profile: string) =>
  invoke<ConfigOption[]>("set_profile", { task, profile });

// The next six work only between two answers of the agent. The first three
// return the files then in the chat.
export const chatFiles = (task: string) => invoke<ChatFile[]>("chat_files", { task });

/** Adds files, or changes whether the model may edit them. */
export const addFiles = (task: string, paths: string[], readOnly: boolean) =>
  invoke<ChatFile[]>("add_files", { task, paths, readOnly });

export const dropFiles = (task: string, paths: string[]) =>
  invoke<ChatFile[]>("drop_files", { task, paths });

/** The latest change of the session that can be undone. */
export const lastChange = (task: string) => invoke<Change | null>("last_change", { task });

/** Restores the files and removes the commit; returns the change before. */
export const undoChange = (task: string, id: number) =>
  invoke<Change | null>("undo_change", { task, id });

export const projectFiles = (task: string) => invoke<string[]>("project_files", { task });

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
const knowledge = <T>(task: string, method: string, params: Record<string, unknown> = {}) =>
  invoke<T>("knowledge", { task, method, params });

/** Null when the config switches the memory off. */
export const listNotes = async (task: string) =>
  (await knowledge<{ notes: Note[] | null }>(task, "memory/list")).notes;

export const searchNotes = (task: string, query: string) =>
  knowledge<Found & { notes: Note[] }>(task, "memory/search", { query });

export const readNote = (task: string, { scope, name }: Note) =>
  knowledge<NoteText>(task, "memory/read", { scope, name });

/** Replaces the note `name`, or creates one when it is null. */
export const writeNote = (task: string, scope: Scope, name: string | null, text: NoteText) =>
  knowledge<unknown>(task, "memory/write", { scope, ...(name !== null && { name }), ...text });

export const deleteNote = (task: string, { scope, name }: Note) =>
  knowledge<unknown>(task, "memory/delete", { scope, name });

/** `agent`: the documents only this agent of the team has, here and below. */
export const listDocuments = (task: string, agent?: string) =>
  knowledge<Documents>(task, "docs/list", { agent });

export const searchDocuments = (task: string, query: string) =>
  knowledge<Found & { excerpts: Excerpt[] }>(task, "docs/search", { query });

/** Copies files and folders to the documents. */
export const addDocuments = (task: string, scope: Scope, paths: string[], agent?: string) =>
  knowledge<unknown>(task, "docs/add", { scope, paths, agent });

export const deleteDocument = (task: string, { scope, name }: Document, agent?: string) =>
  knowledge<unknown>(task, "docs/delete", { scope, name, agent });

export interface McpServer {
  name: string;
  /** Whether it belongs to the agent; otherwise all agents share it. */
  own: boolean;
  connected: boolean;
  tools: { name: string; description: string | null }[];
}

/** An agent of the team, see src/team/overview.rs. */
export interface TeamAgent {
  name: string;
  /** Its name among the agents of all teams, which its documents go by. */
  id: string;
  lead: boolean;
  /** Null for the lead. */
  description: string | null;
  prompt: string;
  model: string;
  mode: string;
  mcpServers: McpServer[];
  sharedMcpServers: boolean;
  sharedDocs: boolean;
  /** Only its own; null when the config switches the search off. */
  documents: Document[] | null;
}

export interface Team {
  /** `default` for the one in `team` of the config, else its name in `teams`. */
  name: string;
  /** Whether it works in this chat. */
  enabled: boolean;
  /** Whether the agents are set up and their servers started. */
  running: boolean;
  sharedDocuments: number | null;
  /** The lead first. */
  agents: TeamAgent[];
}

/**
 * The team `name`, or the one of the chat, and the names of all teams. `team` is null when
 * the config has none for the chat.
 */
export const getTeam = (task: string, name: string | null) =>
  knowledge<{ team: Team | null; teams: string[] }>(task, "team/get", name === null ? {} : { team: name });

/** Answers a permission request; without an option it is rejected. */
export const answerPermission = (task: string, id: number, option: string | null) =>
  invoke<void>("answer_permission", { task, id, option });

/** A Git worktree made for one task; see src-tauri/src/worktrees.rs. */
export interface Worktree {
  path: string;
  /** The folder in it that matches the project. */
  folder: string;
  title: string;
  /** What the agent is to do; null when the task only has a title. */
  description: string | null;
  /** Null when no branch is checked out. */
  branch: string | null;
}

/** What a worktree holds that the project does not have. */
export interface WorktreeState {
  branch: string | null;
  /** The branch of the project folder. */
  target: string | null;
  /** Commits the project folder's branch does not have. */
  commits: number;
  /** Commits of no branch: removing the worktree loses them. */
  looseCommits: number;
  /** The first files with changes that are not committed, and how many there are. */
  files: string[];
  fileCount: number;
  ignored: string[];
  ignoredCount: number;
  token: string;
}

/** `problem`: why the project can have none. */
export const listWorktrees = (project: string) =>
  invoke<{ problem: string | null; worktrees: Worktree[] }>("list_worktrees", { project });

/** Without a title the description gives one. */
export const createWorktree = (project: string, title: string, description: string) =>
  invoke<Worktree>("create_worktree", { project, title, description });

export const worktreeState = (project: string, path: string) =>
  invoke<WorktreeState>("worktree_state", { project, path });

/**
 * Deletes the worktree unless it has changed since the state with this token.
 * Returns the branch if it stays, because its commits are not merged.
 */
export const removeWorktree = (project: string, path: string, token: string) =>
  invoke<string | null>("remove_worktree", { project, path, token });

/** Merges into the branch of the project folder; returns how many commits. */
export const mergeWorktree = (project: string, path: string) =>
  invoke<number>("merge_worktree", { project, path });

/** The state of a work item, in the order of the lanes; see crates/persuader-boards. */
export const LANES = ["backlog", "ready", "in_progress", "review", "done"] as const;
export type Lane = (typeof LANES)[number];

export const ITEM_KINDS = ["epic", "user_story", "bug", "task"] as const;
export type ItemKind = (typeof ITEM_KINDS)[number];

export type Author = { kind: "user" } | { kind: "system" } | { kind: "agent"; name: string };

export interface ItemComment {
  author: Author;
  /** Markdown, untrusted. */
  text: string;
  /** Seconds since 1970. */
  time: number;
}

export interface WorkItem {
  id: number;
  kind: ItemKind;
  title: string;
  description: string;
  lane: Lane;
  /** The item the team made it out of. */
  parent: number | null;
  author: Author;
  /** The team cannot go on without the user. */
  blocked: boolean;
  comments: ItemComment[];
}

export interface Board {
  id: string;
  name: string;
  /** `default` for the one in `team` of the config, else its name in `teams`. */
  team: string | null;
  /** Whether the team starts by itself when there is something to do. */
  active: boolean;
  /** Why it stopped, unless the user stopped it. */
  problem: string | null;
  /** Whether the team works in a worktree of its own. */
  separate: boolean;
  /** The `path` of that worktree, once there is one. */
  worktree: string | null;
  /** Goes up with every change. */
  revision: number;
  /** In the order they are shown in and worked off. */
  items: WorkItem[];
  hasWork: boolean;
  /** Items in progress that wait for their parts. */
  waiting: number[];
}

export interface Draft {
  kind: ItemKind;
  title: string;
  description: string;
}

export type BoardChange =
  | { kind: "rename"; name: string }
  | { kind: "assign"; team: string | null }
  | { kind: "activate"; on: boolean; problem?: string }
  | { kind: "add"; draft: Draft; lane: Lane }
  | { kind: "edit"; item: number; draft: Draft }
  /** In front of `before`, or to the end of the lane. */
  | { kind: "move"; item: number; lane: Lane; before: number | null }
  | { kind: "comment"; item: number; text: string }
  | { kind: "delete"; item: number };

/** `problems`: boards that cannot be read and why. */
export const listBoards = (project: string) =>
  invoke<{ boards: Board[]; problems: string[] }>("list_boards", { project });

export const createBoard = (project: string, name: string, team: string | null, separate: boolean) =>
  invoke<Board>("create_board", { project, name, team, separate });

export const changeBoard = (project: string, board: string, change: BoardChange) =>
  invoke<Board>("change_board", { project, board, change });

/** Gives the board to the project `target`; its team waits to be started there. */
export const moveBoard = (project: string, board: string, target: string, team: string | null, separate: boolean) =>
  invoke<Board>("move_board", { project, board, target, team, separate });

/** Its worktree stays. */
export const deleteBoard = (project: string, board: string) =>
  invoke<void>("delete_board", { project, board });

/** Where the team works; creates the worktree if there is none. Null for the project folder. */
export const boardWorktree = (project: string, board: string) =>
  invoke<Worktree | null>("board_worktree", { project, board });

export interface TerminalSize {
  rows: number;
  cols: number;
}

export type TerminalEvent =
  /** `bytes` is to be acknowledged once the text is drawn. */
  { type: "output"; text: string; bytes: number } | { type: "exited"; code: number };

/** The backend works on commands at the same time; opening and closing a task's terminal needs an order. */
const terminalOrder = new Map<string, Promise<unknown>>();

function inOrder<T>(task: string, work: () => Promise<T>): Promise<T> {
  const result = (terminalOrder.get(task) ?? Promise.resolve()).then(work);
  const settled = result
    .catch(() => {})
    .then(() => {
      if (terminalOrder.get(task) === settled) terminalOrder.delete(task);
    });
  terminalOrder.set(task, settled);
  return result;
}

/** Opens a shell in place of the task's terminal; returns its id. */
export const openTerminal = (
  task: string,
  folder: string,
  size: TerminalSize,
  onEvent: (event: TerminalEvent) => void,
) =>
  inOrder(task, () =>
    invoke<number>("open_terminal", { task, folder, size, onEvent: new Channel(onEvent) }),
  );

export const writeTerminal = (task: string, id: number, text: string) =>
  invoke<void>("write_terminal", { task, id, text });

export const resizeTerminal = (task: string, id: number, size: TerminalSize) =>
  invoke<void>("resize_terminal", { task, id, size });

export const acknowledgeTerminal = (task: string, id: number, bytes: number) =>
  invoke<void>("acknowledge_terminal", { task, id, bytes });

export const closeTerminal = (task: string) =>
  inOrder(task, () => invoke<void>("close_terminal", { task }));

/** Days, or months for a year, up to today. */
export type UsagePeriod = "week" | "month" | "year";

export interface UsageShare {
  name: string;
  usage: Usage;
}

export interface UsageOverview {
  total: Usage;
  /** The oldest first, without gaps; `start` is the first day, `YYYY-MM-DD`. */
  slots: { start: string; usage: Usage }[];
  /** The most expensive first. */
  models: UsageShare[];
  /** Also those that `project` leaves out. */
  projects: UsageShare[];
  /** Lines of the log that could not be read. */
  damaged: number;
}

/** The usage of app and terminal, of all projects without `project`. */
export const usageOverview = (period: UsagePeriod, project: string | null) =>
  invoke<UsageOverview>("usage_overview", { period, project });

/** Opens a link in the browser. */
export const openLink = (url: string) => openUrl(url);

export const chooseFolder = () => open({ directory: true, title: t("dialogs:openProject") });

export const chooseFiles = (project: string) =>
  open({ multiple: true, defaultPath: project, title: t("dialogs:addFiles") });

export const chooseDocuments = (folder: boolean) =>
  open({ multiple: true, directory: folder, title: t("dialogs:addDocuments") });

export const confirmDelete = (name: string) =>
  ask(t("dialogs:delete.text", { name }), {
    title: t("dialogs:delete.title"),
    kind: "warning",
    okLabel: t("delete"),
    cancelLabel: t("dialogs:keep"),
  });

export const confirmDiscard = () =>
  ask(t("dialogs:discard.text"), {
    title: t("dialogs:discard.title"),
    kind: "warning",
    okLabel: t("dialogs:discard.confirm"),
    cancelLabel: t("dialogs:discard.cancel"),
  });

export const confirmStop = (count: number) =>
  ask(t("dialogs:stop.text", { count }), {
    title: t("dialogs:stop.title"),
    kind: "warning",
    okLabel: t("dialogs:stop.confirm"),
    cancelLabel: t("dialogs:stop.cancel"),
  });

/** `loses`: something is gone for good. */
export const confirmRemove = (title: string, text: string, loses: boolean) =>
  ask(text, {
    title: t("dialogs:delete.titleNamed", { name: title }),
    kind: "warning",
    okLabel: loses ? t("dialogs:delete.confirmLoss") : t("delete"),
    cancelLabel: t("dialogs:keep"),
  });

/** Asks before the window closes over unsaved changes or working agents. */
export const guardClose = (hasChanges: () => boolean, working: () => number) =>
  getCurrentWindow().onCloseRequested(async (event) => {
    if (hasChanges() && !(await confirmDiscard())) event.preventDefault();
    else if (working() > 0 && !(await confirmStop(working()))) event.preventDefault();
  });

export type ExtensionScope = "user" | "project";

/** The manifest of an extension; its values are untrusted. */
export interface ExtensionManifest {
  name: string;
  version: string;
  description: string;
  author: string;
  /** Empty or an https address. */
  homepage: string;
  requires: string;
  mcp_servers: JsonObject;
  profiles: JsonObject;
  hooks: { before_tool: ExtensionHook[]; after_tool: ExtensionHook[] };
}

/** A program that checks tool calls. */
export interface ExtensionHook {
  /** Names of tools; `*` stands for any characters. */
  tools: string[];
  command: string;
  args: string[];
  env: Record<string, string>;
  /** Seconds. */
  timeout: number;
}

export interface Extension extends ExtensionManifest {
  scope: ExtensionScope;
  dir: string;
  /** `new` and `changed` wait for the user's decision. */
  state: "new" | "changed" | "on" | "off";
  /** Stands for the files as they are shown. */
  fingerprint: string;
  commands: string[];
  skills: string[];
  prompts: string[];
  /** Keys of the manifest that have no effect. */
  unknown: string[];
}

export interface ExtensionOverview {
  installed: Extension[];
  /** Folders that cannot be used and why. */
  problems: string[];
  catalog: ExtensionManifest[];
}

export const listExtensions = (project: string | null) =>
  invoke<ExtensionOverview>("list_extensions", { project });

/** `source`: a name in the catalog, a folder or the address of a Git repository. */
export const installExtension = (project: string | null, source: string, scope: ExtensionScope) =>
  invoke<ExtensionOverview>("install_extension", { project, source, scope });

/** Fails if the files are no longer those with this fingerprint. */
export const allowExtension = (project: string | null, dir: string, fingerprint: string) =>
  invoke<ExtensionOverview>("allow_extension", { project, dir, fingerprint });

export const turnOffExtension = (project: string | null, dir: string) =>
  invoke<ExtensionOverview>("turn_off_extension", { project, dir });

export const removeExtension = (project: string | null, dir: string) =>
  invoke<ExtensionOverview>("remove_extension", { project, dir });

export const chooseExtension = () => open({ directory: true, title: t("dialogs:chooseExtension") });
