import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import * as api from "./api";
import { App } from "./App";
import { teamsOf } from "./boards";
import { startWith } from "./testing";

vi.mock("./api", async (original) => {
  const real = await original<typeof api>();
  const mocked = Object.entries(real).map(([name, value]) => [
    name,
    typeof value === "function" ? vi.fn(async () => undefined) : value,
  ]);
  return Object.fromEntries(mocked);
});

const user = userEvent.setup();
const ANY = expect.any(String);
const go = async (name: string | RegExp) => user.click(await screen.findByRole("button", { name }));
const lane = (name: string) => within(screen.getByRole("region", { name }));

const config = {
  team: { lead: { prompt: "x" }, agents: { coder: { prompt: "y" } } },
  teams: { web: { lead: { prompt: "x" }, agents: { coder: { prompt: "y" } } } },
};
const worktree: api.Worktree = {
  path: "/w/shop/web",
  folder: "/w/shop/web",
  title: "Web",
  description: null,
  branch: "persuader/web",
};
const item = (id: number, more: Partial<api.WorkItem> = {}): api.WorkItem => ({
  id,
  kind: "task",
  title: `Item ${id}`,
  description: "",
  lane: "ready",
  parent: null,
  author: { kind: "user" },
  blocked: false,
  comments: [],
  ...more,
});

/** Stands in for the Rust side, which has the rules and its own tests. */
let board: api.Board;
let agent: { task: string; report: (...events: api.AgentEvent[]) => void };

function set(change: Partial<api.Board>) {
  const next = { ...board, ...change, revision: board.revision + 1 };
  board = { ...next, hasWork: next.active && next.items.some(({ lane }) => lane === "ready") };
  return board;
}
const move = (id: number, lane: api.Lane, more: Partial<api.WorkItem> = {}) =>
  set({ items: board.items.map((item) => (item.id === id ? { ...item, lane, ...more } : item)) });

const ended: api.AgentEvent = { type: "turnEnded", stopReason: "end_turn", error: null };
const prompts = () => vi.mocked(api.sendPrompt).mock.calls.map(([, text]) => text);

beforeEach(() => {
  vi.clearAllMocks();
  startWith({ project: "/shop" });
  board = {
    id: "web",
    name: "Web",
    team: "web",
    active: true,
    problem: null,
    separate: true,
    worktree: null,
    revision: 1,
    items: [],
    hasWork: false,
    waiting: [],
  };
  vi.mocked(api.guardClose).mockResolvedValue(() => {});
  vi.mocked(api.listExtensions).mockResolvedValue({ installed: [], problems: [], catalog: [] });
  vi.mocked(api.listWorktrees).mockResolvedValue({ worktrees: [], problem: null });
  vi.mocked(api.listSessions).mockResolvedValue([]);
  vi.mocked(api.worktreeState).mockResolvedValue({
    branch: worktree.branch,
    target: "main",
    commits: 0,
    looseCommits: 0,
    files: [],
    fileCount: 0,
    ignored: [],
    ignoredCount: 0,
    token: "t",
  });
  vi.mocked(api.loadConfig).mockResolvedValue({
    layers: [{ id: "project", path: "/shop/c.json", exists: true, values: config, error: null }],
    repository: null,
    environment: [],
  });
  vi.mocked(api.listBoards).mockImplementation(async () => ({ boards: [board], problems: [] }));
  vi.mocked(api.boardWorktree).mockImplementation(async () => {
    if (board.worktree === null) set({ worktree: worktree.path });
    return worktree;
  });
  vi.mocked(api.changeBoard).mockImplementation(async (_, __, change) => {
    if (change.kind === "add") {
      return set({ items: [...board.items, item(board.items.length + 1, { ...change.draft, lane: change.lane })] });
    }
    if (change.kind === "move") return move(change.item, change.lane, { blocked: false });
    if (change.kind === "activate") return set({ active: change.on, problem: change.problem ?? null });
    if (change.kind === "comment") {
      const comment: api.ItemComment = { author: { kind: "user" }, text: change.text, time: 0 };
      return set({
        items: board.items.map((item) =>
          item.id === change.item ? { ...item, comments: [...item.comments, comment] } : item,
        ),
      });
    }
    return set({});
  });
  vi.mocked(api.startAgent).mockImplementation(async (task, _, __, onEvent) => {
    agent = { task, report: (...events) => act(() => events.forEach(onEvent)) };
    return {
      version: "0.9.3",
      files: false,
      undo: false,
      memory: false,
      docs: false,
      team: false,
      sessions: false,
      sessionId: "s",
      model: null,
      options: [],
      modes: { currentModeId: "code", availableModes: [] },
    };
  });
});
afterEach(cleanup);

