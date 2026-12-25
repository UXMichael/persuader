import {
  Badge,
  Button,
  ErrorSummary,
  Input,
  LabelsProvider,
  NavBar,
  Notice,
  Panel,
  Segment,
  SideNav,
  SidePanel,
  TaskList,
  TrashIcon,
} from "@uxmichael/glut";
import logo from "../app-icon.svg";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  chooseFolder,
  confirmDiscard,
  confirmStop,
  guardClose,
  listBoards,
  listWorktrees,
  loadConfig,
  loadSettings,
  saveConfig,
  stopAgents,
  type ApprovalRules,
  type Board,
  type Layer,
  type LayerId,
  type LoadedSettings,
  type Snapshot,
  type Worktree,
} from "./api";
import { DEFAULT_TEAM, useBoards, type BoardOfTask } from "./boards";
import { boardKey, BoardsView, type Open } from "./BoardsView";
import {
  describe,
  diff,
  englishDescription,
  isObject,
  merge,
  normalize,
  schema,
  type Json,
  type JsonObject,
} from "./config";
import { Field, Form, Problems, Property, type FieldProblem } from "./fields";
import { extensionProfiles, ExtensionsView, useExtensions, waitingCount } from "./ExtensionsView";
import { componentLabels, useTexts } from "./i18n";
import { useLibrary, type LibraryState } from "./library";
import { ModelsView } from "./ModelsView";
import { addressesOf } from "./providers";
import { nodeOf, pageOf, pages, splitKey, type Part } from "./sections";
import { ProjectsView } from "./ProjectsView";
import { AppSettings, DEFAULTS, SettingsError, SettingsProvider, useSettingsState } from "./settings";
import { NoProject, projectState, Setup } from "./Setup";
import {
  CloseIcon,
  createBoardTask,
  createTask,
  folderOf,
  folderName,
  newReport,
  NewTask,
  stateOf,
  TaskView,
  type Report,
  type Task,
} from "./tasks";
import type { ShowTeamSettings } from "./TeamView";
import { UsageView } from "./UsageView";
import { isWithin, problemsOf, profileNames, sameProblem, type Problem } from "./validation";

type View = "projects" | "chat" | "boards" | "knowledge" | "team" | "models" | "extensions" | "usage" | "settings";
/** They work without a project. */
const GLOBAL: View[] = ["projects", "models", "extensions", "usage"];
type Drafts = Partial<Record<LayerId, JsonObject>>;

/** Where the config of a task is: a board belongs to the project, wherever its team works. */
const configFolderOf = (task: Task) => (task.board === null ? folderOf(task) : task.project);

/** Reads the settings of the app first: they name the project to open. */
export function App() {
  const [loaded, setLoaded] = useState<LoadedSettings | null>(null);
  useEffect(() => {
    loadSettings().then(setLoaded, (reason) =>
      setLoaded({ path: "", settings: DEFAULTS, error: String(reason) }),
    );
  }, []);
  return loaded && <Window loaded={loaded} />;
}

