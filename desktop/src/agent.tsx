// The agent process of a task: its state, the conversation with it and the
// controls for it.
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import {
  addFiles as addToChat,
  answerPermission,
  cancelPrompt,
  chatFiles,
  deleteSession,
  dropFiles as dropFromChat,
  lastChange,
  listSessions,
  sendPrompt,
  setMode,
  setModel,
  setProfile,
  startAgent,
  stopAgent,
  undoChange,
  type AgentError,
  type AgentEvent,
  type AgentInfo,
  type Change,
  type ChatFile,
  type Command,
  type ConfigOption,
  type Permission,
  type SessionInfo,
  type Todo,
  type Usage,
} from "./api";
import { applyEvents, visible, type Item } from "./chat";
import { Badge, Button, CodeBlock, Disclosure } from "@uxmichael/glut";
import { fromSource, t, useTexts } from "./i18n";

export type AgentStatus =
  | { state: "stopped" }
  | { state: "starting" }
  | ({ state: "ready" } & AgentInfo)
  | { state: "failed"; error: AgentError };

const TITLES = [
  ["Tool call: ", "toolCall"],
  ["Edit ", "edit"],
  ["Run command: ", "command"],
  ["Start the MCP server of this project (.mcp.json): ", "projectServer"],
] as const;

/** The title of a tool call or a question of persuader in the language of the app. */
export function agentTitle(title: string): string {
  for (const [start, key] of TITLES) {
    if (title.startsWith(start)) return t(`agent:title.${key}`, { what: title.slice(start.length) });
  }
  // The question about an extension has two sentences.
  return title
    .split(/(?<=\.) /)
    .map((sentence) => fromSource("agent", sentence))
    .join(" ");
}

/** Streamed text is shown in steps of this many milliseconds. */
const FLUSH_INTERVAL = 50;

/**
 * The agent of `task`; it ends with the component. `revision` changes with the
 * config, of which a running agent still uses the old one. With `board` it leads the
 * team of that Kanban board.
 */
