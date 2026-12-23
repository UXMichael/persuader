import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import * as api from "./api";
import { App } from "./App";
import { schema, type JsonObject } from "./config";

vi.mock("./api", async (original) => {
  const actual = await original<typeof api>();
  const stubs = Object.fromEntries(Object.keys(actual).map((name) => [name, vi.fn()]));
  return { ...stubs, guardClose: vi.fn(() => Promise.resolve(() => {})) };
});

// Only what the setup reads.
const layer = (id: api.LayerId, exists: boolean, values: JsonObject = {}) =>
  ({ id, path: `/${id}.json`, exists, values, error: null }) as api.Layer;

const userLayer = layer("user", true, { "chat-mode": "ask", llm: { model: "openai/base" } });
const snapshot = (repository: string | null, ...layers: api.Layer[]): api.Snapshot => ({
  layers: [userLayer, ...layers],
  repository,
  environment: [],
});
const fresh = snapshot("/project", layer("project", false));

const user = userEvent.setup();
const go = (name: string) => user.click(screen.getByRole("button", { name }));
const form = () => screen.queryByRole("form", { name: "Set up project" });

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("persuader.project", "/project");
  vi.clearAllMocks();
  vi.mocked(api.guardClose).mockResolvedValue(() => {});
  vi.mocked(api.stopAgent).mockResolvedValue();
});
afterEach(cleanup);

async function open(state: api.Snapshot) {
  vi.mocked(api.loadConfig).mockResolvedValue(state);
  render(<App />);
  await waitFor(() => expect(api.loadConfig).toHaveBeenCalled());
}

test("a folder with a config is a project, also when only its Git root has one", async () => {
  await open(snapshot("/", layer("repository", true), layer("project", false)));
  expect(await screen.findByText("Project")).toBeTruthy();
  expect(form()).toBeNull();
  expect(screen.getByRole("button", { name: "Chat" })).toBeTruthy();
});

test("the setup writes only what was chosen, and only at the end", async () => {
  await open(fresh);
  await screen.findByRole("heading", { name: "Set up this repository" });
  expect(screen.queryByRole("button", { name: "Chat" })).toBeNull();
  await go("Next");
  const model = screen.getByRole<HTMLInputElement>("textbox", { name: "model" });
  expect(model.placeholder).toBe("openai/base");
  await user.type(model, "ollama/x{Enter}");
  await user.selectOptions(screen.getByRole("combobox", { name: "auto-commits" }), "Off");
  await go("Back");
  expect(screen.getByRole<HTMLInputElement>("textbox", { name: "model" }).value).toBe("ollama/x");
  for (let step = 0; step < 3; step++) await go("Next");
  expect(document.activeElement).toBe(screen.getByRole("heading", { name: "Review and create" }));
  const rows = within(screen.getByRole("table"));
  expect(rows.getByText('"ollama/x"')).toBeTruthy();
  expect(rows.getByText("false")).toBeTruthy();
  expect(api.saveConfig).not.toHaveBeenCalled();

  vi.mocked(api.saveConfig).mockResolvedValue(snapshot("/project", layer("project", true)));
  await go("Create project");
  expect(vi.mocked(api.saveConfig).mock.calls).toEqual([
    [
      "/project",
      "project",
      [
        { kind: "set", path: ["$schema"], value: schema.$id },
        { kind: "set", path: ["model"], value: "ollama/x" },
        { kind: "set", path: ["auto-commits"], value: false },
      ],
    ],
  ]);
  expect(form()).toBeNull();
  expect(screen.getByRole("button", { name: "Chat" }).getAttribute("aria-current")).toBe("page");
});

test("below the Git root the user chooses where the config belongs", async () => {
  await open(snapshot("/", layer("repository", false), layer("project", false)));
  expect(await screen.findByText("/repository.json")).toBeTruthy();
  await user.click(screen.getByRole("radio", { name: "Only this folder" }));
  expect(screen.getByText("/project.json")).toBeTruthy();
  for (let step = 0; step < 4; step++) await go("Next");
  vi.mocked(api.saveConfig).mockRejectedValue("read-only");
  await go("Create project");
  expect(vi.mocked(api.saveConfig).mock.calls[0]![1]).toBe("project");
  // A failure keeps the form.
  expect(screen.getByRole("alert").textContent).toContain("read-only");
  expect(form()).toBeTruthy();
});

test("a skipped setup stays away until it is asked for", async () => {
  await open(fresh);
  await screen.findByRole("form");
  await go("Skip setup");
  expect(form()).toBeNull();
  cleanup();
  await open(fresh);
  expect(await screen.findByText("Not set up")).toBeTruthy();
  expect(form()).toBeNull();
  await go("Set up project");
  expect(form()).toBeTruthy();
});

test("a folder without Git gets no setup but can be used", async () => {
  await open(snapshot(null, layer("project", false)));
  await screen.findByRole("heading", { name: "This folder is not a project yet" });
  expect(form()).toBeNull();
  await go("Continue without project");
  expect(screen.getByRole("button", { name: "Chat" })).toBeTruthy();
  expect(screen.getByText("No Git repository")).toBeTruthy();
});
