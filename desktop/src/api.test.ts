import { expect, test, vi } from "vitest";
import { closeTerminal, openTerminal } from "./api";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke, Channel: class {} }));

test("a terminal is opened and closed in the order of the calls", async () => {
  const running: { command: string; finish: () => void; fail: () => void }[] = [];
  invoke.mockImplementation(
    (command: string) =>
      new Promise<void>((finish, reject) =>
        running.push({ command, finish, fail: () => reject(new Error("no shell")) }),
      ),
  );
  const open = (task: string) => openTerminal(task, "/w", { rows: 10, cols: 80 }, () => {});
  const commands = () => running.map(({ command }) => command);

  // React mounts a component twice in development.
  const first = open("a");
  void closeTerminal("a");
  void open("a");
  await vi.waitFor(() => expect(commands()).toEqual(["open_terminal"]));
  // Other tasks do not wait.
  void open("b");
  await vi.waitFor(() => expect(running).toHaveLength(2));

  running[0]!.fail();
  await expect(first).rejects.toThrow("no shell");
  await vi.waitFor(() => expect(commands()[2]).toBe("close_terminal"));
  expect(running).toHaveLength(3);
  running[2]!.finish();
  await vi.waitFor(() => expect(commands()[3]).toBe("open_terminal"));
});