export function useAgent(task: string, revision: number, board: string | null = null) {
  const [status, setStatus] = useState<AgentStatus>({ state: "stopped" });
  const [startedWith, setStartedWith] = useState(revision);
  const latest = useRef(revision);
  latest.current = revision;
  const [items, setItems] = useState<Item[]>([]);
  const [busy, setBusy] = useState(false);
  const [permissions, setPermissions] = useState<Permission[]>([]);
  const [files, setFiles] = useState<ChatFile[]>([]);
  /** What "Undo" takes back; null while it runs, too. */
  const [change, setChange] = useState<Change | null>(null);
  const [commands, setCommands] = useState<Command[]>([]);
  /** Of the session; null before the first answer. */
  const [usage, setUsage] = useState<Usage | null>(null);
  /** Tokens in the context window; null before the first answer. */
  const [context, setContext] = useState<{ used: number; size: number } | null>(null);
  /** The steps of the current task. */
  const [todos, setTodos] = useState<Todo[]>([]);
  const [chats, setChats] = useState<SessionInfo[]>([]);
  // The stored session of the conversation shown; a restart continues it.
  const session = useRef<string | null>(null);
  // The session of the running agent, stored once something is said in it.
  const current = useRef<string | null>(null);
  // What a stopped or replaced agent still reports is ignored.
  const attempt = useRef(0);
  const queue = useRef<AgentEvent[]>([]);
  const timer = useRef<number | undefined>(undefined);

  const flush = useCallback(() => {
    window.clearTimeout(timer.current);
    timer.current = undefined;
    const events = queue.current;
    queue.current = [];
    if (events.length > 0) setItems((current) => applyEvents(current, events));
  }, []);

  const note = useCallback(
    (text: string, error = false) => {
      flush();
      setItems((current) => [...current, { kind: "note", text, error }]);
    },
    [flush],
  );

  useEffect(() => {
    return () => {
      window.clearTimeout(timer.current);
      attempt.current++;
      void stopAgent(task);
    };
  }, [task]);

  /** Shows what a request returns, unless the agent changed meanwhile. */
  const update = useCallback(
    async <T,>(request: Promise<T>, show: (result: T) => void) => {
      const mine = attempt.current;
      try {
        const result = await request;
        if (attempt.current === mine) show(result);
      } catch (reason) {
        if (attempt.current === mine) note(String(reason), true);
      }
    },
    [note],
  );

  const showMode = useCallback((mode: string) => {
    setStatus((current) =>
      current.state === "ready"
        ? { ...current, modes: { ...current.modes, currentModeId: mode } }
        : current,
    );
  }, []);

  const showModel = useCallback((model: string) => {
    setStatus((current) => (current.state === "ready" ? { ...current, model } : current));
  }, []);

  /** The options hold the mode and the model, too: a profile can change both. */
  const showOptions = useCallback(
    (options: ConfigOption[]) => {
      setStatus((current) => (current.state === "ready" ? { ...current, options } : current));
      const chosen = (id: string) => options.find((option) => option.id === id)?.currentValue;
      const mode = chosen("mode");
      const model = chosen("model");
      if (typeof mode === "string") showMode(mode);
      if (typeof model === "string") showModel(model);
    },
    [showMode, showModel],
  );

  /**
   * Starts the agent. It continues the conversation shown if that is stored, or
   * opens the session `open`; null begins a new one. True once it is ready,
   * unless it was stopped or replaced meanwhile.
   */
  const start = useCallback(
    async (project: string, open: string | null = session.current) => {
      const mine = ++attempt.current;
      // Replaces the conversation, but only once the session is open.
      let replaying = open !== null;
      let crash: AgentError | undefined;
      let can = { files: false, undo: false, sessions: false };
      flush();
      setBusy(false);
      setPermissions([]);
      setFiles([]);
      setChange(null);
      setCommands([]);
      setUsage(null);
      setContext(null);
      setTodos([]);
      setStatus({ state: "starting" });
      setStartedWith(latest.current);
      const onEvent = (event: AgentEvent) => {
        if (attempt.current !== mine) return;
        if (event.type === "exited") {
          crash = event;
          setPermissions([]);
          setStatus({ state: "failed", error: event });
          return;
        }
        if (event.type === "permission") {
          flush();
          setPermissions((current) => [...current, event]);
          return;
        }
        if (event.type === "update") {
          const { update } = event;
          if (update.sessionUpdate === "available_commands_update") {
            setCommands(update.availableCommands);
            return;
          }
          if (update.sessionUpdate === "plan") {
            setTodos(update.entries);
            return;
          }
          if (update.sessionUpdate === "usage_update") {
            setContext({ used: update.used, size: update.size });
            return;
          }
          if (update.sessionUpdate === "session_info_update") {
            const usage = update._meta?.persuader?.usage;
            if (!usage) return;
            setUsage(usage.session);
          }
          if (update.sessionUpdate === "current_mode_update") {
            showMode(update.currentModeId);
            return;
          }
          if (update.sessionUpdate === "config_option_update") {
            showOptions(update.configOptions);
            return;
          }
        }
        queue.current.push(event);
        if (event.type === "turnEnded") {
          flush();
          setBusy(false);
          setPermissions([]);
          // A full context window makes the agent drop files; edits change sizes.
          if (can.files) void update(chatFiles(task), setFiles);
          if (can.undo) void update(lastChange(task), setChange);
          if (can.sessions) void update(listSessions(task, project), setChats);
        } else if (!replaying) {
          timer.current ??= window.setTimeout(flush, FLUSH_INTERVAL);
        }
      };
      let next: AgentStatus;
      try {
        const info = await startAgent(task, project, open, onEvent, board);
        // It may have crashed before this result arrived.
        next = crash ? { state: "failed", error: crash } : { state: "ready", ...info };
      } catch (reason) {
        next = { state: "failed", error: reason as AgentError };
      }
      if (attempt.current !== mine) return false;
      setStatus(next);
      if (next.state !== "ready") {
        // The next start does not depend on this session.
        if (replaying) session.current = null;
        queue.current = [];
        return false;
      }
      if (replaying) {
        session.current = open;
        replaying = false;
        setItems([]);
        flush();
      } else {
        session.current = null;
      }
      current.current = next.sessions ? next.sessionId : null;
      can = next;
      // The config can name files, too.
      if (can.files) void update(chatFiles(task), setFiles);
      if (can.sessions) void update(listSessions(task, project), setChats);
      if (open !== null) return true;
      setItems((current) =>
        current.length === 0
          ? current
          : [
              ...current,
              { kind: "note", text: t("agent:note.newSession") },
            ],
      );
      return true;
    },
    [board, flush, showMode, showOptions, task, update],
  );

  const stop = useCallback(async () => {
    attempt.current++;
    flush();
    setBusy(false);
    setPermissions([]);
    setFiles([]);
    setChange(null);
    setCommands([]);
    setStatus({ state: "stopped" });
    await stopAgent(task);
  }, [flush, task]);

  const send = useCallback(
    async (text: string) => {
      flush();
      setItems((current) => [...current, { kind: "user", text }]);
      setBusy(true);
      try {
        await sendPrompt(task, text);
        session.current = current.current;
      } catch (reason) {
        note(String(reason), true);
        setBusy(false);
      }
    },
    [flush, note, task],
  );

  const cancel = useCallback(() => {
    // The backend rejects open requests together with the turn.
    setPermissions([]);
    void cancelPrompt(task).catch(() => {});
  }, [task]);

  const decide = useCallback(
    async ({ id, title }: Permission, option: Permission["options"][number] | null) => {
      setPermissions((current) => current.filter((other) => other.id !== id));
      try {
        await answerPermission(task, id, option?.optionId ?? null);
        // The first line is the question, the others are its details.
        const answer = option ? fromSource("agent", option.name) : t("agent:note.rejected");
        note(`${answer}: ${visible(agentTitle(title.split("\n", 1)[0]!))}`);
      } catch (reason) {
        note(String(reason), true);
      }
    },
    [note, task],
  );

  const changeMode = useCallback(
    async (mode: string) => {
      try {
        await setMode(task, mode);
        showMode(mode);
      } catch (reason) {
        note(String(reason), true);
      }
    },
    [note, showMode, task],
  );

  const changeModel = useCallback(
    (model: string) => update(setModel(task, model), showModel),
    [showModel, task, update],
  );

  const changeProfile = useCallback(
    (profile: string) => update(setProfile(task, profile), showOptions),
    [showOptions, task, update],
  );

  const addFiles = useCallback(
    (paths: string[], readOnly: boolean) => update(addToChat(task, paths, readOnly), setFiles),
    [task, update],
  );

  const dropFiles = useCallback(
    (paths: string[]) => update(dropFromChat(task, paths), setFiles),
    [task, update],
  );

  const undo = useCallback(
    async (undone: Change) => {
      setChange(null);
      await update(undoChange(task, undone.id), (next) => {
        const files = undone.files.map(visible).join(", ");
        note(
          undone.commit
            ? t("agent:note.undoneCommit", { commit: undone.commit.id.slice(0, 7), files })
            : t("agent:note.undone", { files }),
        );
        setChange(next);
      });
      // Shows the change again if it could not be undone, and the new sizes.
      await update(lastChange(task), setChange);
      await update(chatFiles(task), setFiles);
    },
    [note, task, update],
  );

  /** Forgets the conversation, for a new one. */
  const clear = useCallback(() => {
    session.current = null;
    setItems([]);
    setChats([]);
  }, []);

  const newChat = useCallback(
    (project: string) => {
      clear();
      return start(project);
    },
    [clear, start],
  );

  const deleteChat = useCallback(
    (project: string, id: string) =>
      update(
        deleteSession(task, id).then(() => listSessions(task, project)),
        setChats,
      ),
    [task, update],
  );

  return {
    task,
    status,
    /** The stored session a start would continue, or the one that is open. */
    session: status.state === "ready" ? status.sessionId : session.current,
    outdated: startedWith !== revision,
    items,
    busy,
    permissions,
    files,
    addFiles,
    dropFiles,
    change,
    undo,
    commands,
    usage,
    context,
    todos,
    chats,
    clear,
    newChat,
    deleteChat,
    start,
    stop,
    send,
    cancel,
    decide,
    changeMode,
    changeModel,
    changeProfile,
  };
}