function Window({ loaded }: { loaded: LoadedSettings }) {
  const t = useTexts();
  const app = useSettingsState(loaded);
  const { settings, change } = app;
  const library = useLibrary();
  const [tasks, setTasks] = useState(() => loaded.settings.openProjects.map((path) => createTask(path)));
  const [activeId, setActiveId] = useState(
    () => tasks.find((task) => task.project === loaded.settings.project)?.id ?? null,
  );
  const active = tasks.find((task) => task.id === activeId) ?? null;
  const project = active?.project ?? null;
  const projects = [...new Set(tasks.map((task) => task.project))];
  const boards = useBoards(projects);
  /** The board on the page "Boards", see `boardKey`. */
  const [board, setBoard] = useState<string | null>(null);
  /** What the page "Boards" shows in its drawer when it opens. */
  const [boardStart, setBoardStart] = useState<Open | null>(null);
  /** Whose config is shown: that of the project or of the worktree of the task in front. */
  const folder = active && configFolderOf(active);
  const [reports, setReports] = useState<Record<string, Report>>({});
  const reportOf = (task: Task) => reports[task.id] ?? newReport();
  /** Tasks that were completed out of sight. */
  const [finished, setFinished] = useState<ReadonlySet<string>>(new Set());
  /** The project a new task is described for. */
  const [describing, setDescribing] = useState<string | null>(null);
  /** The task the user wants to delete, until it asks for that. */
  const [removing, setRemoving] = useState<string | null>(null);
  const onRemoving = useCallback(() => setRemoving(null), []);
  /** Counts changes of the config by project, "" for all: running agents use the old one. */
  const [revisions, setRevisions] = useState<Record<string, number>>({});
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [drafts, setDrafts] = useState<Drafts>({});
  const [layerId, setLayerId] = useState<LayerId | "app">("user");
  const [page, setPage] = useState(pages[0]!.id);
  const [query, setQuery] = useState("");
  const [error, setError] = useState<{ title: string; text: string } | null>(null);
  const [saving, setSaving] = useState(false);
  const [invalid, setInvalid] = useState<Record<string, string>>({});
  // Remounts the fields when their text has to follow the file again.
  const [revision, setRevision] = useState(0);

  const [setupDraft, setSetupDraft] = useState<JsonObject>({});

  // The field to show once the settings are there, for example of a rule that was just added.
  const [wantedField, setWantedField] = useState<string | null>(null);

  const [view, setView] = useState<View>("chat");
  const state = project !== null && snapshot ? projectState(snapshot) : null;
  const settingUp =
    describing === null && project !== null && state !== null && state !== "configured" && !settings.setupSkipped.includes(project);
  // The chat, the knowledge and the team need a project.
  const area: View | null = settingUp || describing !== null
    ? null
    : project === null && !GLOBAL.includes(view)
      ? "settings"
      : view;
  const configuring = area === "settings";
  const working = (among: Task[]) => among.filter((task) => reportOf(task).busy).length;
  // A question in a chat may have been answered since.
  const extensions = useExtensions(project, `${area === "extensions"} ${working(tasks)}`);

  const layers = snapshot?.layers ?? [];
  const dirty = layers.some((layer) => changesOf(layer, drafts).length > 0);
  const dirtyRef = useRef(dirty);
  dirtyRef.current =
    dirty || Object.keys(invalid).length > 0 || Object.keys(setupDraft).length > 0;
  const workingRef = useRef(0);
  workingRef.current = working(tasks);

  const reportInvalid = useCallback((path: string, message: string | null) => {
    setInvalid((current) => {
      if (message === null && !(path in current)) return current;
      const { [path]: _, ...rest } = current;
      return message === null ? rest : { ...rest, [path]: message };
    });
  }, []);

  const load = useCallback(async (folder: string | null) => {
    try {
      const next = await loadConfig(folder);
      setSnapshot(next);
      setDrafts({});
      setRevision((current) => current + 1);
      setError(null);
      return true;
    } catch (reason) {
      setError({ title: t("app:error.readConfig"), text: String(reason) });
      return false;
    }
  }, []);

  /** Adds the tasks whose worktrees are there from an earlier session. */
  const addWorktrees = useCallback(async (path: string) => {
    try {
      // Those of boards have a task already, or get one below.
      const [{ worktrees }, { boards }] = await Promise.all([
        listWorktrees(path),
        listBoards(path).catch(() => ({ boards: [] as Board[] })),
      ]);
      const ofBoards = new Set(boards.map(({ worktree }) => worktree));
      setTasks((current) => {
        if (!current.some((task) => task.project === path)) return current;
        const known = new Set(current.map((task) => task.worktree?.path));
        const found = worktrees.filter(({ path }) => !known.has(path) && !ofBoards.has(path));
        return [...current, ...found.map((worktree) => createTask(path, worktree))];
      });
    } catch {
      // The project cannot be opened either, which says why.
    }
  }, []);

  useEffect(() => {
    void (async () => {
      // After a reload of the page the agents of the old page may still run.
      await stopAgents();
      const { project, openProjects } = loaded.settings;
      const others = openProjects.filter((path) => path !== project).reverse();
      for (const path of project === null ? others : [project, ...others]) {
        if (await load(path)) {
          const first = tasks.find((task) => task.project === path);
          setActiveId(first?.id ?? null);
          if (path !== project) void change({ kind: "openProject", path });
          for (const open of openProjects) void addWorktrees(open);
          return;
        }
        // A remembered project is gone; the next one or the user config still opens.
        setTasks((current) => current.filter((task) => task.project !== path));
        void change({ kind: "closeProject", path });
      }
      setActiveId(null);
      await load(null);
    })();
    // Only once: `tasks` are those the app starts with.
  }, [load, loaded, change, addWorktrees]);

  // Pick up edits made in an editor, but never over unsaved changes.
  useEffect(() => {
    const refresh = () => {
      if (!dirtyRef.current) void load(folder);
    };
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [load, folder]);

  useEffect(() => {
    const unlisten = guardClose(() => dirtyRef.current, () => workingRef.current);
    return () => void unlisten.then((stop) => stop());
  }, []);

  /**
   * Shows the config of another folder; false if the user or an error keeps the
   * old one. `gone`: there is nothing left to keep.
   */
  const leaveFor = async (next: string | null, gone = false) => {
    if (next === folder) return true;
    if (!gone && dirtyRef.current && !(await confirmDiscard())) return false;
    if (!(await load(next)) && !gone) return false;
    setSetupDraft({});
    return true;
  };

  /** False if the user stays with the task in front. */
  const showTask = async (task: Task) => {
    if (!(await leaveFor(configFolderOf(task)))) return false;
    setDescribing(null);
    setActiveId(task.id);
    setFinished((current) => new Set([...current].filter((id) => id !== task.id)));
    if (task.project !== project) await change({ kind: "openProject", path: task.project });
    return true;
  };

  /** The task asks in front, so that the user sees what is deleted and what goes wrong. */
  const deleteTask = async (task: Task) => {
    if (!(await showTask(task))) return;
    setView("chat");
    setRemoving(task.id);
  };

  const openProject = async (path: string) => {
    const open = tasks.find((task) => task.project === path);
    if (open) {
      await showTask(open);
      return;
    }
    if (!(await leaveFor(path))) return;
    const task = createTask(path);
    setTasks((current) => [...current, task]);
    setDescribing(null);
    setActiveId(task.id);
    setLayerId("project");
    await change({ kind: "openProject", path });
    await addWorktrees(path);
  };

  /** Opens a project next to the one in front, which stays there. */
  const openBehind = async (path: string) => {
    if (projects.includes(path)) return;
    if (project === null) return openProject(path);
    setTasks((current) => [...current, createTask(path)]);
    await change({ kind: "openProject", path });
    // The settings take the last one for the one in front.
    await change({ kind: "openProject", path: project });
    await addWorktrees(path);
  };

  /** Shows a board, or the form for a new one. */
  const showBoards = async (path: string, id: string | null) => {
    // A closed project opens when the new board is there. The page needs one in front.
    if (id !== null || project === null) await openBehind(path);
    setBoard(id === null ? null : boardKey(path, id));
    setBoardStart(id === null ? { kind: "newBoard", project: path } : null);
    setView("boards");
  };

  /** Shows another task instead of those that go, as far as one of them is in front. */
  const removeTasks = async (gone: Task[], deleted = false) => {
    const rest = tasks.filter((task) => !gone.includes(task));
    if (active && gone.includes(active)) {
      const next = rest.find((task) => task.project === active.project) ?? rest.at(-1) ?? null;
      if (!(await leaveFor(next && configFolderOf(next), deleted))) return false;
      setActiveId(next?.id ?? null);
      if (next && next.project !== active.project) {
        await change({ kind: "openProject", path: next.project });
      }
    }
    setTasks((current) => current.filter((task) => !gone.some(({ id }) => id === task.id)));
    return true;
  };

  // Every board has a task: the chat with its team, which works off the board.
  const { known: knownBoards } = boards;
  useEffect(() => {
    for (const [path, { boards, problems }] of Object.entries(knownBoards)) {
      const own = tasks.filter((task) => task.project === path);
      if (own.length === 0) continue;
      const missing = boards.filter(({ id }) => !own.some((task) => task.board === id));
      if (missing.length > 0) void addBoards(path, missing);
      // One that cannot be read right now is still there.
      const gone = own.filter(({ board }) => board !== null && !boards.some(({ id }) => id === board));
      if (gone.length > 0 && problems.length === 0) {
        // Its worktree stays, now as a task.
        void removeTasks(gone, true).then(() => addWorktrees(path));
      }
    }
  }, [knownBoards, tasks]);

  const addBoards = async (path: string, missing: Board[]) => {
    const isNew = missing.every(({ worktree }) => worktree === null);
    // Without its worktree the team makes a new one.
    const worktrees = isNew ? [] : await listWorktrees(path).then((found) => found.worktrees, () => []);
    setTasks((current) => {
      const last = current.findLastIndex((other) => other.project === path);
      if (last < 0) return current;
      const added = missing
        .filter(({ id }) => !current.some((task) => task.project === path && task.board === id))
        .map(({ id, worktree }) =>
          createBoardTask(path, id, worktrees.find((other) => other.path === worktree) ?? null),
        );
      return added.length > 0 ? current.toSpliced(last + 1, 0, ...added) : current;
    });
  };

  const setWorktree = (id: string, worktree: Worktree | null) =>
    setTasks((current) =>
      current.some((task) => task.id === id && task.worktree?.path !== worktree?.path)
        ? current.map((task) => (task.id === id ? { ...task, worktree } : task))
        : current,
    );

  const boardOf = (task: Task) =>
    knownBoards[task.project]?.boards.find(({ id }) => id === task.board);
  const workOf = (task: Task): BoardOfTask | null => {
    const board = boardOf(task);
    return board
      ? {
          project: task.project,
          board,
          change: boards.change,
          onWorktree: (worktree) => setWorktree(task.id, worktree),
        }
      : null;
  };
  const taskOf = (path: string, board: string) =>
    tasks.find((task) => task.project === path && task.board === board);
  const reportOfBoard = (path: string, board: string) => {
    const task = taskOf(path, board);
    return task ? reportOf(task) : newReport();
  };

  /** False if the user keeps it open. */
  const closeProject = async (path: string) => {
    const gone = tasks.filter((task) => task.project === path);
    if (working(gone) > 0 && !(await confirmStop(working(gone)))) return false;
    if (!(await removeTasks(gone))) return false;
    if (tasks.length === gone.length) setLayerId("user");
    setDescribing(null);
    await change({ kind: "closeProject", path });
    return true;
  };

  /** Only takes it off the list: its files and boards stay. */
  const forgetProject = async (path: string) => {
    if (projects.includes(path) && !(await closeProject(path))) return;
    await change({ kind: "forgetProject", path });
  };

  const closeTask = async (task: Task) => {
    if (reportOf(task).busy && !(await confirmStop(1))) return;
    await removeTasks([task]);
  };

  const addTask = async (task: Task) => {
    setTasks((current) => {
      // Next to the other tasks of its project.
      const last = current.findLastIndex((other) => other.project === task.project);
      return current.toSpliced(last + 1, 0, task);
    });
    setDescribing(null);
    setView("chat");
    await showTask(task);
  };

  const report = useCallback((id: string, next: Report) => {
    setReports((current) => ({ ...current, [id]: next }));
  }, []);
  const busyBefore = useRef<ReadonlySet<string>>(new Set());
  useEffect(() => {
    const busy = new Set(tasks.filter((task) => reports[task.id]?.busy).map(({ id }) => id));
    const done = [...busyBefore.current].filter((id) => !busy.has(id) && id !== activeId);
    busyBefore.current = busy;
    if (done.length > 0) setFinished((current) => new Set([...current, ...done]));
  }, [tasks, reports, activeId]);

  const index = Math.max(0, layers.findIndex((layer) => layer.id === layerId));
  const layer = layerId === "app" ? undefined : layers[index];
  const changes = layer ? changesOf(layer, drafts) : [];

  const configChanged = (id: LayerId) => {
    const key = id === "user" ? "" : (project ?? "");
    setRevisions((current) => ({ ...current, [key]: (current[key] ?? 0) + 1 }));
  };

  const save = async () => {
    if (!layer) return;
    setSaving(true);
    try {
      const next = await saveConfig(folder, layer.id, changes);
      const saved = next.layers.find((other) => other.id === layer.id);
      // Other files keep the state their unsaved changes are based on.
      setSnapshot({
        ...next,
        layers: layers.map((other) => (other.id === layer.id && saved ? saved : other)),
      });
      setDrafts(({ [layer.id]: _, ...rest }) => rest);
      configChanged(layer.id);
      setError(null);
    } catch (reason) {
      setError({ title: t("app:error.saveConfig"), text: String(reason) });
    } finally {
      setSaving(false);
    }
  };

  const skipSetup = (skip: boolean) => {
    if (project === null) return;
    void change({ kind: "skipSetup", path: project, on: skip });
    setSetupDraft({});
  };

  const startSetup = async () => {
    // The setup writes a file that unsaved settings may be based on.
    if (dirtyRef.current && !(await confirmDiscard())) return;
    setDrafts({});
    setRevision((current) => current + 1);
    skipSetup(false);
  };

  const createProject = async (target: LayerId) => {
    setSaving(true);
    try {
      // The link to the schema also creates the file when nothing else is set.
      const changes = diff({}, { $schema: schema.$id!, ...setupDraft });
      setSnapshot(await saveConfig(folder, target, changes));
      skipSetup(false);
      setLayerId(target);
      setView("chat");
      configChanged(target);
      setError(null);
    } catch (reason) {
      setError({ title: t("app:error.setUp"), text: String(reason) });
    } finally {
      setSaving(false);
    }
  };

  const discard = () => {
    if (!layer) return;
    setDrafts(({ [layer.id]: _, ...rest }) => rest);
    setRevision((current) => current + 1);
  };

  /** Adds the rule to the draft of the user config; the user checks and saves it. */
  const addRule = ({ tools, allow_commands }: ApprovalRules) => {
    const user = layers.find(({ id }) => id === "user");
    if (!user) return;
    const draft = draftOf(user, drafts);
    const old = isObject(draft.approvals) ? draft.approvals : {};
    const commands = Array.isArray(old.allow_commands) ? old.allow_commands : [];
    const approvals: JsonObject = { ...old };
    if (tools) approvals.tools = { ...(isObject(old.tools) ? old.tools : {}), ...tools };
    if (allow_commands) approvals.allow_commands = [...new Set([...commands, ...allow_commands])];
    setDrafts((current) => ({ ...current, user: { ...draft, approvals } }));
    setLayerId("user");
    setPage("approvals");
    setQuery("");
    setView("settings");
    setWantedField(allow_commands ? "approvals.allow_commands" : `approvals.tools.${Object.keys(tools ?? {})[0]}`);
  };

  /** Shows the team, or an agent of it, in the file that defines it. */
  const showTeamSettings: ShowTeamSettings = (team, agent) => {
    const isDefault = team === DEFAULT_TEAM;
    const root = isDefault ? ["team"] : ["teams", team];
    const path = !agent ? root : agent.lead ? [...root, "lead"] : [...root, "agents", agent.name];
    const defines = (layer: Layer) =>
      path.reduce<Json | undefined>((value, key) => (isObject(value) ? value[key] : undefined), draftOf(layer, drafts));
    const owner = layers.findLast((layer) => defines(layer) !== undefined) ?? layers.at(-1);
    if (owner) setLayerId(owner.id);
    setPage(!isDefault ? "teams" : agent && !agent.lead ? "members" : "team");
    setQuery("");
    setView("settings");
    setWantedField(agent || !isDefault ? path.join(".") : "team.enabled");
  };

  /** For the user's first team, where they can also see the others. */
  const defineTeams = () => {
    setPage("teams");
    setQuery("");
    setView("settings");
  };

  useEffect(() => {
    if (wantedField === null) return;
    showField(wantedField);
    setWantedField(null);
  }, [wantedField]);

  const listed = projects.length > 0 && !configuring && area !== "boards" && !(area && GLOBAL.includes(area));
  // The list shows it otherwise.
  const waiting = tasks.find(
    (task) => (task !== active || area === "boards") && reportOf(task).waiting && (!listed || settings.taskListCollapsed),
  );
  const showChat = (session: string) => {
    const task = tasks.find((other) => other !== active && reportOf(other).session === session);
    return task && (() => void showTask(task));
  };

  const taskList = (
    <SidePanel
      side="left"
      title={t("tasks:list.title")}
      labels={{
        toggle: t("tasks:list.toggle"),
        expand: t("tasks:list.expand"),
        collapse: t("tasks:list.collapse"),
      }}
      collapsed={settings.taskListCollapsed}
      onToggle={() => void change({ kind: "collapseTaskList", on: !settings.taskListCollapsed })}
    >
      <TaskList
        label={t("tasks:list.title")}
        value={describing === null ? activeId : null}
        onChange={(id) => {
          const task = tasks.find((other) => other.id === id);
          if (task) void showTask(task);
        }}
        groups={projects.map((path) => {
          const own = tasks.filter((task) => task.project === path);
          const chats = own.filter((task) => task.worktree === null && task.board === null);
          return {
            id: path,
            title: folderName(path),
            detail: path,
            actions: (
              <Button
                small
                variant="ghost"
                aria-label={t("tasks:list.newIn", { project: folderName(path) })}
                onClick={() => setDescribing(path)}
              >
                {t("tasks:list.new")}
              </Button>
            ),
            items: own.map((task) => {
              if (task.board !== null) {
                const branch = task.worktree?.branch;
                return {
                  value: task.id,
                  label: boardOf(task)?.name ?? task.board,
                  detail: [t("tasks:list.board"), ...(branch ? [branch] : [])].join(" · "),
                  state: stateOf(reportOf(task), finished.has(task.id)),
                };
              }
              const title = task.worktree?.title ?? reportOf(task).title;
              return {
                value: task.id,
                label: title,
                detail: task.worktree ? (task.worktree.branch ?? t("tasks:list.noBranch")) : undefined,
                state: stateOf(reportOf(task), finished.has(task.id)),
                // One chat in the project folder stays.
                actions: task.worktree ? (
                  <Button
                    small
                    variant="ghost"
                    aria-label={t("deleteNamed", { name: title })}
                    title={reportOf(task).busy ? t("tasks:stopFirst") : t("tasks:list.deleteHint")}
                    disabled={reportOf(task).busy}
                    onClick={() => void deleteTask(task)}
                  >
                    <TrashIcon />
                  </Button>
                ) : chats.length > 1 && (
                  <Button
                    small
                    variant="ghost"
                    aria-label={t("tasks:list.close", { title })}
                    title={t("tasks:list.closeHint")}
                    onClick={() => void closeTask(task)}
                  >
                    <CloseIcon />
                  </Button>
                ),
              };
            }),
          };
        })}
      />
    </SidePanel>
  );

  return (
    <SettingsProvider value={app}>
    <LabelsProvider value={componentLabels()}>
    <div className="app g-root">
      <NavBar
        brand={
          <>
            <img className="brand-mark" src={logo} alt="" width={28} height={28} />
            persuader
          </>
        }
        label={t("app:nav.label")}
        items={
          !settingUp
            ? [
                { value: "projects" as const, label: t("app:nav.projects") },
                ...(project
                  ? [
                      { value: "chat" as const, label: t("app:nav.chat") },
                      { value: "boards" as const, label: t("app:nav.boards") },
                      { value: "knowledge" as const, label: t("app:nav.knowledge") },
                      { value: "team" as const, label: t("app:nav.team") },
                    ]
                  : []),
                { value: "models", label: t("app:nav.models") },
                {
                  value: "extensions",
                  label: waitingCount(extensions) > 0
                      ? t("app:nav.extensionsNew", { count: waitingCount(extensions) })
                      : t("app:nav.extensions"),
                },
                { value: "usage", label: t("app:nav.usage") },
                { value: "settings", label: dirty ? t("app:nav.settingsUnsaved") : t("app:nav.settings") },
              ]
            : []
        }
        value={area}
        onChange={(next) => {
          setDescribing(null);
          setBoardStart(null);
          setView(next);
        }}
      >
        <div className="project">
          {waiting && (
            <Button
              small
              variant="primary"
              onClick={() => {
                setView("chat");
                void showTask(waiting);
              }}
            >
              {t("app:reviewElsewhere")}
            </Button>
          )}
          <span className="project-path" title={project ?? undefined}>
            {project ? <bdi>{project}</bdi> : t("app:project.none")}
          </span>
          {state === "configured" && <Badge tone="ok">{t("app:project.configured")}</Badge>}
          {state === "repository" && <Badge tone="warn">{t("app:project.notSetUp")}</Badge>}
          {state === "folder" && <Badge>{t("app:project.noRepository")}</Badge>}
          {state === "repository" && !settingUp && (
            <Button small onClick={startSetup}>
              {t("app:project.setUp")}
            </Button>
          )}
          <Button small onClick={async () => {
            const chosen = await chooseFolder();
            if (chosen) await openProject(chosen);
          }}>
            {t("app:project.open")}
          </Button>
        </div>
      </NavBar>
      <div className="workspace">
      {listed && taskList}
      <div className="workspace-main">
      {tasks.map((task) => (
        <TaskView
          key={task.id}
          task={task}
          active={task.id === activeId && describing === null}
          area={area}
          library={library}
          revision={(revisions[""] ?? 0) + (revisions[task.project] ?? 0)}
          projectBusy={tasks.some(
            (other) => other.project === task.project && !other.worktree && reportOf(other).busy,
          )}
          openElsewhere={showChat}
          onAddRule={addRule}
          onTeamSettings={showTeamSettings}
          onReport={report}
          onReview={() => {
            if (settingUp) skipSetup(true);
            setView("chat");
          }}
          removing={removing === task.id}
          onRemoving={onRemoving}
          onRemoved={() => {
            // The board stays, and its team makes a new worktree when it goes on.
            if (task.board === null) void removeTasks([task], true);
            else setWorktree(task.id, null);
          }}
          work={workOf(task)}
        />
      ))}
      {describing !== null && (
        <NewTask
          key={describing}
          project={describing}
          onCreate={(task) => void addTask(task)}
          onCancel={() => setDescribing(null)}
        />
      )}
      {error && (
        <div className="notices">
          <Notice kind="danger" title={error.title}>
            {error.text}
          </Notice>
        </div>
      )}
      <SettingsError />
      {settingUp && state === "folder" && <NoProject onContinue={() => skipSetup(true)} />}
      {settingUp && state === "repository" && snapshot && (
        <Setup
          key={`setup ${project}`}
          project={project}
          snapshot={snapshot}
          draft={setupDraft}
          saving={saving}
          onChange={setSetupDraft}
          onCreate={createProject}
          onSkip={() => skipSetup(true)}
        />
      )}
      {configuring && (
        <div className="layers">
          <Segment
            label={t("settings:file.label")}
            options={[
              ...layers.map((other) => {
                const file = t(`settings:file.${other.id}`);
                const unsaved = changesOf(other, drafts).length > 0;
                return { value: other.id, label: unsaved ? t("settings:file.unsaved", { file }) : file };
              }),
              { value: "app" as const, label: t("settings:file.app") },
            ]}
            value={layer?.id ?? layerId}
            onChange={setLayerId}
          />
          {layer && (
            <span className="path" title={layer.path}>
              <bdi>{layer.path}</bdi>
            </span>
          )}
          {layerId === "app" && (
            <span className="path" title={app.path}>
              <bdi>{app.path}</bdi>
            </span>
          )}
          {layer && !layer.exists && <span className="origin new-file">{t("settings:file.created")}</span>}
        </div>
      )}
      {configuring && layer && snapshot && (
        <Editor
          key={`${layer.id}-${revision}`}
          snapshot={snapshot}
          library={library}
          extensionProfiles={extensionProfiles(extensions)}
          index={index}
          drafts={drafts}
          page={page}
          query={query}
          onPage={setPage}
          onQuery={setQuery}
          reportInvalid={reportInvalid}
          onChange={(draft) => setDrafts((current) => ({ ...current, [layer.id]: draft }))}
          changeCount={changes.length}
          invalid={invalid}
          saving={saving}
          onSave={save}
          onDiscard={discard}
        />
      )}
      {area === "projects" && (
        <ProjectsView
          projects={projects}
          project={project}
          boards={boards}
          reportOf={reportOfBoard}
          onAdd={(path) => void openBehind(path)}
          onShow={(path) => {
            setView("chat");
            void openProject(path);
          }}
          onClose={(path) => void closeProject(path)}
          onRemove={(path) => void forgetProject(path)}
          onBoard={(path, id) => void showBoards(path, id)}
          onNewBoard={(path) => void showBoards(path, null)}
        />
      )}
      {area === "boards" && project !== null && (
        <BoardsView
          projects={projects}
          project={project}
          boards={boards}
          value={board}
          onChange={setBoard}
          start={boardStart}
          onOpenProject={openBehind}
          reportOf={reportOfBoard}
          onChat={(path, id) => {
            const task = taskOf(path, id);
            if (!task) return;
            // Back on the page, it shows the same board.
            setBoard(boardKey(path, id));
            void showTask(task).then((shown) => shown && setView("chat"));
          }}
          onTeams={defineTeams}
        />
      )}
      {area === "models" && <ModelsView state={library} />}
      {area === "extensions" && (
        <ExtensionsView
          key={project}
          project={project}
          state={extensions}
          onChanged={(scope) => configChanged(scope === "user" ? "user" : "project")}
        />
      )}
      {area === "usage" && <UsageView revision={working(tasks)} />}
      {configuring && layerId === "app" && (
        <AppSettings />
      )}
      </div>
      </div>
    </div>
    </LabelsProvider>
    </SettingsProvider>
  );
}

const draftOf = (layer: Layer, drafts: Drafts) => drafts[layer.id] ?? normalize(layer.values);
const changesOf = (layer: Layer, drafts: Drafts) => diff(layer.values, draftOf(layer, drafts));

function Editor(props: {
  snapshot: Snapshot;
  library: LibraryState;
  extensionProfiles: string[];
  index: number;
  drafts: Drafts;
  page: string;
  query: string;
  onPage: (page: string) => void;
  onQuery: (query: string) => void;
  reportInvalid: (path: string, message: string | null) => void;
  onChange: (draft: JsonObject) => void;
  changeCount: number;
  invalid: Record<string, string>;
  saving: boolean;
  onSave: () => void;
  onDiscard: () => void;
}) {
  const t = useTexts();
  const { snapshot, index, drafts, query, invalid, changeCount, reportInvalid } = props;
  // After an attempt to save, empty fields that need a value are marked, too.
  const [attempted, setAttempted] = useState(false);
  const [target, setTarget] = useState<string | null>(null);
  const layer = snapshot.layers[index]!;
  const draft = draftOf(layer, drafts);
  const original = normalize(layer.values);
  const readOnly = layer.error !== null;

  const below = snapshot.layers
    .slice(0, index)
    .reduce<JsonObject>((all, other) => merge(all, draftOf(other, drafts)) as JsonObject, {});
  const { environment } = snapshot;
  const existing = problemsOf(below, original, environment, props.extensionProfiles);
  const isOld = (problem: Problem) => existing.some((other) => sameProblem(problem, other));
  const found: Problem[] = [
    // Text that is not in the draft yet.
    ...Object.entries(invalid).map(([path, message]) => ({
      path,
      message,
      missing: false,
    })),
    ...problemsOf(below, draft, environment, props.extensionProfiles),
  ];
  // Old mistakes are shown but do not keep the user from saving something else.
  const blocking = found.filter((problem) => problem.path in invalid || !isOld(problem));
  const problems: FieldProblem[] = found.map((problem) => ({
    ...problem,
    quiet: problem.missing && !attempted && !isOld(problem),
  }));
  const loud = problems.filter((problem) => !problem.quiet);
  const paths = [...new Set(loud.map((problem) => problem.path))].filter((path) => path !== "");
  const unknown = loud.filter((problem) => problem.path === "");

  const sources = (key: string, from: Layer[]) =>
    from.map((other) => ({ label: t(`settings:file.${other.id}`), value: draftOf(other, drafts)[key] }));

  // Without any `model`, llm.model names the model.
  const llm = merge(below, draft) as JsonObject;
  const llmModel = { label: "llm.model", value: isObject(llm.llm) ? llm.llm.model : undefined };

  const page = pages.find(({ id }) => id === props.page) ?? pages[0]!;
  const parts = useMemo(() => (query === "" ? page.parts : matching(query)), [query, page, t]);
  const shown = parts.flatMap(({ keys }) => keys);
  // Objects that are spread over pages have no field that shows their own problems.
  const spread = [...new Set(shown.map(splitKey).flatMap(([top, name]) => (name ? [top] : [])))];
  const context = {
    environment: snapshot.environment,
    shared: layer.id !== "user",
    problems,
    reportInvalid,
    library: props.library,
    llm: {
      apiKey: llm["api-key"],
      apiBase: llm["api-base"],
      overridden: llm.model !== undefined || snapshot.environment.includes("PERSUADER_MODEL"),
      addresses: addressesOf(snapshot.layers.find(({ id }) => id === "user")?.values ?? {}),
    },
  };

  const change = (key: string, value: Json | undefined) => {
    const next = { ...draft };
    if (value !== undefined) next[key] = value;
    // Keep an emptied section of the file: it may hold commented-out examples.
    else if (isObject(original[key])) next[key] = {};
    else delete next[key];
    props.onChange(next);
  };

  const field = (key: string) => {
    const [top, name] = splitKey(key);
    const common = {
      path: top,
      node:
        top === "agent-profile"
          ? { ...schema.properties![top]!, enum: ["none", ...new Set([...profileNames(llm), ...props.extensionProfiles])] }
          : schema.properties![top]!,
      value: draft[top],
      lower: [
        ...sources(top, snapshot.layers.slice(0, index).reverse()),
        ...(top === "model" ? [llmModel] : []),
      ],
      upper: sources(top, snapshot.layers.slice(index + 1).reverse()),
      onChange: (value: Json | undefined) => change(top, value),
    };
    return name === undefined ? (
      <Field key={key} name={top} {...common} />
    ) : (
      <Property key={key} name={name} {...common} />
    );
  };

  const goTo = (path: string) => {
    const target = pageOf(path);
    if (!target) return;
    props.onQuery("");
    props.onPage(target.id);
    setTarget(path);
  };
  useEffect(() => {
    if (target === null) return;
    showField(target);
    setTarget(null);
  }, [target]);

  // A mistake can lead to a page that is out of sight in the navigation.
  useEffect(() => {
    const current = document.querySelector(".settings > nav [aria-current]");
    current?.scrollIntoView?.({ block: "nearest" });
  }, [page.id]);

  const save = () => {
    const first = blocking[0];
    if (first) {
      setAttempted(true);
      goTo(first.path);
    } else {
      setAttempted(false);
      props.onSave();
    }
  };

  return (
    <>
      <div className="settings">
        <nav aria-label={t("settings:nav")}>
          <Input
            small
            type="search"
            aria-label={t("settings:searchLabel")}
            placeholder={t("settings:search")}
            value={query}
            onChange={(event) => props.onQuery(event.target.value)}
          />
          <SideNav
            items={pages.map(({ id, title, group }) => ({
              value: id,
              label: t(`pages:${title}`),
              group: t(`pages:${group}`),
              errors: paths.filter((path) => pageOf(path)?.id === id).length,
            }))}
            value={query === "" ? page.id : null}
            onChange={(id) => {
              props.onQuery("");
              props.onPage(id);
            }}
          />
        </nav>
        <main key={query === "" ? page.id : "search"}>
          <h2 className="title-2">{query === "" ? t(`pages:${page.title}`) : t("settings:results")}</h2>
          {query === "" && <p className="page-description">{t(`pages:${page.description}`)}</p>}
          {layer.error && (
            <Notice kind="danger" title={t("settings:file.unreadable")}>
              {layer.error}
            </Notice>
          )}
          {unknown.length > 0 && (
            <Notice kind="danger" title={t("settings:file.unknown")}>
              {unknown.map(({ message }) => message).join(" ")}
            </Notice>
          )}
          <Form.Provider value={context}>
            <fieldset disabled={readOnly || props.saving}>
              {spread.map((top) => (
                <Problems key={top} path={top} />
              ))}
              {parts.map((part) => (
                <Panel
                  small
                  key={part.title ?? part.keys[0]}
                  title={part.title && t(`pages:${part.title}`)}
                  subtitle={part.description && t(`pages:${part.description}`)}
                >
                  {part.keys.map((key) => field(key))}
                </Panel>
              ))}
              {shown.some((key) => splitKey(key)[0] === "sap_adt") && (
                <p className="description">
                  {snapshot.environment.includes("PERSUADER_SAP_ADT_PASSWORD")
                    ? t("settings:sapPassword.set")
                    : t("settings:sapPassword.notSet")}
                </p>
              )}
            </fieldset>
          </Form.Provider>
          {shown.length === 0 && <p>{t("settings:noMatch", { query })}</p>}
        </main>
      </div>
      <footer>
        <div className="problems">
          <ErrorSummary items={paths.map((path) => ({ id: path, label: path }))} onSelect={goTo} />
        </div>
        <span>
          {changeCount === 0
            ? t("settings:changes.none")
            : t("settings:changes.count", { count: changeCount })}
        </span>
        <Button
          disabled={(changeCount === 0 && Object.keys(invalid).length === 0) || props.saving}
          onClick={props.onDiscard}
        >
          {t("settings:changes.discard")}
        </Button>
        <Button
          variant="primary"
          disabled={
            (changeCount === 0 && Object.keys(invalid).length === 0) || readOnly || props.saving
          }
          onClick={save}
        >
          {t("save")}
        </Button>
      </footer>
    </>
  );
}

/** Opens what the field at `path`, or the closest one around it, is in and focuses it. */
function showField(path: string) {
  let closest: HTMLElement | null = null;
  for (const element of document.querySelectorAll<HTMLElement>(".settings [data-path]")) {
    const own = element.dataset.path!;
    if (isWithin(path, own) && own.length > (closest?.dataset.path!.length ?? 0)) closest = element;
  }
  if (!closest) return;
  for (let parent = closest.closest("details"); parent; parent = parent.parentElement?.closest("details") ?? null) {
    parent.open = true;
  }
  closest.scrollIntoView?.({ block: "center" });
  const control =
    closest.querySelector<HTMLElement>("input, textarea, select") ?? closest.querySelector("button");
  control?.focus({ preventScroll: true });
}

/** The settings that match the search, by page. The config files and docs are English, so that finds them, too. */
function matching(query: string): Part[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  return pages
    .map(({ title, parts }) => ({
      title,
      keys: parts
        .flatMap(({ keys }) => keys)
        .filter((key) => {
          const node = nodeOf(key);
          const text = `${key} ${describe(node)} ${englishDescription(node)}`.toLowerCase();
          return words.every((word) => text.includes(word));
        }),
    }))
    .filter(({ keys }) => keys.length > 0);
}
