// The Kanban boards: the user collects work items for a team, and the team works off
// what is ready. The rules are in crates/persuader-boards; what makes a team start is
// in boards.ts.
import {
  Badge,
  Button,
  Comment,
  CommentList,
  Drawer,
  Field,
  Input,
  KanbanBoard,
  Notice,
  Panel,
  Radio,
  Select,
  Textarea,
  type BadgeProps,
  type KanbanCard,
} from "@uxmichael/glut";
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import {
  chooseFolder,
  confirmDelete,
  confirmDiscard,
  confirmStop,
  createBoard,
  deleteBoard,
  ITEM_KINDS,
  LANES,
  listWorktrees,
  loadConfig,
  moveBoard,
  type Author,
  type Board,
  type BoardChange,
  type Draft,
  type ItemComment,
  type ItemKind,
  type Lane,
  type WorkItem,
} from "./api";
import { DEFAULT_TEAM, teamsOf, type Boards } from "./boards";
import { visible } from "./chat";
import { formatDate, fromSource, t, useTexts } from "./i18n";
import { Markdown } from "./markdown";
import { useSettings } from "./settings";
import { folderName, type Report } from "./tasks";

const KIND_TONE: Record<ItemKind, BadgeProps["tone"]> = {
  epic: "brand",
  user_story: "info",
  bug: "danger",
  task: undefined,
};

/** Names a board among those of all projects. */
export const boardKey = (project: string, board: string) => `${project}\n${board}`;

const Kind = ({ kind }: { kind: ItemKind }) => <Badge tone={KIND_TONE[kind]}>{t(`boards:kind.${kind}`)}</Badge>;

export const teamName = (team: string) => (team === DEFAULT_TEAM ? t("boards:team.default") : team);

const isFinished = ({ lane }: WorkItem) => lane === "review" || lane === "done";

/** What the team does with an item in progress. */
function stateOf(board: Board, item: WorkItem, busy: boolean): KanbanCard["state"] {
  if (item.lane !== "in_progress") return undefined;
  if (item.blocked) return { label: t("boards:item.blocked"), tone: "warn" };
  if (board.waiting.includes(item.id)) return { label: t("boards:item.waiting") };
  return busy ? { label: t("boards:item.working"), tone: "info" } : { label: t("boards:item.paused") };
}

function cardOf(board: Board, item: WorkItem, busy: boolean): KanbanCard {
  const parts = board.items.filter(({ parent }) => parent === item.id);
  return {
    id: String(item.id),
    number: `#${item.id}`,
    kind: <Kind kind={item.kind} />,
    title: visible(item.title),
    detail: item.parent === null ? undefined : t("boards:item.partOf", { number: item.parent }),
    state: stateOf(board, item, busy),
    facts: [
      ...(parts.length > 0 ? [t("boards:item.parts", { done: parts.filter(isFinished).length, count: parts.length })] : []),
      ...(item.comments.length > 0 ? [t("boards:item.comments", { count: item.comments.length })] : []),
    ],
  };
}

/** The agent of the board, in one word. */
export function statusOf(board: Board, report: Report): { label: string; tone?: BadgeProps["tone"] } {
  if (board.team === null) return { label: t("boards:status.noTeam"), tone: "warn" };
  if (report.waiting) return { label: t("boards:status.decision"), tone: "warn" };
  if (report.busy) return { label: t("boards:status.working"), tone: "info" };
  if (board.problem !== null) return { label: t("boards:status.problem"), tone: "danger" };
  if (!board.active) return { label: t("boards:status.paused") };
  if (report.state === "starting" || board.hasWork) return { label: t("boards:status.starting"), tone: "info" };
  return { label: t("boards:status.waiting"), tone: "ok" };
}

export type Open = { kind: "item"; id: number } | { kind: "newItem" } | { kind: "newBoard"; project?: string } | { kind: "board" };