async function open() {
  render(<App />);
  await go("Boards");
  await screen.findByRole("region", { name: "Backlog" });
}

test("the user writes an item, and the team takes it once it is ready", async () => {
  await open();
  await go("New item");
  await user.type(screen.getByLabelText("Title"), "Export orders");
  await user.click(screen.getByRole("button", { name: "Add to backlog" }));
  expect(api.changeBoard).toHaveBeenLastCalledWith("/shop", "web", {
    kind: "add",
    lane: "backlog",
    draft: { kind: "user_story", title: "Export orders", description: "" },
  });
  // Nobody works on what is only in the backlog.
  const card = await lane("Backlog").findByRole("button", { name: "Export orders" });
  expect(api.startAgent).not.toHaveBeenCalled();

  card.focus();
  await user.keyboard("{Alt>}{ArrowRight}{/Alt}");
  expect(api.changeBoard).toHaveBeenLastCalledWith("/shop", "web", {
    kind: "move",
    item: 1,
    lane: "ready",
    before: null,
  });
  await waitFor(() => expect(prompts()).toEqual(["/board next"]));
  expect(api.startAgent).toHaveBeenCalledTimes(1);
  expect(api.startAgent).toHaveBeenLastCalledWith(ANY, worktree.folder, null, expect.anything(), "web");
  expect(screen.getAllByText("Working").length).toBeGreaterThan(0);
});

test("every item is a turn of its own, until nothing is ready", async () => {
  set({ items: [item(1), item(2)] });
  await open();
  await waitFor(() => expect(prompts()).toHaveLength(1));
  move(1, "review");
  agent.report(ended);
  await waitFor(() => expect(prompts()).toHaveLength(2));
  // The same agent goes on, although the team got its worktree meanwhile.
  expect(api.startAgent).toHaveBeenCalledTimes(1);
  move(2, "review");
  agent.report(ended);
  await lane("Review").findByRole("button", { name: "Item 2" }, { timeout: 4000 });
  expect(prompts()).toHaveLength(2);
  expect(screen.getByText("Waits for work")).toBeTruthy();
});

test("a turn that changed nothing is not repeated", async () => {
  set({ worktree: worktree.path, items: [item(1)] });
  await open();
  await waitFor(() => expect(prompts()).toHaveLength(1));
  const reads = vi.mocked(api.listBoards).mock.calls.length;
  agent.report(ended);
  await waitFor(() => expect(vi.mocked(api.listBoards).mock.calls.length).toBeGreaterThan(reads));
  await new Promise((resolve) => setTimeout(resolve, 100));
  expect(prompts()).toHaveLength(1);
});

test("who stops the agent stops the team, and a failed start pauses the board", async () => {
  set({ items: [item(1)] });
  await open();
  await waitFor(() => expect(prompts()).toHaveLength(1));
  await go("Team chat");
  await go("Stop agent");
  expect(api.changeBoard).toHaveBeenLastCalledWith("/shop", "web", { kind: "activate", on: false, problem: undefined });
  await waitFor(() => expect(api.stopAgent).toHaveBeenCalled());

  vi.mocked(api.startAgent).mockRejectedValue({ message: "no such model", log: [] });
  await go("Boards");
  expect(screen.getByText("Paused")).toBeTruthy();
  await go("Start team");
  expect(await screen.findByText("no such model")).toBeTruthy();
  expect(api.changeBoard).toHaveBeenLastCalledWith("/shop", "web", {
    kind: "activate",
    on: false,
    problem: "no such model",
  });
  expect(prompts()).toHaveLength(1);
});

