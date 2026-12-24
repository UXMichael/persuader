// What surrounds the conversation: steps, comments on changes, terminal and the usage page.
import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useEffect, useImperativeHandle, type Ref } from "react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import * as api from "./api";
import { App } from "./App";
import { startWith } from "./testing";

vi.mock("./api");

/** Stands in for the terminal emulator, which needs a layout. */
const terminal = vi.hoisted(() => ({
  written: [] as string[],
  input: (_text: string) => {},
  resize: (_size: { rows: number; cols: number }) => {},
}));
vi.mock("@uxmichael/glut/terminal", () => ({
  Terminal: function Terminal(props: {
    ref: Ref<unknown>;
    onInput: (text: string) => void;
    onResize: (size: { rows: number; cols: number }) => void;
  }) {
    useImperativeHandle(props.ref, () => ({
      write: (text: string, done?: () => void) => {
        terminal.written.push(text);
        done?.();
      },
      reset: () => (terminal.written = []),
      focus: () => {},
    }));
    terminal.input = props.onInput;
    terminal.resize = props.onResize;
    useEffect(() => terminal.resize({ rows: 10, cols: 80 }), []);
    return <div>screen</div>;
  },
}));

const user = userEvent.setup();
const go = (name: string | RegExp) => user.click(screen.getByRole("button", { name }));
let report: (...events: api.AgentEvent[]) => void;
let shells: ((event: api.TerminalEvent) => void)[];

const usage = (changes: Partial<api.Usage> = {}): api.Usage => ({
  requests: 0,
  promptTokens: 0,
  completionTokens: 0,
  cachedTokens: 0,
  cost: null,
  unpriced: 0,
  estimated: 0,
  ...changes,
});
const spent = usage({ requests: 3, promptTokens: 1200, completionTokens: 300, cost: 0.5, unpriced: 1 });
const overview: api.UsageOverview = {
  total: spent,
  slots: [
    { start: "2026-12-22", usage: usage() },
    { start: "2026-12-23", usage: spent },
  ],
  models: [{ name: "openai/gpt-x", usage: spent }],
  projects: [{ name: "/w/shop", usage: spent }],
  damaged: 0,
};