export function BoardsView(props: {
  /** The open ones; `project` is in front. */
  projects: string[];
  project: string;
  boards: Boards;
  /** The board that is shown, see `boardKey`. */
  value: string | null;
  onChange: (key: string) => void;
  /** What the page shows in the drawer at first. */
  start?: Open | null;
  /** Opens a project without leaving the page. */
  onOpenProject: (project: string) => Promise<void>;
  /** What the agent of a board does. */
  reportOf: (project: string, board: string) => Report;
  onChat: (project: string, board: string) => void;
  onTeams: () => void;
}) {
  const t = useTexts();
  const { projects, project, boards, value, onChange, reportOf, onChat, onTeams, onOpenProject } = props;
  const all = projects.flatMap((path) =>
    (boards.known[path]?.boards ?? []).map((board) => ({ key: boardKey(path, board.id), project: path, board })),
  );
  const shown =
    all.find(({ key }) => key === value) ?? all.find((other) => other.project === project) ?? all[0];
  const [open, setOpen] = useState<Open | null>(props.start ?? null);
  const [error, setError] = useState<string | null>(null);
  const place = shown?.project ?? project;
  const teams = useTeams(place);
  // Text in a form of the drawer that is not saved.
  const unsaved = useRef(false);

  /** False if it did not work, which the page then shows. */
  const run = useCallback(async (work: () => Promise<unknown>) => {
    setError(null);
    try {
      await work();
      return true;
    } catch (reason) {
      setError(String(reason));
      return false;
    }
  }, []);

  /** Shows something else in the drawer, unless the user wants to keep their text. */
  const show = async (next: Open | null) => {
    if (unsaved.current && !(await confirmDiscard())) return;
    unsaved.current = false;
    setOpen(next);
  };

  const loaded = projects.every((path) => boards.known[path] !== undefined);
  const problems = projects.flatMap((path) => boards.known[path]?.problems ?? []);
  const notices = (
    <>
      {error !== null && (
        <Notice kind="danger" title={t("failed")}>
          {error}
        </Notice>
      )}
      {problems.length > 0 && (
        <Notice kind="warn" title={t("boards:unreadable")}>
          {problems.join("\n")}
        </Notice>
      )}
    </>
  );
  const newBoard = open?.kind === "newBoard" && (
    <Drawer title={t("boards:new.title")} onClose={() => void show(null)}>
      <NewBoard
        projects={projects}
        project={open.project ?? place}
        unsaved={unsaved}
        onTeams={onTeams}
        onCreate={async (path, name, team, separate) => {
          const created = await run(async () => {
            const board = await createBoard(path, name, team, separate);
            if (!projects.includes(path)) await onOpenProject(path);
            boards.show(path, board);
            onChange(boardKey(path, board.id));
          });
          if (!created) return;
          unsaved.current = false;
          setOpen(null);
        }}
      />
    </Drawer>
  );

  if (!shown) {
    return (
      <main className="boards">
        {notices}
        {loaded ? (
          <Panel title={t("boards:none.title")} subtitle={t("boards:none.text")}>
            <Button variant="primary" onClick={() => void show({ kind: "newBoard" })}>
              {t("boards:new.title")}
            </Button>
          </Panel>
        ) : (
          <p className="origin">{t("loading")}</p>
        )}
        {newBoard}
      </main>
    );
  }

  const { board } = shown;
  const report = reportOf(shown.project, board.id);
  const status = statusOf(board, report);
  const change = (next: BoardChange) => run(() => boards.change(shown.project, board.id, next));
  const item = open?.kind === "item" ? board.items.find(({ id }) => id === open.id) : undefined;
  const itemsOf = (lane: Lane) => board.items.filter((item) => item.lane === lane);

  const remove = async () => {
    if (report.busy && !(await confirmStop(1))) return;
    if (!(await confirmDelete(board.name))) return;
    if (await run(() => deleteBoard(shown.project, board.id))) {
      unsaved.current = false;
      setOpen(null);
      await boards.reload(shown.project);
    }
  };

  return (
    <main className="boards">
      <div className="row boards-head">
        <span className="row boards-project">
          {t("boards:project.label")}
          <Button
            small
            title={shown.project}
            aria-label={`${t("boards:project.change")}: ${folderName(shown.project)}`}
            onClick={() => void show({ kind: "board" })}
          >
            {folderName(shown.project)}
          </Button>
        </span>
        <Select
          className="boards-choice"
          aria-label={t("boards:choose")}
          value={shown.key}
          onChange={async ({ target }) => {
            const next = target.value;
            if (unsaved.current && !(await confirmDiscard())) return;
            unsaved.current = false;
            setOpen(null);
            setError(null);
            onChange(next);
          }}
        >
          {projects.map((path) => (
            <optgroup key={path} label={folderName(path)}>
              {all
                .filter((other) => other.project === path)
                .map(({ key, board }) => (
                  <option key={key} value={key}>
                    {board.name}
                  </option>
                ))}
            </optgroup>
          ))}
        </Select>
        <label className="row">
          {t("boards:team.label")}
          <TeamSelect
            teams={teams}
            value={board.team}
            onChange={(team) => void change({ kind: "assign", team })}
          />
        </label>
        <span role="status">
          <Badge tone={status.tone}>{status.label}</Badge>
        </span>
        <div className="row boards-actions">
          {report.waiting && (
            <Button small variant="primary" onClick={() => onChat(shown.project, board.id)}>
              {t("boards:decide")}
            </Button>
          )}
          {board.team !== null && (
            <Button
              small
              title={board.active ? t("boards:pauseHint") : t("boards:startHint")}
              onClick={() => void change({ kind: "activate", on: !board.active })}
            >
              {board.active ? t("boards:pause") : t("boards:start")}
            </Button>
          )}
          <Button small onClick={() => onChat(shown.project, board.id)}>
            {t("boards:chat")}
          </Button>
          <Button small variant="ghost" onClick={() => void show({ kind: "board" })}>
            {t("boards:edit")}
          </Button>
          <Button small variant="ghost" onClick={() => void show({ kind: "newBoard" })}>
            {t("boards:new.title")}
          </Button>
        </div>
      </div>
      {notices}
      {board.problem !== null && (
        <Notice kind="danger" title={t("boards:problem")}>
          {visible(board.problem)}
        </Notice>
      )}
      {board.team === null && (
        <Notice kind="info" title={t("boards:noTeam.title")}>
          {teams?.length === 0 ? t("boards:noTeam.define") : t("boards:noTeam.choose")}{" "}
          {teams?.length === 0 && (
            <Button small onClick={onTeams}>
              {t("boards:team.define")}
            </Button>
          )}
        </Notice>
      )}
      <KanbanBoard
        className="boards-lanes"
        label={board.name}
        value={item ? String(item.id) : null}
        onChange={(id) => void show({ kind: "item", id: Number(id) })}
        onMove={(id, lane, before) =>
          void change({
            kind: "move",
            item: Number(id),
            lane: lane as Lane,
            before: before === null ? null : Number(before),
          })
        }
        lanes={LANES.map((lane) => ({
          id: lane,
          title: t(`boards:lane.${lane}`),
          hint: t(`boards:hint.${lane}`),
          cards: itemsOf(lane).map((item) => cardOf(board, item, report.busy)),
          action: lane === "backlog" && (
            <Button small onClick={() => void show({ kind: "newItem" })}>
              {t("boards:item.new")}
            </Button>
          ),
        }))}
      />
      {newBoard}
      {open?.kind === "newItem" && (
        <Drawer title={t("boards:item.newTitle")} onClose={() => void show(null)}>
          <ItemForm
            submit={t("boards:item.create")}
            hint={t("boards:item.createHint")}
            unsaved={unsaved}
            onSubmit={async (draft) => {
              if (!(await change({ kind: "add", draft, lane: "backlog" }))) return false;
              setOpen(null);
              return true;
            }}
          />
        </Drawer>
      )}
      {open?.kind === "board" && (
        <Drawer title={t("boards:edit")} onClose={() => void show(null)}>
          <EditBoard
            key={shown.key}
            projects={projects}
            project={shown.project}
            board={board}
            busy={report.busy}
            unsaved={unsaved}
            onMove={async (path, team, separate) => {
              const moved = await run(async () => {
                const next = await moveBoard(shown.project, board.id, path, team, separate);
                if (!projects.includes(path)) await onOpenProject(path);
                boards.show(path, next);
                onChange(boardKey(path, next.id));
              });
              if (!moved) return;
              unsaved.current = false;
              setOpen(null);
              await boards.reload(shown.project);
            }}
            onRename={(name) => change({ kind: "rename", name })}
            onDelete={() => void remove()}
          />
        </Drawer>
      )}
      {item && (
        <Drawer
          key={item.id}
          title={visible(item.title)}
          meta={
            <>
              <Kind kind={item.kind} />#{item.id}
              {item.author.kind === "agent" && <span>{t("boards:item.by", { name: authorName(item.author) })}</span>}
            </>
          }
          onClose={() => void show(null)}
        >
          <ItemDetails
            board={board}
            item={item}
            busy={report.busy}
            unsaved={unsaved}
            onChange={change}
            onShow={(id) => void show({ kind: "item", id })}
            onDelete={async () => {
              if (!(await confirmDelete(`#${item.id} ${visible(item.title)}`))) return;
              if (!(await change({ kind: "delete", item: item.id }))) return;
              unsaved.current = false;
              setOpen(null);
            }}
          />
        </Drawer>
      )}
    </main>
  );
}

