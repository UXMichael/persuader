import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import * as api from "./api";
import { App } from "./App";
import { startWith } from "./testing";

vi.mock("./api", async (original) => {
  const actual = await original<typeof api>();
  const stubs = Object.fromEntries(Object.keys(actual).map((name) => [name, vi.fn()]));
  return { ...stubs, guardClose: vi.fn(() => Promise.resolve(() => {})) };
});

const user = userEvent.setup();
const button = (name: string | RegExp) => screen.findByRole("button", { name });
const go = async (name: string | RegExp) => user.click(await button(name));

const manifest: api.ExtensionManifest = {
  name: "review",
  version: "1.0.0",
  description: "Reviews changes",
  author: "",
  homepage: "",
  requires: "",
  mcp_servers: {},
  profiles: {},
  hooks: { before_tool: [], after_tool: [] },
};
const kit: api.Extension = {
  ...manifest,
  name: "kit",
  mcp_servers: { db: { command: "node", args: ["\u202eserver.js"] } },
  profiles: { dba: { mode: "ask" } },
  hooks: {
    before_tool: [{ tools: ["edit_file"], command: "guard\u200b", args: [], env: {}, timeout: 10 }],
    after_tool: [],
  },
  scope: "project",
  dir: "/repo/.persuader/extensions/kit",
  state: "new",
  fingerprint: "f1",
  commands: ["query"],
  skills: [],
  prompts: [],
  unknown: ["panels"],
};
const overview = (...installed: api.Extension[]): api.ExtensionOverview => ({
  installed,
  problems: [],
  catalog: [manifest],
});

beforeEach(() => {
  vi.clearAllMocks();
  startWith();
  vi.mocked(api.guardClose).mockResolvedValue(() => {});
  vi.mocked(api.loadConfig).mockResolvedValue({
    layers: [{ id: "user", path: "/user.json", exists: true, values: { "agent-profile": "dba" }, error: null }],
    repository: null,
    environment: [],
  });
  vi.mocked(api.listExtensions).mockResolvedValue(overview(kit));
});
afterEach(cleanup);

test("a new extension shows what it contains and is allowed as it was seen", async () => {
  vi.mocked(api.allowExtension).mockResolvedValue(overview({ ...kit, state: "on" }));
  render(<App />);
  await go("Extensions (1 new)");
  const entry = within(await screen.findByRole("listitem", { name: "kit" }));
  expect(entry.getByText("Not allowed yet")).toBeTruthy();
  expect(entry.getByText(/"command": "node"/).textContent).toContain("\\u202eserver.js");
  expect(entry.getByText("/query")).toBeTruthy();
  expect(entry.getByText(/^Runs programs before tool calls/)).toBeTruthy();
  expect(entry.queryByText(/^Runs programs after tool calls/)).toBeNull();
  expect(entry.getByText(/"edit_file"/).textContent).toContain("guard\\u200b");
  expect(entry.getByText("panels")).toBeTruthy();

  await go("Allow kit");
  expect(api.allowExtension).toHaveBeenCalledWith(null, kit.dir, "f1");
  expect(await screen.findByRole("button", { name: "Extensions" })).toBeTruthy();
  expect(await button("Turn off kit")).toBeTruthy();
});

test("a refused change is explained and the page read again", async () => {
  vi.mocked(api.allowExtension).mockRejectedValue("the files of the extension `kit` have changed");
  render(<App />);
  await go(/^Extensions/);
  await button("Allow kit");
  // Opening the page reads the list, because a question in a chat may have been answered.
  await waitFor(() => expect(api.listExtensions).toHaveBeenCalledTimes(2));
  await go("Allow kit");
  expect((await screen.findByRole("alert")).textContent).toContain("have changed");
  await waitFor(() => expect(api.listExtensions).toHaveBeenCalledTimes(3));
});

test("extensions are installed from the catalog and from elsewhere, and removed after a question", async () => {
  const review: api.Extension = { ...kit, ...manifest, scope: "user", dir: "/user/review", state: "off" };
  vi.mocked(api.installExtension).mockResolvedValue(overview(review));
  render(<App />);
  await go(/^Extensions/);
  await go("Install review");
  expect(api.installExtension).toHaveBeenCalledWith(null, "review", "user");
  expect(await screen.findByText("Installed", { selector: ".g-badge" })).toBeTruthy();

  await user.type(screen.getByLabelText("Folder or address of a Git repository"), " https://x/y.git ");
  await go("Install");
  expect(api.installExtension).toHaveBeenLastCalledWith(null, "https://x/y.git", "user");

  await go("Remove review");
  expect(api.removeExtension).not.toHaveBeenCalled();
  vi.mocked(api.confirmDelete).mockResolvedValue(true);
  vi.mocked(api.removeExtension).mockResolvedValue(overview());
  await go("Remove review");
  expect(await screen.findByText(/Nothing is installed yet/)).toBeTruthy();
});

test("a profile of an extension that is on can be the first one", async () => {
  const problem = "There is no agent profile “dba”.";
  const { unmount } = render(<App />);
  await go("Settings");
  await go(/^Agent profiles/);
  expect(await screen.findByText(problem)).toBeTruthy();
  unmount();
  vi.mocked(api.listExtensions).mockResolvedValue(overview({ ...kit, state: "on" }));
  render(<App />);
  await go("Settings");
  await go(/^Agent profiles/);
  await waitFor(() => expect(screen.queryByText(problem)).toBeNull());
});
