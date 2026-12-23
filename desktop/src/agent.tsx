// The agent process of the open project: its state, the conversation with it
// and the controls for it.
import { useCallback, useEffect, useRef, useState } from "react";
import {
  cancelPrompt,
  sendPrompt,
  setMode,
  startAgent,
  stopAgent,
  type AgentError,
  type AgentEvent,
  type AgentInfo,
} from "./api";
import { applyEvents, type Item } from "./chat";

export type AgentStatus =
  | { state: "stopped" }
  | { state: "starting" }
  | ({ state: "ready" } & AgentInfo)
  | { state: "failed"; error: AgentError };

/** Streamed text is shown in steps of this many milliseconds. */
const FLUSH_INTERVAL = 50;

export function useAgent() {
  const [status, setStatus] = useState<AgentStatus>({ state: "stopped" });
  const [outdated, setOutdated] = useState(false);
  const [items, setItems] = useState<Item[]>([]);
  const [busy, setBusy] = useState(false);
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
    // After a reload of the page an agent of the old page may still run.
    void stopAgent();
    return () => window.clearTimeout(timer.current);
  }, []);

  const start = useCallback(
    async (project: string) => {
      const mine = ++attempt.current;
      let crash: AgentError | undefined;
      flush();
      setBusy(false);
      setStatus({ state: "starting" });
      setOutdated(false);
      const onEvent = (event: AgentEvent) => {
        if (attempt.current !== mine) return;
        if (event.type === "exited") {
          crash = event;
          setStatus({ state: "failed", error: event });
          return;
        }
        queue.current.push(event);
        if (event.type === "turnEnded") {
          flush();
          setBusy(false);
        } else {
          timer.current ??= window.setTimeout(flush, FLUSH_INTERVAL);
        }
      };
      let next: AgentStatus;
      try {
        const info = await startAgent(project, onEvent);
        // It may have crashed before this result arrived.
        next = crash ? { state: "failed", error: crash } : { state: "ready", ...info };
      } catch (reason) {
        next = { state: "failed", error: reason as AgentError };
      }
      if (attempt.current !== mine) return;
      setStatus(next);
      if (next.state !== "ready") return;
      setItems((current) =>
        current.length === 0
          ? current
          : [
              ...current,
              { kind: "note", text: "New session. The agent does not know the messages above." },
            ],
      );
    },
    [flush],
  );

  const stop = useCallback(async () => {
    attempt.current++;
    flush();
    setBusy(false);
    setStatus({ state: "stopped" });
    await stopAgent();
  }, [flush]);

  const send = useCallback(
    async (text: string) => {
      flush();
      setItems((current) => [...current, { kind: "user", text }]);
      setBusy(true);
      try {
        await sendPrompt(text);
      } catch (reason) {
        note(String(reason), true);
        setBusy(false);
      }
    },
    [flush, note],
  );

  const cancel = useCallback(() => void cancelPrompt().catch(() => {}), []);

  const changeMode = useCallback(
    async (mode: string) => {
      try {
        await setMode(mode);
        setStatus((current) =>
          current.state === "ready"
            ? { ...current, modes: { ...current.modes, currentModeId: mode } }
            : current,
        );
      } catch (reason) {
        note(String(reason), true);
      }
    },
    [note],
  );

  /** Forgets the conversation, for another project. */
  const clear = useCallback(() => setItems([]), []);

  /** The config changed; a running agent still uses the old one. */
  const configChanged = useCallback(() => setOutdated(true), []);

  return { status, outdated, items, busy, start, stop, send, cancel, changeMode, clear, configChanged };
}

export type Agent = ReturnType<typeof useAgent>;

export function AgentBar({ agent, project }: { agent: Agent; project: string }) {
  const { status, outdated, start, stop } = agent;
  const running = status.state === "starting" || status.state === "ready";
  const restart = status.state === "ready" && outdated;
  return (
    <section className="agent" aria-label="Agent">
      <div className="row">
        <span role="status">
          {status.state === "stopped" && "Agent not running"}
          {status.state === "starting" && "Agent is starting…"}
          {status.state === "ready" && `Agent running (persuader ${status.version})`}
          {status.state === "failed" && (
            <span className="error">Agent failed: {status.error.message}</span>
          )}
        </span>
        {restart && <span className="overridden">Restart it to use the changed settings.</span>}
        {restart && (
          <button type="button" onClick={() => start(project)}>
            Restart agent
          </button>
        )}
        {running ? (
          <button type="button" onClick={stop}>
            Stop agent
          </button>
        ) : (
          <button
            type="button"
            title="Starts the MCP and language servers of this project's config, too"
            onClick={() => start(project)}
          >
            Start agent
          </button>
        )}
      </div>
      {status.state === "failed" && status.error.log.length > 0 && (
        <details>
          <summary>Agent output</summary>
          <pre>{status.error.log.join("\n")}</pre>
        </details>
      )}
    </section>
  );
}