/** The teams in the config of a project; undefined until it is read. */
function useTeams(project: string): string[] | undefined {
  const [teams, setTeams] = useState<string[] | undefined>(undefined);
  useEffect(() => {
    let current = true;
    const load = () =>
      loadConfig(project).then(
        (snapshot) => current && setTeams(teamsOf(snapshot)),
        // The page of the settings says what is wrong with the config.
        () => current && setTeams([]),
      );
    void load();
    // The config may have been changed in an editor.
    window.addEventListener("focus", load);
    return () => {
      current = false;
      window.removeEventListener("focus", load);
    };
  }, [project]);
  return teams;
}

function TeamSelect(props: {
  id?: string;
  teams: string[] | undefined;
  value: string | null;
  onChange: (team: string | null) => void;
}) {
  const t = useTexts();
  const { teams, value, onChange } = props;
  const isGone = value !== null && teams !== undefined && !teams.includes(value);
  return (
    <Select
      id={props.id}
      aria-invalid={isGone || undefined}
      value={value ?? ""}
      onChange={({ target }) => onChange(target.value === "" ? null : target.value)}
    >
      <option value="">{t("boards:team.none")}</option>
      {teams?.map((team) => (
        <option key={team} value={team}>
          {teamName(team)}
        </option>
      ))}
      {value !== null && !teams?.includes(value) && (
        <option value={value}>{isGone ? t("boards:team.gone", { name: teamName(value) }) : teamName(value)}</option>
      )}
    </Select>
  );
}

