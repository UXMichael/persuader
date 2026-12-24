// Which provider a model id belongs to. The config has one key for both,
// `<provider>/<model>`, as liter-llm reads it.
import { isObject, type Json, type JsonObject } from "./config";
import type { Provider } from "./api";
import { t } from "./i18n";

export interface ProviderChoice {
  name: string;
  label: string;
  /** Beginnings of the model ids that go to this provider. */
  claims: string[];
  /** What comes before the provider's own model name; empty if nothing is removed. */
  prefix: string;
  /** The model id while no model is chosen. */
  start: string;
  /** Whether `start` works as it is. */
  complete?: boolean;
  /** Whether it can be asked for its models. */
  lists: boolean;
  custom?: boolean;
  /** Why it cannot be chosen. */
  problem?: string;
}

/** Runs the Claude Code CLI; persuader's own provider next to liter-llm's. */
const CLAUDE_CLI: ProviderChoice = {
  name: "claude-cli",
  label: "Claude Code CLI",
  claims: ["claude-cli/"],
  prefix: "claude-cli/",
  start: "claude-cli",
  complete: true,
  lists: false,
};

const strings = (value: Json | undefined): string[] =>
  Array.isArray(value) ? value.filter((item) => typeof item === "string" && item !== "") as string[] : [];

function customProviders(llm: JsonObject): ProviderChoice[] {
  const entries = Array.isArray(llm.providers) ? llm.providers.filter(isObject) : [];
  return entries.flatMap((entry) => {
    const name = entry.name;
    if (typeof name !== "string" || name === "") return [];
    const claims = strings(entry.model_prefixes);
    // liter-llm removes only the provider's name, other prefixes stay in the id.
    const prefix = claims.includes(`${name}/`) ? `${name}/` : "";
    return {
      name,
      label: name,
      claims,
      prefix,
      start: prefix || (claims[0] ?? ""),
      lists: true,
      custom: true,
      problem: claims.length === 0 ? t("settings:model.needsPrefixes") : undefined,
    };
  });
}

/** The user's own providers first: they win over built-in ones. */
export function providerChoices(builtIn: Provider[], llm: JsonObject): ProviderChoice[] {
  const custom = customProviders(llm);
  const taken = new Set(custom.map(({ name }) => name));
  const rest = builtIn.map(({ name, label }) => ({
    name,
    label,
    claims: [`${name}/`],
    prefix: `${name}/`,
    start: `${name}/`,
    lists: true,
  }));
  return [...custom, CLAUDE_CLI, ...rest.filter(({ name }) => !taken.has(name))];
}

export const providerOf = (model: string, choices: ProviderChoice[]) =>
  choices.find(
    ({ claims, start, complete }) =>
      claims.some((claim) => model.startsWith(claim)) || (complete && model === start),
  );

/** The part of the model id that the provider's prefix leaves. */
export function modelName(model: string, provider: ProviderChoice | undefined): string {
  if (!provider) return model;
  if (provider.complete && model === provider.start) return "";
  return model.startsWith(provider.prefix) ? model.slice(provider.prefix.length) : model;
}

/** The addresses an `llm` object can send requests to, besides built-in ones. */
export function addresses(llm: JsonObject): string[] {
  if (typeof llm.base_url === "string" && llm.base_url.trim() !== "") return [llm.base_url];
  const entries = Array.isArray(llm.providers) ? llm.providers.filter(isObject) : [];
  return entries.flatMap(({ base_url }) => (typeof base_url === "string" ? [base_url] : []));
}

/** All addresses of LLM servers in a config file. */
export function addressesOf(config: JsonObject): string[] {
  const team = isObject(config.team) ? config.team : {};
  const members = isObject(team.agents) ? Object.values(team.agents) : [];
  const llms = [config, team.lead, ...members]
    .map((holder) => (isObject(holder) ? holder.llm : undefined))
    .filter(isObject);
  const base = config["api-base"];
  return [
    ...(typeof base === "string" ? [base] : []),
    ...llms.flatMap(({ base_url: _, ...llm }) => addresses(llm)),
    ...llms.flatMap(({ base_url }) => (typeof base_url === "string" ? [base_url] : [])),
  ];
}
