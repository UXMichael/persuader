import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import * as api from "./api";
import { App } from "./App";
import { folderName, removal } from "./tasks";
import { startWith } from "./testing";

vi.mock("./api");

const user = userEvent.setup();
const go = (name: string | RegExp) => user.click(screen.getByRole("button", { name }));
const tasks = () => within(screen.getByRole("navigation", { name: "Tasks" }));
const log = () => within(screen.getByRole("log"));

const worktree: api.Worktree = {
  path: "/w/shop/fix-export",
  folder: "/w/shop/fix-export",
  title: "Fix export",
  description: "Fix export\n\nIt does nothing in Safari.",
  branch: "persuader/fix-export",
};
const clean: api.WorktreeState = {
  branch: worktree.branch,
  target: "main",
  commits: 0,
  looseCommits: 0,
  files: [],
  fileCount: 0,
  ignored: [],
  ignoredCount: 0,
  token: "t1",
};
const info: api.AgentInfo = {
  version: "0.9.2",
  files: false,
  undo: false,
  memory: false,
  docs: false,
  team: false,
  sessions: false,
  sessionId: "s",
  model: null,
  options: [],
  modes: { currentModeId: "code", availableModes: [{ id: "code", name: "Code" }] },
};

/** By folder: the id of the task that started an agent there last, and its events. */
let agents: Record<string, { task: string; report: (...events: api.AgentEvent[]) => void }>;

beforeEach(() => {
  vi.resetAllMocks();
  agents = {};
  vi.mocked(api.guardClose).mockResolvedValue(() => {});
  vi.mocked(api.stopAgents).mockResolvedValue();
  vi.mocked(api.stopAgent).mockResolvedValue();
  vi.mocked(api.sendPrompt).mockResolvedValue();
  vi.mocked(api.listSessions).mockResolvedValue([]);
  vi.mocked(api.listWorktrees).mockResolvedValue({ problem: null, worktrees: [] });
  vi.mocked(api.worktreeState).mockResolvedValue(clean);
  vi.mocked(api.removeWorktree).mockResolvedValue(null);
  vi.mocked(api.loadConfig).mockImplementation(async (folder) => ({
    layers: [
      { id: "user", path: "/user.json", exists: true, values: {}, error: null },
      ...(folder
        ? [{ id: "project" as const, path: `${folder}/c.json`, exists: true, values: {}, error: null }]
        : []),
    ],
    repository: folder,
    environment: [],
  }));
  vi.mocked(api.startAgent).mockImplementation(async (task, folder, session, onEvent) => {
    agents[folder] = { task, report: (...events) => act(() => events.forEach(onEvent)) };
    return { ...info, sessionId: session ?? `new-${task}` };
  });
});
afterEach(cleanup);

async function open(...projects: string[]) {
  startWith({ project: projects[0]!, openProjects: projects });
  render(<App />);
  await screen.findByRole("button", { name: "Start agent" });
}

const send = (text: string) =>
  user.type(screen.getByRole("textbox", { name: "Message" }), `${text}{Enter}`);
const say = (text: string): api.AgentEvent => ({
  type: "update",
  update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } },
});
const ended: api.AgentEvent = { type: "turnEnded", stopReason: "end_turn", error: null };
const question: api.AgentEvent = {
  type: "permission",
  id: 7,
  title: "Run tests",
  input: null,
  options: [{ optionId: "allow_once", name: "Allow", kind: "allow_once" }],
};