/** Chooses among the open projects, those the app knows, and any other folder. */
function ProjectSelect(props: {
  id?: string;
  "aria-describedby"?: string;
  disabled?: boolean;
  /** The open ones. */
  projects: string[];
  value: string;
  onChange: (project: string) => void;
}) {
  const t = useTexts();
  const { projects, value, onChange, ...control } = props;
  const { settings } = useSettings();
  const known = [...new Set([...settings.projects, value])].filter((path) => !projects.includes(path));
  const options = (paths: string[]) =>
    paths.map((path) => (
      <option key={path} value={path} title={path}>
        {folderName(path)}
      </option>
    ));
  return (
    <Select
      {...control}
      value={value}
      onChange={async ({ target }) => {
        const next = target.value === "" ? await chooseFolder() : target.value;
        if (next) onChange(next);
      }}
    >
      {options(projects)}
      {known.length > 0 && <optgroup label={t("boards:project.known")}>{options(known)}</optgroup>}
      <option value="">{t("boards:project.other")}</option>
    </Select>
  );
}

/** Whether the team gets a worktree, as the user chose or as the project allows. */
function usePlace(project: string) {
  const [separate, setSeparate] = useState(true);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    const show = (problem: string | null) => {
      if (!current) return;
      setProblem(problem);
      setSeparate(problem === null);
    };
    listWorktrees(project).then(
      (overview) => show(overview.problem),
      (reason) => show(String(reason)),
    );
    return () => {
      current = false;
    };
  }, [project]);
  return { separate, setSeparate, problem };
}

