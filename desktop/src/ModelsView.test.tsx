import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import * as api from "./api";
import { App } from "./App";
import { choices, type Row } from "./library";
import { sorted } from "./ModelsView";
import { DEFAULTS } from "./settings";
import { startWith } from "./testing";

vi.mock("./api", async (original) => {
  const actual = await original<typeof api>();
  const stubs = Object.fromEntries(Object.keys(actual).map((name) => [name, vi.fn()]));
  return { ...stubs, guardClose: vi.fn(() => Promise.resolve(() => {})) };
});

const user = userEvent.setup();
const go = async (name: string) => user.click(await screen.findByRole("button", { name }));

const work: api.ModelSource = {
  id: "work",
  kind: "profile",
  name: "Work",
  provider: "openai",
  baseUrl: null,
  apiKeyEnv: "WORK_KEY",
  keyMissing: false,
};
const local: api.ModelSource = {
  ...work,
  id: "lemonade",
  kind: "config",
  name: "Lemonade",
  provider: "lemonade",
  baseUrl: "http://lan/v1",
  apiKeyEnv: null,
};
const model = (id: string, values: api.ModelValues = {}, own: api.ModelValues | null = null) => ({
  id,
  name: id.slice(id.indexOf("/") + 1),
  own,
  values,
});
const library: api.Library = { path: "/models.json", sources: [local, work], error: null };

beforeEach(() => {
  vi.clearAllMocks();
  startWith();
  vi.mocked(api.stopAgent).mockResolvedValue();
  vi.mocked(api.guardClose).mockResolvedValue(() => {});
  vi.mocked(api.loadConfig).mockResolvedValue({
    layers: [{ id: "user", path: "/user.json", exists: true, values: {}, error: null }],
    repository: null,
    environment: [],
  });
  vi.mocked(api.listProviders).mockResolvedValue([{ name: "openai", label: "OpenAI" }]);
  vi.mocked(api.loadLibrary).mockResolvedValue(library);
  vi.mocked(api.libraryModels).mockImplementation(async (source) =>
    source === "work"
      ? {
          models: [
            model("work/big", { context_window: 400000, input_price: 1.25, output_price: 10 }),
            model("work/small", { input_price: 0.05 }, { input_price: 0.05 }),
          ],
          problem: null,
        }
      : { models: [], problem: "no answer" },
  );
});
afterEach(cleanup);

async function open() {
  render(<App />);
  await go("Models");
  await screen.findByText("work/big");
}
const names = () =>
  [...document.querySelectorAll(".model-name code")].map((element) => element.textContent);

test("models of all sources are listed with prices, and a silent server is named", async () => {
  await open();
  const row = screen.getByText("work/big").closest("tr")!;
  expect(row.textContent).toContain("400,000");
  expect(row.textContent).toContain("1.2510.00");
  expect(screen.getByText("Lemonade: the list of models is missing")).toBeTruthy();
  expect(screen.getByText("no answer")).toBeTruthy();
  await user.type(screen.getByRole("searchbox", { name: "Search models" }), "small");
  expect(names()).toEqual(["work/small"]);
});

test("favorites and hidden models are kept in the settings of the app", async () => {
  await open();
  await go("Favorite work/small");
  expect(api.changeSettings).toHaveBeenLastCalledWith({
    kind: "favoriteModel",
    model: "work/small",
    on: true,
  });
  await go("Hide work/big");
  await waitFor(() => expect(names()).toEqual(["work/small"]));
  await user.click(screen.getByRole("checkbox", { name: "Show hidden (1)" }));
  expect(names()).toEqual(["work/big", "work/small"]);
  await go("Favorites");
  expect(names()).toEqual(["work/small"]);
});

test("a refused profile shows the mistake at its field, a saved one opens", async () => {
  await open();
  await go("Add profile");
  const provider = await screen.findByRole("combobox", { name: "Provider" });
  await user.type(provider, "OpenAI{Enter}");
  await user.type(screen.getByRole("textbox", { name: "Id" }), "lab");
  await user.type(screen.getByRole("textbox", { name: /^Environment variable/ }), "sk-1");
  vi.mocked(api.saveProfile).mockRejectedValueOnce({ field: "api_key_env", message: "Not the key." });
  await go("Save");
  const key = screen.getByRole("textbox", { name: /^Environment variable/ });
  await waitFor(() => expect(key.getAttribute("aria-invalid")).toBe("true"));
  expect(screen.getByText("Not the key.")).toBeTruthy();

  const lab = { ...work, id: "lab", name: "lab" };
  vi.mocked(api.saveProfile).mockResolvedValue({ ...library, sources: [...library.sources, lab] });
  await user.clear(key);
  await user.type(key, "LAB_KEY");
  await go("Save");
  await screen.findByRole("heading", { name: "lab" });
  const profile = { provider: "openai", api_key_env: "LAB_KEY" };
  expect(api.saveProfile).toHaveBeenLastCalledWith("lab", profile, true);
  expect(api.libraryModels).toHaveBeenCalledWith("lab");
});

test("own values of a model are checked, saved and removed", async () => {
  await open();
  await go("Edit work/small");
  const form = within(screen.getByRole("form", { name: "Edit work/small" }));
  const context = form.getByRole("textbox", { name: /^Context/ });
  await user.type(context, "12.5");
  await go("Save");
  expect(form.getByText("Enter a whole number.")).toBeTruthy();
  expect(api.saveModel).not.toHaveBeenCalled();
  await user.clear(context);
  await user.type(context, "8000");
  await user.type(form.getByRole("textbox", { name: /^Output price/ }), "0,4");
  await go("Save");
  const values = { context_window: 8000, input_price: 0.05, output_price: 0.4 };
  expect(api.saveModel).toHaveBeenCalledWith("work/small", values);
  await go("Edit work/small");
  await go("Remove own values");
  expect(api.deleteModel).toHaveBeenCalledWith("work/small");
});

test("models without a value come last in both orders", () => {
  const rows = [model("a/1", { input_price: 2 }), model("a/2"), model("a/3", { input_price: 1 })];
  const order = (descending: boolean) =>
    sorted(rows as Row[], { key: "input_price", descending }).map(({ name }) => name);
  expect(order(false)).toEqual(["3", "1", "2"]);
  expect(order(true)).toEqual(["1", "3", "2"]);
});

test("the chat offers favorites first, no hidden models and always the one in use", () => {
  const row = (id: string, state: Partial<Row> = {}) =>
    ({ ...model(id), source: work, favorite: false, hidden: false, ...state }) as Row;
  const rows = [row("work/a"), row("work/b", { favorite: true }), row("work/c", { hidden: true })];
  const settings = { ...DEFAULTS, favoriteModels: ["work/b"], hiddenModels: ["work/c"] };
  const offered = choices(rows, settings, "other/x").map(({ value }) => value);
  expect(offered).toEqual(["other/x", "work/b", "work/a"]);
});

test("the theme is a setting of the app", async () => {
  render(<App />);
  await go("This app");
  expect(screen.getByText("/gui.json")).toBeTruthy();
  await go("Dark");
  await waitFor(() => expect(document.documentElement.dataset.theme).toBe("dark"));
  expect(api.changeSettings).toHaveBeenCalledWith({ kind: "theme", theme: "dark" });
});