beforeEach(() => {
  vi.resetAllMocks();
  terminal.written = [];
  shells = [];
  vi.mocked(api.guardClose).mockResolvedValue(() => {});
  vi.mocked(api.stopAgents).mockResolvedValue();
  vi.mocked(api.stopAgent).mockResolvedValue();
  vi.mocked(api.sendPrompt).mockResolvedValue();
  vi.mocked(api.listSessions).mockResolvedValue([]);
  vi.mocked(api.listWorktrees).mockResolvedValue({ problem: null, worktrees: [] });
  vi.mocked(api.usageOverview).mockResolvedValue(overview);
  vi.mocked(api.writeTerminal).mockResolvedValue();
  vi.mocked(api.resizeTerminal).mockResolvedValue();
  vi.mocked(api.acknowledgeTerminal).mockResolvedValue();
  vi.mocked(api.closeTerminal).mockResolvedValue();
  vi.mocked(api.openTerminal).mockImplementation(async (_task, _folder, _size, onEvent) =>
    shells.push((event) => act(() => onEvent(event))),
  );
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
  vi.mocked(api.startAgent).mockImplementation(async (_task, _folder, _session, onEvent) => {
    report = (...events) => act(() => events.forEach(onEvent));
    return {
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
  });
});
afterEach(cleanup);

async function open() {
  startWith({ project: "/w/shop", openProjects: ["/w/shop"] });
  render(<App />);
  await screen.findByRole("button", { name: "Start agent" });
}
async function start() {
  await open();
  await go("Start agent");
  await screen.findByRole("button", { name: "Stop agent" });
}

const plan = (...entries: api.Todo[]): api.AgentEvent => ({
  type: "update",
  update: { sessionUpdate: "plan", entries },
});

test("shows the steps of the task until the agent clears them", async () => {
  await start();
  report(
    plan({ content: "Read the export", status: "completed" }, { content: "Fix it", status: "in_progress" }),
  );
  expect(screen.getByText("1 of 2 done")).toBeTruthy();
  const step = () => screen.queryAllByRole("listitem").find((item) => item.textContent!.includes("Fix it"));
  expect(step()!.getAttribute("aria-current")).toBe("step");
  report(plan());
  expect(step()).toBeUndefined();
});

test("says that the agent stopped with open steps and lets it go on", async () => {
  const send = vi.spyOn(api, "sendPrompt").mockResolvedValue();
  await start();
  const stopped = () => screen.queryByText(/The agent has stopped with/);
  report(plan({ content: "Read", status: "completed" }, { content: "Fix it", status: "in_progress" }));
  expect(stopped()!.textContent).toBe("The agent has stopped with 1 step open.");
  await go("Continue");
  expect(send.mock.calls[0]![1]).toBe("Continue with the open steps.");
  // It works again.
  expect(stopped()).toBeNull();
  report({ type: "turnEnded", stopReason: "end_turn", error: null } as api.AgentEvent);
  expect(stopped()).toBeTruthy();
  report(plan({ content: "Read", status: "completed" }, { content: "Fix it", status: "completed" }));
  expect(stopped()).toBeNull();
});

const change: api.AgentEvent = {
  type: "update",
  update: {
    sessionUpdate: "tool_call",
    toolCallId: "1",
    title: "Edit a.ts",
    kind: "edit",
    status: "completed",
    content: [{ type: "diff", path: "/w/shop/a.ts", oldText: "one\ntwo\n", newText: "one\n2\n" }],
  } as api.SessionUpdate,
};

async function comment(text: string) {
  // Updates of the conversation are drawn together with the next frame.
  await user.click(await screen.findByRole("button", { name: "Comment on line 2" }));
  await user.type(screen.getByRole("textbox", { name: "Comment" }), text);
  await go("Add comment");
}

test("comments on a change go to the agent with the next message", async () => {
  vi.mocked(api.reviewMessage).mockResolvedValue("worded");
  await start();
  report(change);
  const send = () => screen.getByRole<HTMLButtonElement>("button", { name: "Send" });
  expect(send().disabled).toBe(true);
  await comment("Use a constant");
  const waiting = () => screen.queryByRole("region", { name: "Comments on changes" });
  expect(within(waiting()!).getByText("a.ts, line 2")).toBeTruthy();

  // A command goes alone, the comments wait.
  await user.type(screen.getByRole("textbox", { name: "Message" }), "/tokens");
  await user.click(send());
  expect(api.reviewMessage).not.toHaveBeenCalled();
  expect(vi.mocked(api.sendPrompt).mock.lastCall![1]).toBe("/tokens");
  report({ type: "turnEnded", stopReason: "end_turn", error: null });

  await user.click(send());
  expect(api.reviewMessage).toHaveBeenCalledWith(
    "/w/shop",
    [{ path: "/w/shop/a.ts", line: 2, removed: false, code: "2", text: "Use a constant" }],
    "",
  );
  await waitFor(() => expect(vi.mocked(api.sendPrompt).mock.lastCall![1]).toBe("worded"));
  expect(waiting()).toBeNull();
});

test("a comment can be taken back", async () => {
  await start();
  report(change);
  await comment("Never mind");
  await go("Remove comment on a.ts, line 2");
  expect(screen.queryByText("Never mind")).toBeNull();
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Send" }).disabled).toBe(true);
});

test("the terminal runs in the task's folder, also while hidden, without an agent", async () => {
  await open();
  expect(api.openTerminal).not.toHaveBeenCalled();
  await go("Terminal");
  expect(vi.mocked(api.openTerminal).mock.lastCall!.slice(1, 3)).toEqual(["/w/shop", { rows: 10, cols: 80 }]);
  const task = vi.mocked(api.openTerminal).mock.lastCall![0];

  shells[0]!({ type: "output", text: "$ ", bytes: 2 });
  await waitFor(() => expect(api.acknowledgeTerminal).toHaveBeenCalledWith(task, 1, 2));
  terminal.input("ls\r");
  await waitFor(() => expect(api.writeTerminal).toHaveBeenCalledWith(task, 1, "ls\r"));
  terminal.resize({ rows: 20, cols: 80 });
  await waitFor(() => expect(api.resizeTerminal).toHaveBeenCalledWith(task, 1, { rows: 20, cols: 80 }));

  await go("Hide");
  await go("Terminal");
  expect(api.openTerminal).toHaveBeenCalledTimes(1);
  expect(api.closeTerminal).not.toHaveBeenCalled();
  await go("Close");
  expect(api.closeTerminal).toHaveBeenCalledWith(task);
});

test("an ended shell can be started again", async () => {
  await open();
  await go("Terminal");
  await act(async () => {});
  shells[0]!({ type: "exited", code: 3 });
  expect(terminal.written.join("")).toContain("exit code 3");
  await go("Start again");
  expect(api.openTerminal).toHaveBeenCalledTimes(2);
  expect(screen.queryByRole("button", { name: "Start again" })).toBeNull();
});

test("says why no shell could be started", async () => {
  vi.mocked(api.openTerminal).mockRejectedValue("no shell found");
  await open();
  await go("Terminal");
  await screen.findByRole("button", { name: "Start again" });
  expect(terminal.written.join("")).toContain("no shell found");
});

test("shows the usage by model and project, without a project open", async () => {
  startWith({ project: null, openProjects: [] });
  render(<App />);
  await user.click(await screen.findByText("Usage"));
  const models = within(await screen.findByRole("table", { name: "Models" }));
  expect(models.getByText("openai/gpt-x")).toBeTruthy();
  expect(models.getByText("at least $0.50")).toBeTruthy();
  expect(screen.getByText("1 request without a known price")).toBeTruthy();
  expect(api.usageOverview).toHaveBeenLastCalledWith("month", null);

  await user.selectOptions(screen.getByRole("combobox", { name: "Project" }), "/w/shop");
  await waitFor(() => expect(api.usageOverview).toHaveBeenLastCalledWith("month", "/w/shop"));
  await user.click(screen.getByText("12 months"));
  await waitFor(() => expect(api.usageOverview).toHaveBeenLastCalledWith("year", "/w/shop"));
  expect(await screen.findByText("Costs by month")).toBeTruthy();
});

test("the usage shows tokens first when nothing has a price", async () => {
  const free = usage({ requests: 1, promptTokens: 10, completionTokens: 5, unpriced: 1 });
  vi.mocked(api.usageOverview).mockResolvedValue({ ...overview, total: free });
  startWith({ project: null, openProjects: [] });
  render(<App />);
  await user.click(await screen.findByText("Usage"));
  expect(await screen.findByText("Tokens by day")).toBeTruthy();
});
