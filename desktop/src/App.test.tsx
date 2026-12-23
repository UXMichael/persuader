import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import * as api from "./api";
import { App } from "./App";
import type { JsonObject } from "./config";

vi.mock("./api", () => ({
  loadConfig: vi.fn(),
  saveConfig: vi.fn(),
  startAgent: vi.fn(),
  stopAgent: vi.fn(() => Promise.resolve()),
  onAgentExited: vi.fn(() => Promise.resolve(() => {})),
  chooseFolder: vi.fn(),
  confirmDiscard: vi.fn(),
  guardClose: vi.fn(() => Promise.resolve(() => {})),
}));

const layer = (id: api.LayerId, values: JsonObject): api.Layer => ({
  id,
  path: `/${id}.json`,
  exists: true,
  legacy: false,
  values,
  error: null,
});

const user = userEvent.setup();

beforeEach(() => {
  localStorage.clear();
  vi.clearAllMocks();
});
afterEach(cleanup);

/** Renders the app with these files; saving returns them unchanged. */
async function open(layers: api.Layer[], environment: string[] = []) {
  if (layers.length > 1) localStorage.setItem("persuader.project", "/project");
  vi.mocked(api.loadConfig).mockResolvedValue({ layers, environment });
  vi.mocked(api.saveConfig).mockResolvedValue({ layers, environment });
  render(<App />);
  await screen.findByRole("button", { name: "User config" });
}

const go = (name: string) => user.click(screen.getByRole("button", { name }));
const field = (path: string) =>
  within(document.querySelector<HTMLElement>(`[data-path="${path}"]`)!);

test("saves only the changed keys to the selected file", async () => {
  await open([layer("user", { llm: { model: "a", max_retries: 3 } }), layer("project", {})]);
  await go("Project config");
  await go("LLM client");
  const retries = field("llm.max_retries");
  expect(retries.getByText("from User config")).toBeTruthy();
  await user.type(retries.getByRole("textbox"), "5");
  await go("Save");
  expect(api.saveConfig).toHaveBeenCalledWith("/project", "project", [
    { kind: "set", path: ["llm"], value: { max_retries: 5 } },
  ]);
});

test("the model falls back to llm.model", async () => {
  await open([layer("user", { llm: { model: "openai/x" } })]);
  expect(field("model").getByText("from llm.model")).toBeTruthy();
  expect(field("model").getByRole<HTMLInputElement>("textbox").placeholder).toBe("openai/x");
});

test("a value can be reset to the inherited one", async () => {
  await open([layer("user", { stream: false })]);
  await go("Chat");
  await user.click(field("stream").getByRole("button", { name: "Reset stream" }));
  expect(field("stream").getByText("default")).toBeTruthy();
  await go("Save");
  expect(api.saveConfig).toHaveBeenCalledWith(null, "user", [{ kind: "remove", path: ["stream"] }]);
});

test("new mistakes block saving, decimals can be typed", async () => {
  await open([layer("user", { typo: 1 })]);
  await go("Chat");
  const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save" });
  const input = field("context-compaction-threshold").getByRole<HTMLInputElement>("textbox");
  await user.type(input, "2");
  expect(screen.getByText("must be at most 1", { exact: false })).toBeTruthy();
  expect(save.disabled).toBe(true);
  await user.clear(input);
  await user.type(input, "0.50");
  expect(input.value).toBe("0.50");
  // The unknown key was there before, so it does not block.
  expect(save.disabled).toBe(false);
});

test("an MCP server can be added and needs a command or url", async () => {
  await open([layer("user", {})]);
  await go("MCP servers");
  const servers = field("mcp_servers");
  await user.type(servers.getByRole("textbox", { name: "New name" }), "docs");
  await user.click(servers.getByRole("button", { name: "Add" }));
  expect(screen.getByText("needs command or url", { exact: false })).toBeTruthy();
  await user.type(field("mcp_servers.docs.url").getByRole("textbox"), "https://x");
  await user.type(field("mcp_servers.docs.args").getByRole("textbox"), "a b{Enter}c");
  await go("Save");
  expect(api.saveConfig).toHaveBeenCalledWith(null, "user", [
    {
      kind: "set",
      path: ["mcp_servers"],
      value: { docs: { url: "https://x", args: ["a b", "c"] } },
    },
  ]);
});