test("agents of two projects work at the same time and keep their chats apart", async () => {
  await open("/shop", "/site");
  await go("Start agent");
  await send("Fix the shop");
  expect(tasks().getByRole("button", { name: "Fix the shop Working" })).toBeTruthy();

  await go("New chat Stopped");
  expect(api.loadConfig).toHaveBeenLastCalledWith("/site");
  expect(api.changeSettings).toHaveBeenLastCalledWith({ kind: "openProject", path: "/site" });
  await go("Start agent");
  await send("Fix the site");
  expect(agents["/shop"]!.task).not.toBe(agents["/site"]!.task);
  expect(api.sendPrompt).toHaveBeenLastCalledWith(agents["/site"]!.task, "Fix the site");
  expect(api.stopAgent).not.toHaveBeenCalled();

  // The one in the background asks, and is answered there.
  agents["/shop"]!.report(question);
  expect(screen.queryByRole("region", { name: "Approval needed" })).toBeNull();
  await go("Fix the shop Needs a decision");
  expect(await screen.findByRole("region", { name: "Approval needed" })).toBeTruthy();
  agents["/site"]!.report(say("All done"), ended);
  expect(log().queryByText("All done")).toBeNull();
  await go("Fix the site Done");
  expect(log().getByText("All done")).toBeTruthy();
  expect(tasks().getByRole("button", { name: "Fix the site Ready" })).toBeTruthy();
});

test("tokens, costs and context belong to the task they were used in", async () => {
  const report = (folder: string, promptTokens: number, cost: number, used: number) => {
    const usage = { requests: 1, promptTokens, completionTokens: 5, cachedTokens: 0, cost, unpriced: 0, estimated: 0 };
    agents[folder]!.report(
      { type: "update", update: { sessionUpdate: "usage_update", used, size: 1000 } },
      {
        type: "update",
        update: { sessionUpdate: "session_info_update", _meta: { persuader: { usage: { answer: usage, session: usage } } } },
      },
      ended,
    );
  };
  await open("/shop", "/site");
  await go("Start agent");
  await send("Fix the shop");
  await go("New chat Stopped");
  await go("Start agent");
  await send("Fix the site");
  // Both answers end while only the second task is shown.
  report("/shop", 100, 1, 100);
  report("/site", 200, 2, 500);
  const meters = document.querySelectorAll(".g-meter__label");
  expect(new Set([...meters].map((label) => label.id)).size).toBe(2);
  // Hidden tasks stay in the page, so look at the visible one only.
  const visible = () => {
    const meter = screen.getByRole("meter", { name: "Context" });
    return [meter.getAttribute("aria-valuetext"), meter.closest(".session-usage")!.textContent];
  };
  expect(visible()[0]).toBe("50% of 1K");
  expect(visible()[1]).toContain("Session: 200 tokens in, 5 out · $2.00");
  await go("Fix the shop Done");
  expect(visible()[0]).toBe("10% of 1K");
  expect(visible()[1]).toContain("Session: 100 tokens in, 5 out · $1.00");
});

test("a question of another task can be reached from the settings", async () => {
  await open("/shop", "/site");
  await go("Start agent");
  await send("Hello");
  await go("New chat Stopped");
  await go("Settings");
  agents["/shop"]!.report(question);
  await go("Review tool call in another task");
  expect(await screen.findByRole("region", { name: "Approval needed" })).toBeTruthy();
});

test("a new task gets a worktree and its agent starts there", async () => {
  await open("/shop");
  await go("New task in shop");
  const create = () => screen.getByRole<HTMLButtonElement>("button", { name: "Create and start" });
  expect(create().disabled).toBe(true);
  await user.type(screen.getByRole("textbox", { name: "What should the agent do?" }), "It does nothing in Safari.");
  await user.type(screen.getByRole("textbox", { name: "Name (optional)" }), "Fix export");
  vi.mocked(api.createWorktree).mockRejectedValueOnce("the repository has no commit yet");
  await user.click(create());
  expect(await screen.findByText("the repository has no commit yet")).toBeTruthy();
  vi.mocked(api.createWorktree).mockResolvedValue(worktree);
  await user.click(create());
  expect(api.createWorktree).toHaveBeenLastCalledWith("/shop", "Fix export", "It does nothing in Safari.");
  await screen.findByText("running");
  expect(api.startAgent).toHaveBeenCalledTimes(1);
  expect(api.startAgent).toHaveBeenLastCalledWith(
    expect.any(String),
    worktree.folder,
    null,
    expect.anything(),
    null,
  );
  expect(await tasks().findByRole("button", { name: "Fix export Working persuader/fix-export" })).toBeTruthy();
  // The description is the first message, once.
  expect(api.sendPrompt).toHaveBeenCalledTimes(1);
  expect(api.sendPrompt).toHaveBeenCalledWith(agents[worktree.folder]!.task, "It does nothing in Safari.");
  expect(log().getByText("It does nothing in Safari.")).toBeTruthy();
});

