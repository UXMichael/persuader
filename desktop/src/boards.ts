// The Kanban boards of the open projects, and what makes a team start by itself. The
// boards and their rules are in crates/persuader-boards; agents and the terminal
// change them, too, so the app looks for changes all the time.
import { useCallback, useEffect, useRef, useState } from "react";
import { useAgent, type Agent } from "./agent";
import { boardWorktree, changeBoard, listBoards, type Board, type BoardChange, type Snapshot, type Worktree } from "./api";
import { isObject, merge, type JsonObject } from "./config";

/** The name of the team in `team` of the config. */
export const DEFAULT_TEAM = "default";
/** How often the boards are read, in milliseconds. */
export const POLL_INTERVAL = 2000;

export interface ProjectBoards {
  boards: Board[];
  /** Boards that cannot be read and why. */
  problems: string[];
}

const NONE: ProjectBoards = { boards: [], problems: [] };

/** Keeps a board that has changed since `next` was read. */
function newer(known: Board[], next: Board[]): Board[] {
  return next.map((board) => {
    const old = known.find(({ id }) => id === board.id);
    return old && old.revision >= board.revision ? old : board;
  });
}

const same = (a: ProjectBoards, b: ProjectBoards) =>
  a.boards.length === b.boards.length &&
  a.boards.every((board, index) => board === b.boards[index]) &&
  a.problems.join("\n") === b.problems.join("\n");

export interface Boards {
  /** By project, once they are read. */
  known: Record<string, ProjectBoards>;
  reload: (project: string) => Promise<void>;
  /** Shows a board as a command returned it. */
  show: (project: string, board: Board) => void;
  /** Does what the user wants; rejects with the reason if that is not possible. */
  change: (project: string, board: string, change: BoardChange) => Promise<void>;
}