function PlaceField({ separate, setSeparate, problem }: ReturnType<typeof usePlace>) {
  const t = useTexts();
  return (
    <fieldset>
      <legend>{t("boards:new.place")}</legend>
      <Radio name="board-place" checked={separate} disabled={problem !== null} onChange={() => setSeparate(true)}>
        {t("boards:new.inWorktree")}
      </Radio>
      <p className="description">{problem ?? t("boards:new.inWorktreeHint")}</p>
      <Radio name="board-place" checked={!separate} onChange={() => setSeparate(false)}>
        {t("boards:new.inFolder")}
      </Radio>
      <p className="description">{t("boards:new.inFolderHint")}</p>
    </fieldset>
  );
}

type Unsaved = { current: boolean };

function NewBoard(props: {
  projects: string[];
  project: string;
  unsaved: Unsaved;
  onTeams: () => void;
  onCreate: (project: string, name: string, team: string | null, separate: boolean) => Promise<void>;
}) {
  const t = useTexts();
  const { projects, unsaved, onTeams, onCreate } = props;
  const [project, setProject] = useState(props.project);
  const [name, setName] = useState("");
  /** Undefined until the user chooses. */
  const [chosen, setChosen] = useState<string | null | undefined>(undefined);
  const place = usePlace(project);
  const [creating, setCreating] = useState(false);
  const teams = useTeams(project);
  const team = chosen === undefined ? (teams?.[0] ?? null) : chosen;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setCreating(true);
    await onCreate(project, name, team, place.separate);
    setCreating(false);
  };

  return (
    <form className="boards-form" onSubmit={(event) => void submit(event)}>
      <Field label={t("boards:project.label")} hint={<ProjectHint projects={projects} project={project} />}>
        {(control) => (
          <ProjectSelect
            {...control}
            projects={projects}
            value={project}
            onChange={(next) => {
              setProject(next);
              setChosen(undefined);
            }}
          />
        )}
      </Field>
      <Field label={t("boards:new.name")}>
        {(control) => (
          <Input
            {...control}
            autoFocus
            maxLength={60}
            placeholder={t("boards:new.nameExample")}
            value={name}
            onChange={({ target }) => {
              unsaved.current = target.value !== "";
              setName(target.value);
            }}
          />
        )}
      </Field>
      <Field label={t("boards:team.label")} hint={teams?.length === 0 ? t("boards:noTeam.define") : t("boards:team.hint")}>
        {(control) => <TeamSelect id={control.id} teams={teams} value={team} onChange={setChosen} />}
      </Field>
      {teams?.length === 0 && (
        <div className="row">
          <Button small onClick={onTeams}>
            {t("boards:team.define")}
          </Button>
        </div>
      )}
      <PlaceField {...place} />
      <div className="row">
        <Button type="submit" variant="primary" disabled={creating || name.trim() === ""}>
          {t("boards:new.create")}
        </Button>
      </div>
    </form>
  );
}

