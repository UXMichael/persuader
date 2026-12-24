// Tasks that go on at the same time. Each has an agent and a chat of its own and
// works in the project folder or in a Git worktree, which the Rust side manages.
import { Badge, Button, Field, Icon, Input, Notice, Panel, Radio, type TaskState } from "@uxmichael/glut";
import { useCallback, useEffect, useState } from "react";
import { AgentBar, useAgent, type Agent } from "./agent";
import {
  closeTerminal,
  confirmRemove,
  createWorktree,
  listWorktrees,
  mergeWorktree,
  removeWorktree,
  worktreeState,
  type ApprovalRules,
  type Worktree,
  type WorktreeState,
} from "./api";
import { visible } from "./chat";
import { ChatView } from "./ChatView";
import { KnowledgeView } from "./KnowledgeView";
import type { LibraryState } from "./library";
import type { ShowChat } from "./SidePanel";
import { TerminalPanel } from "./TerminalPanel";

export interface Task {
  /** Names the agent, too. */
  id: string;
  project: string;
  /** Null when it works in the project folder. */
  worktree: Worktree | null;
  /** Starts the agent at once, because the user has just asked for the task. */
  start: boolean;
}

let created = 0;

export const createTask = (
  project: string,
  worktree: Worktree | null = null,
  start = false,
): Task => ({ id: `task-${++created}`, project, worktree, start });

export const folderOf = ({ project, worktree }: Task) => worktree?.folder ?? project;

/** The last part of a path of any system. */
export const folderName = (path: string) => path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;

/** What the list of tasks needs to know about one. */
export interface Report {
  state: Agent["status"]["state"];
  busy: boolean;
  /** A tool call waits for a decision. */
  waiting: boolean;
  title: string;
  session: string | null;
}

export const NEW: Report = {
  state: "stopped",
  busy: false,
  waiting: false,
  title: "New chat",
  session: null,
};

/** `finished`: its last answer was completed while another task was in front. */
export function stateOf({ state, busy, waiting }: Report, finished: boolean): TaskState {
  if (state === "failed") return { label: "Failed", tone: "danger" };
  if (waiting) return { label: "Needs a decision", tone: "warn" };
  if (state === "starting") return { label: "Starting", tone: "info" };
  if (busy) return { label: "Working", tone: "info" };
  if (finished) return { label: "Done", tone: "ok" };
  return { label: state === "ready" ? "Ready" : "Stopped" };
}

export function CloseIcon() {
  return (
    <Icon>
      <path d="M5.5 5.5l9 9M14.5 5.5l-9 9" />
    </Icon>
  );
}

/** The first line the user wrote, without commands. */
function titleOf({ items }: Agent): string {
  const first = items.find((item) => item.kind === "user" && !item.text.startsWith("/"));
  const line = first?.kind === "user" ? first.text.trim().split("\n")[0]! : "";
  return line === "" ? NEW.title : visible(line.slice(0, 80));
}

/** One task with its agent. It stays mounted while others are in front, so its work goes on. */
export function TaskView(props: {
  task: Task;
  active: boolean;
  /** The part of the app that is shown; null while a project is set up. */
  area: string | null;
  library: LibraryState;
  /** Changes with the config. */
  revision: number;
  /** An agent is changing the project folder. */
  projectBusy: boolean;
  openElsewhere: ShowChat;
  onAddRule: (rule: ApprovalRules) => void;
  onReport: (id: string, report: Report) => void;
  onReview: () => void;
  onRemoved: () => void;
}) {
  const { task, active, area, library, revision, onReport } = props;
  const folder = folderOf(task);
  const agent = useAgent(task.id, revision);
  const { status, busy, session, start } = agent;

  useEffect(() => {
    if (task.start) void start(folder);
  }, [task, folder, start]);

  const [terminal, setTerminal] = useState<"closed" | "hidden" | "open">("closed");

  const { state } = status;
  const waiting = agent.permissions.length > 0;
  const title = titleOf(agent);
  useEffect(
    () => onReport(task.id, { state, busy, waiting, title, session }),
    [onReport, task.id, state, busy, waiting, title, session],
  );

  return (
    <div className="task" hidden={!active}>
      {!(area === null && state === "stopped") && (
        <AgentBar
          agent={agent}
          project={folder}
          onReview={area === "chat" ? undefined : props.onReview}
          tools={
            area === "chat" && (
              <Button
                small
                variant="ghost"
                aria-pressed={terminal === "open"}
                title={`A terminal in ${folder}`}
                onClick={() => setTerminal(terminal === "open" ? "hidden" : "open")}
              >
                Terminal
              </Button>
            )
          }
        />
      )}
      {task.worktree && (
        <WorktreeBar
          project={task.project}
          worktree={task.worktree}
          agent={agent}
          active={active}
          projectBusy={props.projectBusy}
          hidden={area !== "chat"}
          terminal={terminal !== "closed"}
          onCloseTerminal={() => setTerminal("closed")}
          onRemoved={props.onRemoved}
        />
      )}
      <ChatView
        agent={agent}
        library={library}
        project={folder}
        hidden={area !== "chat"}
        openElsewhere={props.openElsewhere}
        onAddRule={props.onAddRule}
      />
      {terminal !== "closed" && (
        <TerminalPanel
          task={task.id}
          folder={folder}
          hidden={!active || area !== "chat" || terminal === "hidden"}
          onHide={() => setTerminal("hidden")}
          onClose={() => setTerminal("closed")}
        />
      )}
      <KnowledgeView agent={agent} hidden={!active || area !== "knowledge"} />
    </div>
  );
}

