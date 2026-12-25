import { act, cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import commands from "../../src/cli/commands.rs?raw";
import acp from "../../src/acp/mod.rs?raw";
import acpOptions from "../../src/acp/options.rs?raw";
import boardComments from "../../src/boards.rs?raw";
import extensionQuestions from "../../src/extensions.rs?raw";
import { agentTitle } from "./agent";
import { App } from "./App";
import * as api from "./api";
import { describe as description, englishDescription, schema } from "./config";
import { applyLanguage, formatNumber, fromSource, LANGUAGES, systemLanguage, t } from "./i18n";
import de from "./locales/de";
import agentTexts from "./locales/de/sources/agent.json";
import catalogTexts from "./locales/de/sources/catalog.json";
import configTexts from "./locales/de/sources/config.json";
import en from "./locales/en";
import { removal } from "./tasks";
import { startWith } from "./testing";
import { dollars } from "./usage";
import { validate } from "./validation";

vi.mock("./api", async (original) => {
  const real = await original<typeof api>();
  const mocked = Object.keys(real).map((name) => [name, vi.fn(async () => undefined)]);
  return { ...real, ...Object.fromEntries(mocked) };
});

const catalog = import.meta.glob<{ description: string; requires?: string }>(
  "../../crates/persuader-extensions/catalog/*/extension.json",
  { eager: true, import: "default" },
);

beforeEach(() => {
  vi.mocked(api.guardClose).mockResolvedValue(() => {});
  vi.mocked(api.listExtensions).mockResolvedValue({ installed: [], problems: [], catalog: [] });
  vi.mocked(api.loadConfig).mockResolvedValue({
    layers: [{ id: "user", path: "/user.json", exists: true, values: {}, error: null }],
    repository: null,
    environment: [],
  });
});
afterEach(() => {
  cleanup();
  act(() => applyLanguage("en"));
});

type Texts = { [key: string]: string | Texts };

/** Every text with its path. */
const flat = (texts: Texts, path = ""): [string, string][] =>
  Object.entries(texts).flatMap(([key, text]) =>
    typeof text === "string" ? [[path + key, text] as [string, string]] : flat(text, `${path}${key}.`),
  );
/** What a text needs from the code: variables and tags. */
const parts = (text: string) => (text.match(/\{\{\w+\}\}|<\/?\w+>/g) ?? []).sort();

test("both languages have the same keys with the same variables", () => {
  const german = new Map(flat(de));
  const english = flat(en);
  expect([...german.keys()].sort()).toEqual(english.map(([key]) => key).sort());
  for (const [key, text] of english) {
    expect(german.get(key), key).toBeTruthy();
    expect(parts(german.get(key)!), key).toEqual(parts(text));
  }
});

test("every description of the config schema is translated, and nothing else", () => {
  const texts = new Set<string>();
  const collect = (node: unknown) => {
    if (typeof node !== "object" || node === null) return;
    const { description, patternErrorMessage } = node as Record<string, unknown>;
    if (typeof description === "string") texts.add(englishDescription({ description }));
    if (typeof patternErrorMessage === "string") texts.add(patternErrorMessage);
    Object.values(node).forEach(collect);
  };
  // The description of the whole file is shown nowhere.
  collect(schema.properties);
  collect(schema.$defs);
  // Compare the lists: a changed text is missing here and left over there.
  expect(Object.keys(configTexts).sort()).toEqual([...texts].sort());
});

test("the texts of the agent and the catalog are translated", () => {
  const known = Object.values(catalog).flatMap(({ description, requires }) =>
    requires ? [description, requires] : [description],
  );
  expect(Object.keys(catalogTexts).sort()).toEqual([...new Set(known)].sort());

  const offered = [...commands.matchAll(/^ {4}command\("[^"]+", "[^"]*", "([^"]+)"\),$/gm)].map(([, text]) => text!);
  expect(offered.length).toBeGreaterThan(20);
  for (const text of offered) expect(agentTexts).toHaveProperty([text]);
  // Left over once persuader words them differently.
  const sources = commands + acp + acpOptions + boardComments + extensionQuestions;
  for (const text of Object.keys(agentTexts)) expect(sources).toContain(`"${text}"`);
  for (const start of ["Tool call: {", "Edit {", "Run command: {", "Start the MCP server of this project ({FILE}): {"]) {
    expect(acp).toContain(start);
  }
});

test("the system decides until the user chooses", () => {
  expect(systemLanguage(["fr-FR", "de-AT", "en"])).toBe("de");
  expect(systemLanguage(["fr"])).toBe("en");
  applyLanguage("de");
  expect(document.documentElement.lang).toBe("de");
  applyLanguage("system");
  expect(document.documentElement.lang).toBe("en");
});

test("numbers, messages and texts of persuader follow the language", () => {
  const mistake = () => validate({ timeout: "soon" }).map(({ message }) => message);
  // The schema is compiled in English and still answers in German later.
  expect(mistake()).toEqual(["Must be a whole number."]);
  expect(dollars(0.5)).toBe("$0.50");
  applyLanguage("de");
  expect(mistake()).toEqual(["Muss eine ganze Zahl sein."]);
  expect(formatNumber(1234.5)).toBe("1.234,5");
  expect(dollars(0.5)).toBe("0,50\u00a0$");
  expect(description(schema.properties!["auto-commits"]!)).toBe("Jede Änderung des LLM automatisch committen.");
  expect(fromSource("agent", "Always allow")).toBe("Immer erlauben");
  expect(fromSource("agent", "constructor")).toBe("constructor");
  expect(agentTitle("Edit src/a.ts")).toBe("src/a.ts bearbeiten");
  // Text of a tool is no template.
  expect(agentTitle("Tool call: {{what}} $t(chat:you)")).toBe("Werkzeugaufruf: {{what}} $t(chat:you)");
  expect(agentTitle("This project brings an extension. It can instruct the agent.")).toBe(
    "Dieses Projekt bringt eine Erweiterung mit. Sie kann dem Agenten Anweisungen geben.",
  );
  const state = { branch: "b", target: null, commits: 2, looseCommits: 0, files: ["a"], fileCount: 1, ignored: [], ignoredCount: 0, token: "" };
  expect(removal(state).text).toContain("1 Datei mit nicht committeten Änderungen geht verloren:\n• a");
  expect(removal(state).text).toContain("2 Commits, die es in dem Projektordner nicht gibt");
});

test("the user changes the language in the settings of the app", async () => {
  startWith();
  const user = userEvent.setup();
  render(<App />);
  await user.click(await screen.findByRole("button", { name: "This app" }));
  const select = screen.getByLabelText<HTMLSelectElement>("Language");
  expect(within(select).getAllByRole("option").map((option) => option.textContent)).toEqual([
    "Like the system (English)",
    ...Object.values(LANGUAGES),
  ]);
  await user.selectOptions(select, "Deutsch");
  expect(api.changeSettings).toHaveBeenLastCalledWith({ kind: "language", language: "de" });
  expect(await screen.findByRole("heading", { name: "Diese App" })).toBeTruthy();
  screen.getByRole("button", { name: "Modelle" });

  await user.click(screen.getByRole("button", { name: "Benutzerkonfiguration" }));
  screen.getByRole("heading", { name: "Hauptmodell" });
  // The names of the options are in English docs, so English words find them, too.
  await user.type(screen.getByRole("searchbox", { name: "Einstellungen durchsuchen" }), "commit every change");
  expect(await screen.findByText("Jede Änderung des LLM automatisch committen.")).toBeTruthy();
  expect(t("save")).toBe("Speichern");
});