test("shows what the team did and gives a blocked item back with an answer", async () => {
  set({
    active: false,
    items: [
      item(1, {
        kind: "epic",
        lane: "in_progress",
        blocked: true,
        comments: [
          { author: { kind: "agent", name: "boss" }, text: "Which **format**? <b>raw</b> ![x](http://e/x.png)", time: 0 },
        ],
      }),
      item(2, { parent: 1, lane: "review", author: { kind: "agent", name: "boss" } }),
    ],
  });
  await open();
  const card = lane("Work in Progress");
  expect(card.getByText("Needs you")).toBeTruthy();
  expect(card.getByText("1 of 1 part finished")).toBeTruthy();
  await user.click(card.getByRole("button", { name: "Item 1" }));
  const drawer = within(screen.getByRole("dialog", { name: "Item 1" }));
  expect(drawer.getByText("format").tagName).toBe("STRONG");
  expect(document.querySelector(".g-comments img, .g-comments b")).toBeNull();
  await user.type(drawer.getByLabelText("Your comment"), "CSV");
  await user.click(drawer.getByRole("button", { name: "Comment and give back" }));
  expect(api.changeBoard).toHaveBeenCalledWith("/shop", "web", { kind: "comment", item: 1, text: "CSV" });
  expect(api.changeBoard).toHaveBeenLastCalledWith("/shop", "web", { kind: "move", item: 1, lane: "ready", before: null });
  // The part of the plan is one click away.
  await user.click(drawer.getByRole("button", { name: "#2 Item 2" }));
  expect(screen.getByRole("dialog", { name: "Item 2" })).toBeTruthy();
  await go("Accept");
  expect(api.changeBoard).toHaveBeenLastCalledWith("/shop", "web", { kind: "move", item: 2, lane: "done", before: null });
});

test("a new board gets a team and a worktree if the project can have one", async () => {
  vi.mocked(api.listBoards).mockResolvedValue({ boards: [], problems: [] });
  vi.mocked(api.listWorktrees).mockResolvedValue({ worktrees: [], problem: "This is no Git repository." });
  vi.mocked(api.createBoard).mockImplementation(async () => {
    vi.mocked(api.listBoards).mockResolvedValue({ boards: [board], problems: [] });
    return board;
  });
  render(<App />);
  await go("Boards");
  await go("New board");
  await screen.findByText("This is no Git repository.");
  await user.type(screen.getByLabelText("Name"), "Web");
  await user.selectOptions(screen.getByLabelText("Team"), "web");
  await go("Create board");
  expect(api.createBoard).toHaveBeenCalledWith("/shop", "Web", "web", false);
  expect(await screen.findByRole("region", { name: "Ready" })).toBeTruthy();
});

test("the worktree of a board is no task of its own", async () => {
  set({ worktree: worktree.path });
  vi.mocked(api.listWorktrees).mockResolvedValue({ worktrees: [worktree], problem: null });
  render(<App />);
  const tasks = within(await screen.findByRole("navigation", { name: "Tasks" }));
  expect(await tasks.findByRole("button", { name: /Web.*Kanban board · persuader\/web/ })).toBeTruthy();
  expect(tasks.getAllByText("Web")).toHaveLength(1);
});

test("the teams of a config come from all its files", () => {
  const layer = (values: api.Layer["values"]): api.Layer => ({ id: "user", path: "", exists: true, values, error: null });
  const names = (...values: api.Layer["values"][]) =>
    teamsOf({ layers: values.map(layer), repository: null, environment: [] });
  expect(names(config)).toEqual(["default", "web"]);
  expect(names({ team: { enabled: false } }, { teams: { api: {} } })).toEqual(["api"]);
});