const amount = (count: number, one: string, many = `${one}s`) => `${count} ${count === 1 ? one : many}`;

/** Files named in a question. */
const NAMED = 8;

function listOf(files: string[], count: number) {
  const named = files.slice(0, NAMED).map((file) => `• ${visible(file)}`);
  return [...named, ...(count > named.length ? [`and ${count - named.length} more`] : [])].join("\n");
}

/** What removing the worktree does, and whether something is lost. */
export function removal(state: WorktreeState): { text: string; loses: boolean } {
  const { branch, target, commits, looseCommits, files, fileCount, ignored, ignoredCount } = state;
  const loses = fileCount > 0 || looseCommits > 0;
  const parts = [
    fileCount > 0 &&
      `${amount(fileCount, "file")} with changes that are not committed will be lost:\n${listOf(files, fileCount)}`,
    looseCommits > 0 && `${amount(looseCommits, "commit")} on no branch will be lost.`,
    !loses && "Everything in the worktree is committed.",
    branch !== null &&
      commits > 0 &&
      `The branch ${branch} stays, with ${amount(commits, "commit")} that ${target ?? "the project folder"} does not have.`,
    ignoredCount > 0 && `Files that Git ignores are deleted, too:\n${listOf(ignored, ignoredCount)}`,
  ];
  return { text: parts.filter(Boolean).join("\n\n"), loses };
}

/** The branch of a task with a worktree, and the ways to bring its work home or end it. */
function WorktreeBar(props: {
  project: string;
  worktree: Worktree;
  agent: Agent;
  active: boolean;
  projectBusy: boolean;
  hidden: boolean;
  /** Something may still run in the terminal of the task. */
  terminal: boolean;
  onCloseTerminal: () => void;
  onRemoved: () => void;
}) {
  const { project, worktree, agent, active, projectBusy, hidden, terminal, onRemoved } = props;
  const { path } = worktree;
  const [state, setState] = useState<WorktreeState | null>(null);
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<{ text: string; error: boolean } | null>(null);
  const { busy, change } = agent;

  const refresh = useCallback(async () => {
    try {
      setState(await worktreeState(project, path));
    } catch (reason) {
      setState(null);
      setResult({ text: String(reason), error: true });
    }
  }, [project, path]);
  // An undone change takes its commit back, too.
  useEffect(() => {
    if (active && !busy) void refresh();
  }, [active, busy, change, refresh]);
  useEffect(() => {
    if (busy) setResult(null);
  }, [busy]);
  // The user may have worked in it with other programs.
  useEffect(() => {
    if (!active || busy) return;
    const update = () => void refresh();
    window.addEventListener("focus", update);
    return () => window.removeEventListener("focus", update);
  }, [active, busy, refresh]);

  const run = async (work: () => Promise<void>) => {
    setRunning(true);
    setResult(null);
    try {
      await work();
    } catch (reason) {
      setResult({ text: String(reason), error: true });
    } finally {
      setRunning(false);
    }
  };

  const merge = () =>
    run(async () => {
      const merged = await mergeWorktree(project, path);
      setResult({ text: `Merged ${amount(merged, "commit")} into ${state?.target}.`, error: false });
      await refresh();
    });

  const remove = () =>
    run(async () => {
      // What the question says is what may be deleted, see `token`.
      const seen = await worktreeState(project, path);
      const { text, loses } = removal(seen);
      const running = terminal ? "\n\nThe terminal is closed, with everything that runs in it." : "";
      if (!(await confirmRemove(worktree.title, text + running, loses))) return;
      // On Windows a folder in use cannot be deleted.
      await closeTerminal(agent.task);
      props.onCloseTerminal();
      await agent.stop();
      try {
        await removeWorktree(project, path, seen.token);
      } catch (reason) {
        await refresh();
        throw reason;
      }
      onRemoved();
    });

  const target = state?.target ?? "the project";
  const blocked =
    state === null || state.commits === 0
      ? "There is nothing to merge yet."
      : state.branch === null || state.target === null
        ? "Both sides need a branch."
        : state.fileCount > 0
          ? "Commit the changes first, for example with /commit."
          : projectBusy
            ? "An agent is working in the project folder."
            : null;

  return (
    <section className="agent worktree" aria-label="Worktree" hidden={hidden}>
      <div className="row">
        <span className="row worktree-state" role="status">
          Worktree
          <Badge>{state?.branch ?? worktree.branch ?? "no branch"}</Badge>
          {state && (
            <span className="origin" title={path}>
              {state.commits === 0
                ? `nothing new for ${target}`
                : `${amount(state.commits, "commit")} not in ${target}`}
              {state.fileCount > 0 && `, ${amount(state.fileCount, "file")} not committed`}
            </span>
          )}
        </span>
        <Button
          small
          disabled={busy || running || blocked !== null}
          title={blocked ?? "Takes the commits over into the project folder"}
          onClick={() => void merge()}
        >
          Merge into {target}
        </Button>
        <Button small variant="ghost" disabled={busy || running} onClick={() => void remove()}>
          Remove task
        </Button>
      </div>
      {result && (
        <Notice kind={result.error ? "danger" : "ok"} title={result.error ? "That did not work" : "Done"}>
          {result.text}
        </Notice>
      )}
    </section>
  );
}

