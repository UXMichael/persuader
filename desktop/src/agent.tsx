// The agent process of the open project: its state and the controls for it.
import { useCallback, useEffect, useRef, useState } from "react";
import { onAgentExited, startAgent, stopAgent, type AgentError } from "./api";

export type AgentStatus =
  | { state: "stopped" }
  | { state: "starting" }
  | { state: "ready"; id: number; version: string }
  | { state: "failed"; error: AgentError };

export function useAgent() {
  const [status, setStatus] = useState<AgentStatus>({ state: "stopped" });
  const [outdated, setOutdated] = useState(false);
  // Results of a start that was stopped or replaced meanwhile are ignored.
  const attempt = useRef(0);
  // A crash right after the start can be reported before its result arrives.
  const crashes = useRef(new Map<number, AgentError>());

  useEffect(() => {
    // After a reload of the page an agent of the old page may still run.
    void stopAgent();
    const unlisten = onAgentExited(({ id, ...error }) => {
      crashes.current.set(id, error);
      setStatus((current) =>
        current.state === "ready" && current.id === id ? { state: "failed", error } : current,
      );
    });
    return () => void unlisten.then((stop) => stop());
  }, []);

  const start = useCallback(async (project: string) => {
    const mine = ++attempt.current;
    setStatus({ state: "starting" });
    setOutdated(false);
    let next: AgentStatus;
    try {
      const info = await startAgent(project);
      const error = crashes.current.get(info.id);
      next = error ? { state: "failed", error } : { state: "ready", ...info };
    } catch (reason) {
      next = { state: "failed", error: reason as AgentError };
    }
    if (attempt.current === mine) setStatus(next);
  }, []);

  const stop = useCallback(async () => {
    attempt.current++;
    setStatus({ state: "stopped" });
    await stopAgent();
  }, []);

  /** The config changed; a running agent still uses the old one. */
  const configChanged = useCallback(() => setOutdated(true), []);

  return { status, outdated, start, stop, configChanged };
}

type Agent = ReturnType<typeof useAgent>;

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