function ProjectHint({ projects, project }: { projects: string[]; project: string }) {
  const t = useTexts();
  return (
    <>
      <span className="boards-path">{project}</span> {t("boards:project.hint")}
      {!projects.includes(project) && ` ${t("boards:project.opens")}`}
    </>
  );
}

/** The project of a board, and what is to be decided to give it to another one. */
function MoveBoard(props: {
  projects: string[];
  project: string;
  board: Board;
  busy: boolean;
  onMove: (project: string, team: string | null, separate: boolean) => Promise<void>;
}) {
  const t = useTexts();
  const { projects, board, busy, onMove } = props;
  const [project, setProject] = useState(props.project);
  /** Undefined until the user chooses. */
  const [chosen, setChosen] = useState<string | null | undefined>(undefined);
  const [moving, setMoving] = useState(false);
  const place = usePlace(project);
  const teams = useTeams(project);
  // The other project may have a team of the same name.
  const same = teams?.find((team) => team === board.team);
  const team = chosen === undefined ? (same ?? teams?.[0] ?? null) : chosen;
  return (
    <form
      className="boards-form boards-section"
      onSubmit={async (event) => {
        event.preventDefault();
        setMoving(true);
        await onMove(project, team, place.separate);
        setMoving(false);
      }}
    >
      <Field
        label={t("boards:project.label")}
        hint={busy ? t("boards:move.busy") : <ProjectHint projects={projects} project={project} />}
      >
        {(control) => (
          <ProjectSelect
            {...control}
            disabled={busy}
            projects={projects}
            value={project}
            onChange={(next) => {
              setProject(next);
              setChosen(undefined);
            }}
          />
        )}
      </Field>
      {project !== props.project && !busy && (
        <>
          <p className="description">{t("boards:move.hint")}</p>
          <Field label={t("boards:team.label")} hint={teams?.length === 0 ? t("boards:noTeam.define") : undefined}>
            {(control) => <TeamSelect id={control.id} teams={teams} value={team} onChange={setChosen} />}
          </Field>
          <PlaceField {...place} />
          <div className="row">
            <Button type="submit" variant="primary" disabled={moving}>
              {t("boards:move.submit")}
            </Button>
          </div>
        </>
      )}
    </form>
  );
}

function EditBoard(props: {
  projects: string[];
  project: string;
  board: Board;
  busy: boolean;
  onMove: (project: string, team: string | null, separate: boolean) => Promise<void>;
  unsaved: Unsaved;
  onRename: (name: string) => Promise<boolean>;
  onDelete: () => void;
}) {
  const t = useTexts();
  const { board, unsaved, onRename, onDelete, ...move } = props;
  const [name, setName] = useState(board.name);
  return (
    <>
      <form
        className="boards-form"
        onSubmit={async (event) => {
          event.preventDefault();
          if (await onRename(name)) unsaved.current = false;
        }}
      >
        <Field
          label={t("boards:new.name")}
          hint={board.separate ? t("boards:new.inWorktree") : t("boards:new.inFolder")}
        >
          {(control) => (
            <Input
              {...control}
              maxLength={60}
              value={name}
              onChange={({ target }) => {
                unsaved.current = target.value !== board.name;
                setName(target.value);
              }}
            />
          )}
        </Field>
        <div className="row">
          <Button type="submit" variant="primary" disabled={name.trim() === "" || name === board.name}>
            {t("save")}
          </Button>
        </div>
      </form>
      <MoveBoard {...move} board={board} />
      <section className="boards-section">
        <p className="description">{board.separate ? t("boards:deleteHintWorktree") : t("boards:deleteHint")}</p>
        <Button small variant="danger" onClick={onDelete}>
          {t("boards:delete")}
        </Button>
      </section>
    </>
  );
}

