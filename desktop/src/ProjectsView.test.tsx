import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import * as api from "./api";
import { App } from "./App";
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
const go = async (name: string | RegExp) => user.click(await screen.findByRole("button", { name }));
const project = async (name: string) => within(await screen.findByRole("listitem", { name }));

const board = (id: string, team: string | null, more: Partial<api.Board> = {}): api.Board => ({
  id,
  name: id,
  team,
  active: false,
  problem: null,
  separate: true,
  worktree: null,
  revision: 1,
  items: [],
  hasWork: false,
  waiting: [],
  ...more,
});
/** By project, instead of the files of the Rust side. */
let boards: Record<string, api.Board[]>;
/** The teams in the config of a project. */
const TEAMS: Record<string, string[]> = { "/w/shop": ["web"], "/w/api": ["server", "db"] };

beforeEach(() => {
  vi.clearAllMocks();
  startWith({ project: "/w/shop", projects: ["/w/shop", "/w/api"] });
  boards = { "/w/shop": [board("Web", "web")], "/w/api": [board("Server", "server")] };
  vi.mocked(api.guardClose).mockResolvedValue(() => {});
  vi.mocked(api.confirmStop).mockResolvedValue(true);
  vi.mocked(api.listExtensions).mockResolvedValue({ installed: [], problems: [], catalog: [] });
  vi.mocked(api.listWorktrees).mockResolvedValue({ worktrees: [], problem: null });
  vi.mocked(api.listSessions).mockResolvedValue([]);
  vi.mocked(api.loadConfig).mockImplementation(async (folder) => {
    const team = { lead: { prompt: "x" }, agents: { coder: { prompt: "y" } } };
    const teams = Object.fromEntries((TEAMS[folder ?? ""] ?? []).map((name) => [name, team]));
    return {
      layers: [{ id: "project", path: `${folder}/c.json`, exists: true, values: { teams }, error: null }],
      repository: null,
      environment: [],
    };
  });
  vi.mocked(api.listBoards).mockImplementation(async (path) => ({ boards: boards[path] ?? [], problems: [] }));
  vi.mocked(api.createBoard).mockImplementation(async (path, name, team, separate) => {
    const created = board(name, team, { separate });
    boards[path] = [...(boards[path] ?? []), created];
    return created;
  });
  vi.mocked(api.moveBoard).mockImplementation(async (from, id, to, team, separate) => {
    const old = boards[from]!.find((board) => board.id === id)!;
    boards[from] = boards[from]!.filter((board) => board !== old);
    const next = { ...old, team, separate, revision: old.revision + 1 };
    boards[to] = [...(boards[to] ?? []), next];
    return next;
  });
});
afterEach(cleanup);

async function open() {
  render(<App />);
  await go("Projects");
}

test("lists the projects with their boards; a board opens its project next to the other", async () => {
  await open();
  expect((await project("shop")).getByText("In front")).toBeTruthy();
  const closed = await project("api");
  expect(closed.getByText("Closed")).toBeTruthy();
  await user.click(await closed.findByRole("button", { name: "Server" }));
  expect(await screen.findByRole("button", { name: "Change project: api" })).toBeTruthy();
  // The project in front is still the same.
  expect(api.changeSettings).toHaveBeenLastCalledWith({ kind: "openProject", path: "/w/shop" });
  expect(document.querySelector(".project-path")!.textContent).toBe("/w/shop");
  await go("Projects");
  expect((await project("api")).getByText("Open")).toBeTruthy();
});

test("adds a project, and removing one only takes it off the list", async () => {
  await open();
  vi.mocked(api.chooseFolder).mockResolvedValue("/w/site");
  await go("Add project");
  expect((await project("site")).getByText("No board yet")).toBeTruthy();
  await go("Remove site");
  await waitFor(() => expect(screen.queryByRole("listitem", { name: "site" })).toBeNull());
  await go("Remove api");
  await waitFor(() => expect(screen.queryByRole("listitem", { name: "api" })).toBeNull());
  // The last one, too: the page works without a project.
  await go("Remove shop");
  expect(await screen.findByText(/^No project yet/)).toBeTruthy();
  expect(api.deleteBoard).not.toHaveBeenCalled();
});

test("a new board can belong to a project that is not open, with a team of that project", async () => {
  await open();
  await go("New board for api");
  await user.type(await screen.findByLabelText("Name"), "Data");
  expect(screen.getByLabelText<HTMLSelectElement>("Project").value).toBe("/w/api");
  const team = within(screen.getByRole("dialog")).getByLabelText<HTMLSelectElement>("Team");
  await waitFor(() => expect([...team.options].map(({ value }) => value)).toEqual(["", "server", "db"]));
  await user.selectOptions(team, "db");
  await go("Create board");
  expect(api.createBoard).toHaveBeenCalledWith("/w/api", "Data", "db", true);
  expect(await screen.findByRole("button", { name: "Change project: api" })).toBeTruthy();
});

test("a board moves to another project and gets a team of it", async () => {
  await open();
  await user.click(await (await project("shop")).findByRole("button", { name: "Web" }));
  await go("Change project: shop");
  await user.selectOptions(screen.getByLabelText("Project"), "/w/api");
  const drawer = within(screen.getByRole("dialog"));
  await waitFor(() => expect(drawer.getByLabelText<HTMLSelectElement>("Team").value).toBe("server"));
  await go("Move board");
  expect(api.moveBoard).toHaveBeenCalledWith("/w/shop", "Web", "/w/api", "server", true);
  expect(await screen.findByRole("button", { name: "Change project: api" })).toBeTruthy();
  await go("Projects");
  expect((await project("shop")).getByText("No board yet")).toBeTruthy();
});
