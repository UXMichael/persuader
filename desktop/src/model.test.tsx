import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { listModels, listProviders } from "./api";
import { schema, type Json, type JsonObject } from "./config";
import { Field, Form, type LlmContext, type Source } from "./fields";
import { modelName, providerChoices, providerOf } from "./providers";
import { matching } from "./Typeahead";

vi.mock("./api", () => ({ listProviders: vi.fn(), listModels: vi.fn() }));

const builtIn = [
  { name: "ollama", label: "Ollama" },
  { name: "openai", label: "OpenAI" },
];
const user = userEvent.setup();
const reportInvalid = vi.fn();

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(listProviders).mockResolvedValue(builtIn);
  vi.mocked(listModels).mockResolvedValue(null);
});
afterEach(cleanup);

/** The `llm` section; returns the value it was last changed to. */
function open(start: JsonObject, lower: Source[] = [], context: Partial<LlmContext> = {}) {
  let current: Json | undefined = start;
  function Section() {
    const [value, setValue] = useState<Json | undefined>(start);
    current = value;
    return (
      <Form.Provider
        value={{
          environment: [],
          shared: false,
          reportInvalid,
          llm: { overridden: false, addresses: [], ...context },
        }}
      >
        <Field
          name="llm"
          path="llm"
          node={schema.properties!.llm!}
          value={value}
          lower={lower}
          upper={[]}
          onChange={setValue}
        />
      </Form.Provider>
    );
  }
  render(<Section />);
  return () => current;
}

const field = (key: string) =>
  within(document.querySelector<HTMLElement>(`[data-path="llm.${key}"]`)!);
const input = (key: string) =>
  document.querySelector<HTMLInputElement>(`[data-path="llm.${key}"] input`)!;
const labels = () => field("provider").getAllByRole("option").map((option) => option.textContent);

test("the provider is picked from the list, other text is dropped", async () => {
  const value = open({ model: "openai/gpt-a" });
  await waitFor(() => expect(input("provider").value).toBe("OpenAI"));
  await user.type(input("provider"), "nonsense");
  expect(field("provider").getByText("No match")).toBeTruthy();
  await user.keyboard("{Enter}");
  await user.tab();
  expect(input("provider").value).toBe("OpenAI");
  expect(value()).toEqual({ model: "openai/gpt-a" });
  await user.type(input("provider"), "olla");
  expect(labels()).toEqual(["Ollamaollama"]);
  await user.keyboard("{Enter}");
  expect(value()).toEqual({ model: "ollama/" });
  expect(reportInvalid).toHaveBeenLastCalledWith("llm.model", "needs a model");
});

test("custom providers come first and need a prefix", async () => {
  const value = open({
    providers: [
      { name: "mine", base_url: "http://a", model_prefixes: ["mine/"] },
      { name: "bare", base_url: "http://b" },
    ],
  });
  await waitFor(() => expect(input("provider").placeholder).toBe("Search providers"));
  await user.click(input("provider"));
  expect(labels()).toEqual([
    "minecustom", "bareneeds model_prefixes", "Claude Code CLIclaude-cli", "Ollamaollama", "OpenAIopenai",
  ]);
  await user.click(field("provider").getByText("bare"));
  expect(value()).not.toHaveProperty("model");
  await user.click(field("provider").getByText("mine"));
  expect(value()).toHaveProperty("model", "mine/");
});

test("the model is picked from the provider's list", async () => {
  vi.mocked(listModels).mockResolvedValue(["llama3", "qwen3:8b"]);
  const value = open({ model: "ollama/old", api_key: "k", temperature: 1 });
  expect(await screen.findByText("old is not among the 2 models.")).toBeTruthy();
  expect(listModels).toHaveBeenCalledExactlyOnceWith({ model: "ollama/", api_key: "k" }, true);
  await user.type(input("model"), "zzz");
  await user.tab();
  expect(value()).toHaveProperty("model", "ollama/old");
  await user.type(input("model"), "qwen{Enter}");
  expect(value()).toHaveProperty("model", "ollama/qwen3:8b");
  expect(input("model").value).toBe("qwen3:8b");
});

test("without a list the model is typed", async () => {
  const value = open({ model: "openai/x" });
  expect(await screen.findByText(/has no list of models/)).toBeTruthy();
  await user.clear(input("model"));
  await user.type(input("model"), "org/m");
  expect(value()).toHaveProperty("model", "openai/org/m");
});

test("a failed list names the reason and can be loaded again", async () => {
  vi.mocked(listModels).mockRejectedValueOnce("connection refused").mockResolvedValueOnce(["m"]);
  open({ model: "openai/m" });
  expect(await screen.findByText(/connection refused/)).toBeTruthy();
  expect(input("model").getAttribute("role")).toBeNull();
  await user.click(screen.getByRole("button", { name: "Reload models" }));
  expect(await screen.findByText("1 models")).toBeTruthy();
});

test("an address the user config does not name is asked only on request", async () => {
  vi.mocked(listModels).mockResolvedValue(["m"]);
  open({ model: "openai/m", base_url: "http://project/v1" }, [], { addresses: ["http://user/v1"] });
  expect(await screen.findByText(/names the server http:\/\/project\/v1/)).toBeTruthy();
  await user.click(input("model"));
  expect(listModels).not.toHaveBeenCalled();
  await user.click(screen.getByRole("button", { name: "Load models" }));
  expect(await screen.findByText("1 models from http://project/v1")).toBeTruthy();
});

test("api-base and api-key win over the llm object", async () => {
  open({ model: "openai/m", base_url: "http://other/v1" }, [], {
    apiBase: "http://user/v1",
    apiKey: "top",
    addresses: ["http://user/v1"],
  });
  await waitFor(() =>
    expect(listModels).toHaveBeenCalledWith(
      { model: "openai/", api_key: "top", base_url: "http://user/v1" },
      true,
    ),
  );
});

test("inherited values are shown and kept until something is chosen", async () => {
  const value = open({}, [{ label: "User config", value: { model: "ollama/llama3" } }]);
  await waitFor(() => expect(input("provider").placeholder).toBe("Ollama"));
  expect(input("model").placeholder).toBe("llama3");
  await user.type(input("model"), "x");
  expect(value()).toEqual({ model: "ollama/x" });
  await user.click(field("model").getByRole("button", { name: "Reset model" }));
  expect(value()).toBeUndefined();
});

test("ids map to providers and names", () => {
  const custom = [
    { name: "ollama", base_url: "u", model_prefixes: ["ollama/"] },
    { name: "gate", base_url: "u", model_prefixes: ["beta-"] },
  ];
  const choices = providerChoices(builtIn, { providers: custom });
  const split = (model: string) => {
    const provider = providerOf(model, choices);
    return [provider?.name, modelName(model, provider)];
  };
  expect(split("openai/org/m")).toEqual(["openai", "org/m"]);
  expect(split("beta-7b")).toEqual(["gate", "beta-7b"]);
  expect(split("claude-cli")).toEqual(["claude-cli", ""]);
  expect(split("claude-cli/opus")).toEqual(["claude-cli", "opus"]);
  // Aliases and unknown prefixes stay as they are.
  expect(split("sonnet")).toEqual([undefined, "sonnet"]);
  expect(split("new/m")).toEqual([undefined, "new/m"]);
  expect(choices.filter(({ name }) => name === "ollama")).toHaveLength(1);
});

test("options that start with the text come first", () => {
  const options = ["my gpt", "gpt-4", "llama"].map((label) => ({ value: label, label }));
  expect(matching(options, "gpt").map(({ label }) => label)).toEqual(["gpt-4", "my gpt"]);
});