export type Agent = ReturnType<typeof useAgent>;

export function AgentBar(props: {
  agent: Agent;
  project: string;
  onReview?: () => void;
  /** Buttons next to those of the agent. */
  tools?: ReactNode;
}) {
  const t = useTexts();
  const { agent, project, onReview, tools } = props;
  const { status, outdated, permissions, start, stop } = agent;
  const running = status.state === "starting" || status.state === "ready";
  const restart = status.state === "ready" && outdated;
  return (
    <section className="agent" aria-label={t("agent:label")}>
      <div className="row">
        <span className="row" role="status">
          {t("agent:label")}
          {status.state === "stopped" && <Badge>{t("agent:state.stopped")}</Badge>}
          {status.state === "starting" && <Badge tone="info">{t("agent:state.starting")}</Badge>}
          {status.state === "ready" && (
            <>
              <Badge tone="ok">{t("agent:state.running")}</Badge>
              <span className="origin">persuader {status.version}</span>
            </>
          )}
          {status.state === "failed" && (
            <>
              <Badge tone="danger">{t("agent:state.failed")}</Badge>
              <span>{status.error.message}</span>
            </>
          )}
        </span>
        {onReview && permissions.length > 0 && (
          <Button small variant="primary" onClick={onReview}>
            {t("agent:review")}
          </Button>
        )}
        {restart && <span className="overridden">{t("agent:outdated")}</span>}
        {restart && (
          <Button small onClick={() => start(project)}>
            {t("agent:restart")}
          </Button>
        )}
        {tools}
        {running ? (
          <Button small onClick={stop}>
            {t("agent:stop")}
          </Button>
        ) : (
          <Button
            small
            variant="primary"
            title={t("agent:startHint")}
            onClick={() => start(project)}
          >
            {t("agent:start")}
          </Button>
        )}
      </div>
      {status.state === "failed" && status.error.log.length > 0 && (
        <Disclosure summary={t("agent:output")}>
          <CodeBlock wrap>{status.error.log.join("\n")}</CodeBlock>
        </Disclosure>
      )}
    </section>
  );
}