test("unfinished JSON blocks saving", async () => {
  await open([layer("user", { lsp_servers: { rust: {} } })]);
  await go("Language servers");
  await user.click(screen.getByText("rust"));
  const settings = field("lsp_servers.rust.settings").getByRole("textbox");
  await user.type(settings, "{{");
  expect(screen.getByText("lsp_servers.rust.settings").parentElement?.textContent).toContain(
    "is not valid JSON",
  );
  await user.type(settings, '"a": 1}');
  await go("Save");
  expect(api.saveConfig).toHaveBeenCalledWith(null, "user", [
    { kind: "set", path: ["lsp_servers", "rust", "settings"], value: { a: 1 } },
  ]);
});

test("shows what overrides a value and warns about secrets in project files", async () => {
  await open(
    [layer("user", { brave: true }), layer("project", { brave: false, "api-key": "k" })],
    ["PERSUADER_MODEL"],
  );
  expect(field("model").getByText("overridden by PERSUADER_MODEL")).toBeTruthy();
  await go("Approvals and testing");
  expect(field("brave").getByText("overridden by Project config")).toBeTruthy();
  await go("Project config");
  await go("Model");
  const key = field("api-key");
  expect(key.getByLabelText<HTMLInputElement>("api-key").type).toBe("password");
  expect(key.getByText("may be committed", { exact: false })).toBeTruthy();
});

test("a failed save keeps the changes and shows the reason", async () => {
  await open([layer("user", {})]);
  vi.mocked(api.saveConfig).mockRejectedValue("disk full");
  await user.type(field("model").getByRole("textbox"), "x");
  await go("Save");
  await waitFor(() => expect(screen.getByRole("alert").textContent).toBe("disk full"));
  expect(screen.getByText("1 unsaved change")).toBeTruthy();
});

test("a remembered project that is gone falls back to the user config", async () => {
  localStorage.setItem("persuader.project", "/gone");
  vi.mocked(api.loadConfig).mockImplementation((project) =>
    project ? Promise.reject("no folder") : Promise.resolve({ layers: [layer("user", {})], environment: [] }),
  );
  render(<App />);
  await screen.findByRole("button", { name: "User config" });
  expect(screen.getByText("No project open")).toBeTruthy();
  expect(localStorage.getItem("persuader.project")).toBeNull();
});

test("the agent starts on request and offers a restart after a config change", async () => {
  await open([layer("user", {}), layer("project", {})]);
  expect(api.startAgent).not.toHaveBeenCalled();
  vi.mocked(api.startAgent).mockResolvedValue({ id: 1, version: "0.8.1" });
  await go("Start agent");
  expect(await screen.findByText("Agent running (persuader 0.8.1)")).toBeTruthy();
  await user.type(field("model").getByRole("textbox"), "x");
  await go("Save");
  await go("Restart agent");
  expect(api.startAgent).toHaveBeenCalledTimes(2);
  expect(screen.queryByRole("button", { name: "Restart agent" })).toBeNull();
});

test("a crash shows the output of the agent, one of an older process does not", async () => {
  await open([layer("user", {}), layer("project", {})]);
  vi.mocked(api.startAgent).mockResolvedValue({ id: 2, version: "0.8.1" });
  await go("Start agent");
  await screen.findByText(/Agent running/);
  const report = vi.mocked(api.onAgentExited).mock.calls[0]![0];
  act(() => report({ id: 1, message: "old", log: [] }));
  expect(screen.getByText(/Agent running/)).toBeTruthy();
  act(() => report({ id: 2, message: "ended", log: ["panicked"] }));
  expect(screen.getByText("Agent failed: ended")).toBeTruthy();
  expect(screen.getByText("panicked")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Start agent" })).toBeTruthy();
});

test("an agent stopped while starting stays stopped", async () => {
  await open([layer("user", {}), layer("project", {})]);
  let fail = (_: api.AgentError) => {};
  vi.mocked(api.startAgent).mockReturnValue(new Promise((_, reject) => (fail = reject)));
  await go("Start agent");
  await go("Stop agent");
  await act(async () => fail({ message: "closed", log: [] }));
  expect(screen.getByText("Agent not running")).toBeTruthy();
});