export function useBoards(projects: string[]): Boards {
  const [known, setKnown] = useState<Record<string, ProjectBoards>>({});

  const reload = useCallback(async (project: string) => {
    let next: ProjectBoards;
    try {
      next = await listBoards(project);
    } catch (reason) {
      next = { boards: [], problems: [String(reason)] };
    }
    setKnown((current) => {
      const old = current[project];
      const shown = { ...next, boards: newer(old?.boards ?? [], next.boards) };
      return old && same(old, shown) ? current : { ...current, [project]: shown };
    });
  }, []);

  const show = useCallback((project: string, board: Board) => {
    setKnown((current) => {
      const { boards, problems } = current[project] ?? NONE;
      const others = boards.filter(({ id }) => id !== board.id);
      const old = boards.findIndex(({ id }) => id === board.id);
      const next = others.toSpliced(old < 0 ? others.length : old, 0, ...newer(boards, [board]));
      return { ...current, [project]: { boards: next, problems } };
    });
  }, []);

  const change = useCallback(
    async (project: string, board: string, change: BoardChange) =>
      show(project, await changeBoard(project, board, change)),
    [show],
  );

  // The list is new with every rendering, its content is not.
  const list = projects.join("\n");
  useEffect(() => {
    let timer: number | undefined;
    let current = true;
    const read = async () => {
      await Promise.all(list.split("\n").filter(Boolean).map(reload));
      if (current) timer = window.setTimeout(() => void read(), POLL_INTERVAL);
    };
    void read();
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [list, reload]);

  return { known, reload, show, change };
}

/** The teams of a config by name, those with mistakes, too. */
export function teamsOf({ layers }: Snapshot): string[] {
  const config = layers.reduce<JsonObject>((all, { values }) => merge(all, values) as JsonObject, {});
  const { team, teams } = config;
  const hasDefault = isObject(team) && (team.lead !== undefined || team.agents !== undefined);
  const named = isObject(teams) ? Object.keys(teams) : [];
  return [...(hasDefault ? [DEFAULT_TEAM] : []), ...named.filter((name) => name !== DEFAULT_TEAM)];
}

/** The board a task works on, and how the app changes it. */
export interface BoardOfTask {
  project: string;
  board: Board;
  change: Boards["change"];
  /** The team now works in this worktree. */
  onWorktree: (worktree: Worktree | null) => void;
}

/**
 * The agent of a task. For the one of a board it starts the team by itself when there
 * is something to do: each work item is a prompt `/board next`. Whoever stops the
 * agent also stops the team, or it would go on at once.
 */
export function useTeamAgent(
  { id, board: boardId }: { id: string; board: string | null },
  revision: number,
  folder: string,
  work: BoardOfTask | null,
): Agent {
  const agent = useAgent(id, revision, boardId);
  const { status, busy, outdated } = agent;
  // What the running agent was started with.
  const started = useRef({ folder: "", team: "" });
  // The board as it was when the team was sent to work: without a change it has nothing to do.
  const sent = useRef(-1);
  const running = useRef(false);
  // Something has changed while `next` was running, so it has to look again.
  const missed = useRef(false);
  const [round, setRound] = useState(0);
  const latest = useRef({ agent, work, folder });
  latest.current = { agent, work, folder };

  const start = useCallback(async (at: string, open?: string | null) => {
    const { agent, work } = latest.current;
    started.current = { folder: at, team: work?.board.team ?? "" };
    return agent.start(at, open);
  }, []);

  /** Rejects if the board cannot be changed. */
  const pause = useCallback(async (problem?: string) => {
    const { work } = latest.current;
    if (!work?.board.active) return;
    await work.change(work.project, work.board.id, { kind: "activate", on: false, problem });
  }, []);

  const next = useCallback(async () => {
    const { work } = latest.current;
    if (!work) return;
    const { project } = work;
    // What was read last may be older than the end of the last answer.
    const { boards } = await listBoards(project);
    const board = boards.find(({ id }) => id === work.board.id);
    if (!board?.hasWork || board.revision === sent.current) return;
    let { folder } = latest.current;
    try {
      const worktree = await boardWorktree(project, board.id);
      latest.current.work?.onWorktree(worktree);
      folder = worktree?.folder ?? project;
    } catch (reason) {
      await pause(String(reason));
      return;
    }
    const { status, outdated } = latest.current.agent;
    const isReady =
      status.state === "ready" &&
      !outdated &&
      started.current.folder === folder &&
      started.current.team === (board.team ?? "");
    if (!isReady && !(await start(folder))) return;
    // The user may have written something meanwhile, or stopped the team.
    if (latest.current.agent.busy || !latest.current.work?.board.active) return;
    sent.current = board.revision;
    await latest.current.agent.send("/board next");
  }, [pause, start]);

  const hasWork = work?.board.hasWork ?? false;
  const boardRevision = work?.board.revision;
  const starting = status.state === "starting";
  useEffect(() => {
    if (!hasWork || busy || starting) return;
    if (running.current) {
      missed.current = true;
      return;
    }
    running.current = true;
    void next()
      .catch(() => {
        // The board cannot be read, which the page "Boards" shows; the next change tries again.
      })
      .finally(() => {
        running.current = false;
        if (!missed.current) return;
        missed.current = false;
        setRound((current) => current + 1);
      });
  }, [hasWork, boardRevision, busy, starting, outdated, round, next]);

  // An agent that cannot start or has crashed would do the same again.
  const failure = status.state === "failed" ? status.error.message : null;
  useEffect(() => {
    if (failure !== null) void pause(failure).catch(() => {});
  }, [failure, pause]);

  const { stop: stopAgent, cancel: cancelPrompt, clear } = agent;
  const stop = useCallback(async () => {
    await pause().catch(() => {});
    await stopAgent();
  }, [pause, stopAgent]);
  const cancel = useCallback(() => {
    void pause()
      .catch(() => {})
      .then(cancelPrompt);
  }, [pause, cancelPrompt]);
  const newChat = useCallback(
    (project: string) => {
      clear();
      return start(project);
    },
    [clear, start],
  );
  return boardId === null ? agent : { ...agent, start, stop, cancel, newChat };
}