function ItemForm(props: {
  item?: WorkItem;
  submit: string;
  hint?: string;
  unsaved: Unsaved;
  /** False if it was not saved. */
  onSubmit: (draft: Draft) => Promise<boolean>;
}) {
  const t = useTexts();
  const { item, submit, hint, unsaved, onSubmit } = props;
  const saved: Draft = {
    kind: item?.kind ?? "user_story",
    title: item?.title ?? "",
    description: item?.description ?? "",
  };
  const [draft, setDraft] = useState(saved);
  const [saving, setSaving] = useState(false);
  const isChanged =
    draft.kind !== saved.kind || draft.title !== saved.title || draft.description !== saved.description;
  const update = (change: Partial<Draft>) => {
    const next = { ...draft, ...change };
    unsaved.current = next.title !== saved.title || next.description !== saved.description;
    setDraft(next);
  };
  return (
    <form
      className="boards-form"
      onSubmit={async (event) => {
        event.preventDefault();
        setSaving(true);
        if (await onSubmit(draft)) unsaved.current = false;
        setSaving(false);
      }}
    >
      <Field label={t("boards:item.kind")}>
        {(control) => (
          <Select {...control} value={draft.kind} onChange={({ target }) => update({ kind: target.value as ItemKind })}>
            {ITEM_KINDS.map((kind) => (
              <option key={kind} value={kind}>
                {t(`boards:kind.${kind}`)}
              </option>
            ))}
          </Select>
        )}
      </Field>
      <Field label={t("boards:item.title")}>
        {(control) => (
          <Input
            {...control}
            autoFocus={!item}
            maxLength={200}
            placeholder={t("boards:item.titleExample")}
            value={draft.title}
            onChange={({ target }) => update({ title: target.value })}
          />
        )}
      </Field>
      <Field label={t("boards:item.description")} hint={hint}>
        {(control) => (
          <Textarea
            {...control}
            rows={item ? 6 : 10}
            placeholder={t("boards:item.descriptionExample")}
            value={draft.description}
            onChange={({ target }) => update({ description: target.value })}
          />
        )}
      </Field>
      {(!item || isChanged) && (
        <div className="row">
          <Button type="submit" variant="primary" disabled={saving || draft.title.trim() === ""}>
            {submit}
          </Button>
        </div>
      )}
    </form>
  );
}

function authorName(author: Author) {
  if (author.kind === "agent") return visible(author.name);
  return author.kind === "user" ? t("boards:you") : "persuader";
}

/** persuader's own comments are in English and can have details after an empty line. */
function textOf({ author, text }: ItemComment) {
  if (author.kind !== "system") return text;
  const [first = "", ...details] = text.split("\n\n");
  return [fromSource("agent", first), ...details].join("\n\n");
}