/** Asks what a new task needs to know. */
export function NewTask(props: {
  project: string;
  onCreate: (task: Task) => void;
  onCancel: () => void;
}) {
  const { project, onCreate, onCancel } = props;
  const [separate, setSeparate] = useState(true);
  const [title, setTitle] = useState("");
  const [problem, setProblem] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);

  useEffect(() => {
    let current = true;
    const report = (reason: string | null) => {
      if (!current || reason === null) return;
      setProblem(reason);
      setSeparate(false);
    };
    listWorktrees(project).then(
      (overview) => report(overview.problem),
      (reason) => report(String(reason)),
    );
    return () => {
      current = false;
    };
  }, [project]);

  const create = async () => {
    if (!separate) return onCreate(createTask(project, null, true));
    setCreating(true);
    setError(null);
    try {
      onCreate(createTask(project, await createWorktree(project, title), true));
    } catch (reason) {
      setError(String(reason));
      setCreating(false);
    }
  };

  return (
    <main className="new-task">
      <Panel title="New task" subtitle={`It gets an agent and a chat of its own in ${folderName(project)}.`}>
        <form
          onSubmit={(event) => {
            event.preventDefault();
            void create();
          }}
        >
          <fieldset disabled={creating}>
            <legend>Where it works</legend>
            <Radio
              name="place"
              checked={separate}
              disabled={problem !== null}
              onChange={() => setSeparate(true)}
            >
              In a Git worktree of its own
            </Radio>
            <p className="description">
              {problem ??
                "A second copy of the project on a new branch, so tasks do not get in each other's way. It starts from the last commit: changes that are not committed and ignored files, such as installed packages, are not in it."}
            </p>
            <Radio name="place" checked={!separate} onChange={() => setSeparate(false)}>
              In the project folder
            </Radio>
            <p className="description">
              Together with the other tasks there. Good for questions; two agents that change the same
              files get in each other's way.
            </p>
          </fieldset>
          {separate && (
            <Field label="Name" hint="Names the branch, too." error={error}>
              {(control) => (
                <Input
                  {...control}
                  autoFocus
                  maxLength={100}
                  placeholder="Fix the Safari export"
                  disabled={creating}
                  value={title}
                  onChange={(event) => setTitle(event.target.value)}
                />
              )}
            </Field>
          )}
          <div className="row">
            <Button
              type="submit"
              variant="primary"
              disabled={creating || (separate && title.trim() === "")}
              title="Starts the MCP and language servers of this project's config, too"
            >
              Create and start
            </Button>
            <Button variant="ghost" disabled={creating} onClick={onCancel}>
              Cancel
            </Button>
          </div>
        </form>
      </Panel>
    </main>
  );
}