test("a task that has not started can be started later, also after a failure", async () => {
  await openWorktree(clean);
  expect(log().getByText(/It does nothing in Safari/)).toBeTruthy();
  expect(api.startAgent).not.toHaveBeenCalled();
  vi.mocked(api.startAgent).mockRejectedValueOnce({ message: "no persuader found", log: [] });
  await go("Start implementation");
  expect(await screen.findByText("no persuader found")).toBeTruthy();
  expect(api.sendPrompt).not.toHaveBeenCalled();
  await go("Start implementation");
  await waitFor(() => expect(api.sendPrompt).toHaveBeenCalledTimes(1));
  expect(api.sendPrompt).toHaveBeenCalledWith(agents[worktree.folder]!.task, worktree.description);
  expect(screen.queryByRole("button", { name: "Start implementation" })).toBeNull();
});

test("a worktree is deleted from the list of tasks, but not while its agent works", async () => {
  vi.mocked(api.listWorktrees).mockResolvedValue({ problem: null, worktrees: [worktree] });
  await open("/shop");
  await tasks().findByRole("button", { name: "Delete Fix export" });
  vi.mocked(api.confirmRemove).mockResolvedValueOnce(false);
  await go("Delete Fix export");
  await waitFor(() => expect(api.confirmRemove).toHaveBeenCalledTimes(1));
  // It came to the front and stays.
  expect(screen.getByRole("region", { name: "Worktree" })).toBeTruthy();
  expect(api.removeWorktree).not.toHaveBeenCalled();

  const button = () => screen.getByRole<HTMLButtonElement>("button", { name: "Delete Fix export" });
  await go("Start implementation");
  await waitFor(() => expect(button().disabled).toBe(true));
  agents[worktree.folder]!.report(ended);
  await waitFor(() => expect(button().disabled).toBe(false));
  vi.mocked(api.confirmRemove).mockResolvedValue(true);
  await user.click(button());
  await waitFor(() => expect(tasks().queryByRole("button", { name: /^Fix export/ })).toBeNull());
  expect(api.confirmRemove).toHaveBeenCalledTimes(2);
  expect(api.removeWorktree).toHaveBeenCalledTimes(1);
});

test("without Git a task works in the project folder and can be closed", async () => {
  vi.mocked(api.listWorktrees).mockResolvedValue({ problem: "not a git repository", worktrees: [] });
  await open("/shop");
  expect(tasks().queryByRole("button", { name: /^Close/ })).toBeNull();
  await go("New task in shop");
  await screen.findByText("not a git repository");
  const radio = screen.getByRole<HTMLInputElement>("radio", { name: "In a Git worktree of its own" });
  expect(radio.disabled).toBe(true);
  await go("Create and start");
  await screen.findByText("running");
  expect(tasks().getAllByRole("button", { name: /^New chat/ })).toHaveLength(2);

  await send("Second");
  vi.mocked(api.confirmStop).mockResolvedValueOnce(false).mockResolvedValueOnce(true);
  await go("Close Second");
  expect(tasks().getByRole("button", { name: /^Second/ })).toBeTruthy();
  await go("Close Second");
  await waitFor(() => expect(tasks().queryByRole("button", { name: /^Second/ })).toBeNull());
  expect(api.stopAgent).toHaveBeenCalledWith(agents["/shop"]!.task);
});

/** Opens the task that was there when the app started. */
async function openWorktree(state: api.WorktreeState) {
  vi.mocked(api.listWorktrees).mockResolvedValue({ problem: null, worktrees: [worktree] });
  vi.mocked(api.worktreeState).mockResolvedValue(state);
  await open("/shop");
  await user.click(await screen.findByRole("button", { name: /^Fix export/ }));
  await screen.findByRole("region", { name: "Worktree" });
}