function ItemDetails(props: {
  board: Board;
  item: WorkItem;
  busy: boolean;
  unsaved: Unsaved;
  onChange: (change: BoardChange) => Promise<boolean>;
  onShow: (item: number) => void;
  onDelete: () => Promise<void>;
}) {
  const t = useTexts();
  const { board, item, busy, unsaved, onChange, onShow, onDelete } = props;
  const [comment, setComment] = useState("");
  const [sending, setSending] = useState(false);
  // The form and the comment are separate, but closing the drawer would lose either.
  const form = useRef(false);
  const text = useRef(false);
  const note = (part: Unsaved, on: boolean) => {
    part.current = on;
    unsaved.current = form.current || text.current;
  };
  const formUnsaved: Unsaved = {
    get current() {
      return form.current;
    },
    set current(on) {
      note(form, on);
    },
  };

  const parent = board.items.find(({ id }) => id === item.parent);
  const parts = board.items.filter((other) => other.parent === item.id);
  const state = stateOf(board, item, busy);
  const canGiveBack = item.blocked || item.lane === "review" || item.lane === "done";
  const firstReady = board.items.find(({ lane }) => lane === "ready")?.id ?? null;

  /** `again`: the team goes on with it, before everything else that is ready. */
  const send = async (again: boolean) => {
    setSending(true);
    if (await onChange({ kind: "comment", item: item.id, text: comment })) {
      setComment("");
      note(text, false);
      if (again) await onChange({ kind: "move", item: item.id, lane: "ready", before: firstReady });
    }
    setSending(false);
  };

  return (
    <div className="boards-item">
      {item.blocked && (
        <Notice kind="warn" title={t("boards:item.blocked")}>
          {t("boards:item.blockedHint")}
        </Notice>
      )}
      <div className="row boards-place">
        <label className="row">
          {t("boards:item.lane")}
          <Select
            value={item.lane}
            onChange={({ target }) =>
              void onChange({ kind: "move", item: item.id, lane: target.value as Lane, before: null })
            }
          >
            {LANES.map((lane) => (
              <option key={lane} value={lane}>
                {t(`boards:lane.${lane}`)}
              </option>
            ))}
          </Select>
        </label>
        {state && !item.blocked && <Badge tone={state.tone}>{state.label}</Badge>}
        {item.lane === "review" && (
          <Button
            small
            variant="primary"
            onClick={() => void onChange({ kind: "move", item: item.id, lane: "done", before: null })}
          >
            {t("boards:item.accept")}
          </Button>
        )}
      </div>
      <ItemForm
        item={item}
        submit={t("save")}
        unsaved={formUnsaved}
        onSubmit={(draft) => onChange({ kind: "edit", item: item.id, draft })}
      />
      {(parent || parts.length > 0) && (
        <section>
          <h3>{parts.length > 0 ? t("boards:item.plan") : t("boards:item.belongsTo")}</h3>
          <ul className="boards-parts">
            {(parts.length > 0 ? parts : [parent!]).map((other) => (
              <li key={other.id}>
                <Button small variant="ghost" onClick={() => onShow(other.id)}>
                  #{other.id} {visible(other.title)}
                </Button>
                <span className="origin">{t(`boards:lane.${other.lane}`)}</span>
              </li>
            ))}
          </ul>
        </section>
      )}
      <section>
        <h3>{t("boards:item.history")}</h3>
        {item.comments.length === 0 ? (
          <p className="origin">{t("boards:item.noComments")}</p>
        ) : (
          <CommentList aria-label={t("boards:item.history")}>
            {item.comments.map((entry, index) => {
              const { author, time } = entry;
              const at = new Date(time * 1000);
              return (
                <Comment
                  key={index}
                  author={authorName(author)}
                  tone={author.kind === "user" ? "own" : author.kind === "system" ? "system" : undefined}
                  time={formatDate(at, { dateStyle: "short", timeStyle: "short" })}
                  dateTime={at.toISOString()}
                >
                  <Markdown text={textOf(entry)} />
                </Comment>
              );
            })}
          </CommentList>
        )}
        <Field label={t("boards:item.comment")} hint={canGiveBack ? t("boards:item.giveBackHint") : t("boards:item.commentHint")}>
          {(control) => (
            <Textarea
              {...control}
              rows={3}
              value={comment}
              onChange={({ target }) => {
                note(text, target.value.trim() !== "");
                setComment(target.value);
              }}
            />
          )}
        </Field>
        <div className="row">
          {canGiveBack && (
            <Button small variant="primary" disabled={sending || comment.trim() === ""} onClick={() => void send(true)}>
              {t("boards:item.giveBack")}
            </Button>
          )}
          <Button small disabled={sending || comment.trim() === ""} onClick={() => void send(false)}>
            {t("boards:item.send")}
          </Button>
        </div>
      </section>
      <section className="boards-section">
        <Button small variant="danger" onClick={() => void onDelete()}>
          {t("boards:item.delete")}
        </Button>
      </section>
    </div>
  );
}