test("a worktree is removed only after a question that names what is lost", async () => {
  const dirty = { ...clean, files: ["a.txt"], fileCount: 1, token: "t2" };
  await openWorktree(dirty);
  await screen.findByText(/1 file not committed/);
  vi.mocked(api.confirmRemove).mockResolvedValueOnce(false);
  await go("Delete task");
  expect(api.confirmRemove).toHaveBeenCalledWith("Fix export", expect.stringContaining("• a.txt"), true);
  expect(api.removeWorktree).not.toHaveBeenCalled();

  vi.mocked(api.confirmRemove).mockResolvedValue(true);
  vi.mocked(api.removeWorktree).mockRejectedValueOnce("the files have changed meanwhile");
  await go("Delete task");
  expect(await screen.findByText("the files have changed meanwhile")).toBeTruthy();
  expect(tasks().getByRole("button", { name: /^Fix export/ })).toBeTruthy();

  await go("Delete task");
  await waitFor(() => expect(tasks().queryByRole("button", { name: /^Fix export/ })).toBeNull());
  expect(api.removeWorktree).toHaveBeenLastCalledWith("/shop", worktree.path, "t2");
  expect(api.loadConfig).toHaveBeenLastCalledWith("/shop");
});

test("commits are merged once everything is committed", async () => {
  await openWorktree({ ...clean, commits: 2, files: ["a.txt"], fileCount: 1 });
  const merge = await screen.findByRole<HTMLButtonElement>("button", { name: "Merge into main" });
  await waitFor(() => expect(merge.title).toContain("Commit the changes first"));
  expect(merge.disabled).toBe(true);
  vi.mocked(api.worktreeState).mockResolvedValue({ ...clean, commits: 2 });
  act(() => void window.dispatchEvent(new Event("focus")));
  await waitFor(() => expect(merge.disabled).toBe(false));
  vi.mocked(api.mergeWorktree).mockResolvedValue(2);
  await user.click(merge);
  expect(await screen.findByText("Merged 2 commits into main.")).toBeTruthy();
});

test("a project is closed with its tasks, the next one comes to the front", async () => {
  await open("/shop", "/site");
  await go("Projects");
  await go("Close shop");
  await go("Chat");
  await waitFor(() => expect(tasks().queryByRole("region", { name: "shop" })).toBeNull());
  expect(api.changeSettings).toHaveBeenLastCalledWith({ kind: "closeProject", path: "/shop" });
  await go("Projects");
  await go("Close site");
  expect(await screen.findByText("No project open")).toBeTruthy();
});

test("a chat that is open in another task is shown there", async () => {
  vi.mocked(api.listSessions).mockResolvedValue([{ sessionId: "old", title: "Old chat" }]);
  vi.mocked(api.startAgent).mockImplementation(async (task, _folder, session) => ({
    ...info,
    sessions: true,
    sessionId: session ?? `new-${task}`,
  }));
  await open("/shop");
  await go("Start agent");
  await user.click(await screen.findByRole("tab", { name: /^Chats/ }));
  await go(/^Old chat/);
  await go("New task in shop");
  await user.click(screen.getByRole("radio", { name: "In the project folder" }));
  await go("Create and start");
  await user.click(await screen.findByRole("tab", { name: /^Chats/ }));
  await screen.findByText("Open in another task");
  const calls = vi.mocked(api.startAgent).mock.calls.length;
  await go(/^Old chat/);
  expect(vi.mocked(api.startAgent).mock.calls).toHaveLength(calls);
  expect(screen.queryByRole("button", { name: /^Old chat/ })).toBeNull();
});

test("the question before removing is complete", () => {
  const files = Array.from({ length: 20 }, (_, index) => `f${index}`);
  const { text, loses } = removal({ ...clean, commits: 3, files, fileCount: 40, ignoredCount: 1, ignored: [".env"] });
  expect(loses).toBe(true);
  expect(text).toContain("and 32 more");
  expect(text).toContain("The branch persuader/fix-export stays, with 3 commits");
  expect(text).toContain("• .env");
  expect(removal({ ...clean, branch: null, looseCommits: 1 }).loses).toBe(true);
  expect(removal(clean)).toEqual({ text: "Everything in the worktree is committed.", loses: false });
  expect(folderName("C:\\work\\shop\\")).toBe("shop");
});
