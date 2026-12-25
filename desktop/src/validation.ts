// Validation of the settings with Zod. The JSON Schema of the config stays the
// only description of the values: it is turned into a Zod schema here. What
// JSON Schema cannot express, such as rules across keys, is in `rules`; they
// mirror the checks persuader makes when it starts.
import { z } from "zod";
import { equal, isObject, merge, resolve, schema, type Json, type JsonObject, type Schema } from "./config";
import { fromSource, t } from "./i18n";

// The content security policy of the app forbids generated code.
z.config({ jitless: true });

export interface Problem {
  /** Like the `path` of the fields: `llm.providers[1].name`. */
  path: string;
  message: string;
  /** Nothing is set yet, as in every form that was just opened. */
  missing: boolean;
}

type Type = NonNullable<Schema["type"]>;

const TYPES: Record<Type, () => z.ZodType> = {
  object: () => z.looseObject({}),
  array: () => z.array(z.any()),
  string: () => z.string(),
  boolean: () => z.boolean(),
  number: () => z.number(),
  integer: () => z.int(),
};

// The schemas are kept, so every message is looked up when a mistake is found: in
// the language the app has then.
const required = () => t("validation:required");
const typeName = (type: Type) => t(`validation:type.${type}`);

const wrongType = (type: Type) => ({
  error: (issue: { input?: unknown }) =>
    issue.input === undefined ? required() : t("validation:wrongType", { type: typeName(type) }),
});

const compiled = new WeakMap<Schema, z.ZodType>();

/** The Zod schema of a node of the JSON Schema. */
export function toZod(source: Schema): z.ZodType {
  let result = compiled.get(source);
  if (!result) {
    result = build(resolve(source));
    compiled.set(source, result);
  }
  return result;
}

function build(node: Schema): z.ZodType {
  if (node.enum) {
    return z.enum(node.enum, {
      error: ({ input }) =>
        input === undefined ? required() : t("validation:oneOf", { values: node.enum!.join(", ") }),
    });
  }
  switch (node.type) {
    case "object":
      return buildObject(node);
    case "array":
      return z.array(toZod(node.items ?? {}), wrongType("array"));
    case "string": {
      const text = z.string(wrongType("string"));
      return node.pattern === undefined
        ? text
        : text.regex(new RegExp(node.pattern), {
            error: () =>
              node.patternErrorMessage === undefined
                ? t("validation:format")
                : fromSource("config", node.patternErrorMessage),
          });
    }
    case "boolean":
      return z.boolean(wrongType("boolean"));
    case "integer":
    case "number": {
      let number = node.type === "integer" ? z.int(wrongType("integer")) : z.number(wrongType("number"));
      const { minimum, exclusiveMinimum, maximum } = node;
      if (minimum !== undefined) number = number.min(minimum, { error: () => t("validation:minimum", { limit: minimum }) });
      if (exclusiveMinimum !== undefined) {
        number = number.gt(exclusiveMinimum, {
          error: () => t("validation:greaterThan", { limit: exclusiveMinimum }),
        });
      }
      if (maximum !== undefined) number = number.max(maximum, { error: () => t("validation:maximum", { limit: maximum }) });
      return number;
    }
  }
  return node.anyOf ? buildAlternatives(node.anyOf.map(resolve)) : z.any();
}

function buildObject(node: Schema): z.ZodType {
  const required = new Set(node.required);
  const shape = Object.fromEntries(
    Object.entries(node.properties ?? {}).map(([key, property]) => [
      key,
      required.has(key) ? toZod(property) : toZod(property).optional(),
    ]),
  );
  const { additionalProperties: others, propertyNames } = node;
  const object =
    others === false
      ? z.strictObject(shape, {
          error: (issue) => {
            if (issue.code !== "unrecognized_keys") return wrongType("object").error(issue);
            const keys = issue.keys.map((text) => t("validation:quoted", { text })).join(", ");
            return t("validation:unknownKeys", { count: issue.keys.length, keys });
          },
        })
      : z
          .object(shape, wrongType("object"))
          .catchall(typeof others === "object" ? toZod(others) : z.any());
  const alternatives = (node.anyOf ?? []).flatMap((option) => option.required ?? []);
  return object.superRefine(
    (value, context) => {
      if (typeof value !== "object" || value === null) return;
      if (propertyNames) {
        for (const name of Object.keys(value)) {
          const message = nameProblem(node, name);
          if (message) context.addIssue({ code: "custom", path: [name], message });
        }
      }
      if (alternatives.length > 0 && !alternatives.some((key) => Object.hasOwn(value, key))) {
        context.addIssue({
          code: "custom",
          path: [alternatives[0]!],
          message: t("validation:enter", { keys: alternatives.join(t("validation:or")) }),
        });
      }
    },
    // Also when an entry has mistakes, to show all of them at once.
    { when: () => true },
  );
}

/** The mistakes of the alternative with the type of the value explain best what is wrong. */
function buildAlternatives(options: Schema[]): z.ZodType {
  return z.any().superRefine((value, context) => {
    const option = options.find(({ type }) => type && TYPES[type]().safeParse(value).success);
    if (!option) {
      const names = options.flatMap(({ type }) => (type ? [typeName(type)] : []));
      context.addIssue({ code: "custom", message: t("validation:wrongType", { type: names.join(t("validation:or")) }) });
      return;
    }
    for (const { path, message } of toZod(option).safeParse(value).error?.issues ?? []) {
      context.addIssue({ code: "custom", path, message });
    }
  });
}

/** What is wrong with the name of an entry of `node`, a map such as `team.agents`. */
export function nameProblem(node: Schema, name: string): string | null {
  if (!node.propertyNames) return null;
  return toZod(node.propertyNames).safeParse(name).error?.issues[0]?.message ?? null;
}

type Path = (string | number)[];
type Report = (path: Path, message: string) => void;

const objectAt = (value: Json | undefined, key: string): JsonObject => {
  const child = isObject(value) ? value[key] : undefined;
  return isObject(child) ? child : {};
};
const isBlank = (value: Json | undefined) =>
  value === undefined || (typeof value === "string" && value.trim() === "");

interface TeamSection {
  path: string[];
  team: JsonObject;
}

/** The team in `team` and those in `teams`. */
function teamSections(config: JsonObject): { chat: TeamSection; named: TeamSection[] } {
  const teams = objectAt(config, "teams");
  return {
    chat: { path: ["team"], team: objectAt(config, "team") },
    named: Object.keys(teams).map((name) => ({ path: ["teams", name], team: objectAt(teams, name) })),
  };
}

/** `TeamConfig::parse` in src/team/mod.rs; for `team` it only runs in team mode. */
function teamRules(config: JsonObject, report: Report) {
  const { chat, named } = teamSections(config);
  if (chat.team.enabled === true) {
    // An incomplete lead is reported by the schema.
    if (chat.team.lead === undefined) report(["team", "lead", "prompt"], t("validation:team.lead"));
    teamMembers(chat, t("validation:team.member"), report);
  }
  for (const section of named) {
    // The schema reports missing members, but not an empty list.
    if (section.team.agents !== undefined) teamMembers(section, t("validation:team.memberNeeded"), report);
  }
}

function teamMembers({ path, team }: TeamSection, missing: string, report: Report) {
  const agents = objectAt(team, "agents");
  if (Object.keys(agents).length === 0) report([...path, "agents"], missing);
  const lead = objectAt(team, "lead").name;
  const leadName = typeof lead === "string" && !isBlank(lead) ? lead.trim() : "teamlead";
  if (Object.hasOwn(agents, leadName)) {
    report([...path, "agents", leadName], t("validation:team.nameTaken"));
  }
}

/** The agents of a team with their place in the config, the lead first. */
function teamAgents({ path, team }: TeamSection): { path: string[]; agent: JsonObject }[] {
  const members = objectAt(team, "agents");
  return [
    { path: [...path, "lead"], agent: objectAt(team, "lead") },
    ...Object.keys(members).map((name) => ({ path: [...path, "agents", name], agent: objectAt(members, name) })),
  ];
}

/** A server name stands for one server: see `own_servers` and `connect_own_servers` in src/team/mod.rs. */
function teamServerRules(config: JsonObject, report: Report) {
  const { chat, named } = teamSections(config);
  const shared = objectAt(config, "mcp_servers");
  for (const section of [...(chat.team.enabled === true ? [chat] : []), ...named]) {
    // Only one team works at a time in an agent, so the others may use the same name.
    const known = new Map<string, Json>();
    for (const { path, agent } of teamAgents(section)) {
      for (const [name, server] of Object.entries(objectAt(agent, "mcp_servers"))) {
        const at = [...path, "mcp_servers", name];
        if (Object.hasOwn(shared, name)) report(at, t("validation:team.serverShared"));
        else if (known.has(name) && !equal(known.get(name), server)) report(at, t("validation:team.serverTaken"));
        else known.set(name, server);
      }
    }
  }
}

function mcpRules(config: JsonObject, report: Report) {
  serverRules(objectAt(config, "mcp_servers"), ["mcp_servers"], report);
  const { chat, named } = teamSections(config);
  for (const { path, agent } of [chat, ...named].flatMap(teamAgents)) {
    serverRules(objectAt(agent, "mcp_servers"), [...path, "mcp_servers"], report);
  }
}

/** `McpServerConfig` in src/mcp/mod.rs and the manual endpoints in src/mcp/oauth.rs. */
function serverRules(servers: JsonObject, parent: string[], report: Report) {
  for (const [name, server] of Object.entries(servers)) {
    // With a command it is a stdio server and the other keys are ignored.
    if (!isObject(server) || server.command !== undefined || server.url === undefined) continue;
    const path = [...parent, name];
    const { oauth } = server;
    if (oauth === undefined || oauth === false) continue;
    if (Object.keys(objectAt(server, "headers")).some((key) => key.toLowerCase() === "authorization")) {
      report([...path, "oauth"], t("validation:oauth.header"));
    }
    if ((server.type ?? server.transport) === "sse") {
      report([...path, "oauth"], t("validation:oauth.sse"));
    }
    if (!isObject(oauth)) continue;
    const endpoints = ["authorization_endpoint", "token_endpoint"];
    const missing = endpoints.filter((key) => isBlank(oauth[key]));
    if (missing.length === 1) {
      const other = endpoints.find((key) => key !== missing[0]);
      report([...path, "oauth", missing[0]!], t("validation:oauth.together", { other }));
    }
    if (missing.length === 0 && isBlank(oauth.client_id)) {
      report([...path, "oauth", "client_id"], t("validation:oauth.clientId"));
    }
  }
}

/** `SapAdtConfig::from_args` in src/mcp/sap_adt/mod.rs. */
function sapRules(config: JsonObject, report: Report, environment: string[]) {
  const sap = objectAt(config, "sap_adt");
  if (sap.enabled !== true || config.mcp === false) return;
  for (const key of ["url", "user"]) {
    if (isBlank(sap[key]) && !environment.includes(`PERSUADER_SAP_ADT_${key.toUpperCase()}`)) {
      report(["sap_adt", key], t("validation:sap"));
    }
  }
}

/** The servers of `builtin_servers` in src/lsp/config.rs, which need no command. */
export const BUILT_IN_LANGUAGE_SERVERS = [
  "rust", "typescript", "abap", "python", "go", "c", "java", "csharp", "kotlin", "php", "ruby",
  "lua", "bash", "zig", "swift", "haskell", "elixir", "dart", "scala", "ocaml", "cds", "svelte",
  "yaml", "json", "css", "html", "terraform", "toml", "dockerfile",
];

/** `apply_config` in src/lsp/config.rs. */
function lspRules(config: JsonObject, report: Report) {
  if (config.lsp === false) return;
  for (const [name, server] of Object.entries(objectAt(config, "lsp_servers"))) {
    if (!isObject(server) || server.enabled === false) continue;
    if (BUILT_IN_LANGUAGE_SERVERS.includes(name)) continue;
    const path = ["lsp_servers", name];
    if (server.command === undefined) report([...path, "command"], t("validation:languageServer.command"));
    if (server.extensions === undefined && server.file_names === undefined) {
      report([...path, "extensions"], t("validation:languageServer.extensions"));
    }
  }
}

/** The agent profiles of a config by name. */
export const profileNames = (config: JsonObject) => Object.keys(objectAt(config, "profiles"));

/** `Profiles::start_with` in src/profiles.rs. */
function profileRules(config: JsonObject, report: Report, others: string[]) {
  const chosen = config["agent-profile"];
  if (typeof chosen !== "string") return;
  const name = chosen.trim();
  if (name === "" || name === "none" || profileNames(config).includes(name) || others.includes(name)) return;
  report(["agent-profile"], t("validation:profile", { name }));
}

const rules = (environment: string[], extensionProfiles: string[]) =>
  z.any().superRefine((config: JsonObject, context) => {
    const report: Report = (path, message) => context.addIssue({ code: "custom", path, message });
    teamRules(config, report);
    teamServerRules(config, report);
    profileRules(config, report, extensionProfiles);
    mcpRules(config, report);
    sapRules(config, report, environment);
    lspRules(config, report);
  });

const format = (path: PropertyKey[]): string =>
  path.reduce<string>(
    (text, part) =>
      typeof part === "number" ? `${text}[${part + 1}]` : text ? `${text}.${String(part)}` : String(part),
    "",
  );

function valueAt(value: Json | undefined, path: PropertyKey[]): Json | undefined {
  return path.reduce<Json | undefined>((current, part) => {
    if (Array.isArray(current)) return current[Number(part)];
    return isObject(current) && Object.hasOwn(current, part) ? current[String(part)] : undefined;
  }, value);
}

/** All mistakes of a whole config. `environment` names the variables that are set. */
export function validate(
  config: JsonObject,
  environment: string[] = [],
  extensionProfiles: string[] = [],
): Problem[] {
  return [toZod(schema), rules(environment, extensionProfiles)].flatMap((type) =>
    (type.safeParse(config).error?.issues ?? []).map(({ path, message }) => ({
      path: format(path),
      message,
      missing: valueAt(config, path) === undefined,
    })),
  );
}

/**
 * Problems of `config` on top of the files below it, as the CLI merges them.
 * `extensionProfiles`: agent profiles that are not in the config.
 */
export const problemsOf = (
  below: JsonObject,
  config: JsonObject,
  environment?: string[],
  extensionProfiles?: string[],
): Problem[] => validate(merge(below, config) as JsonObject, environment, extensionProfiles);

export const sameProblem = (a: Problem, b: Problem) => a.path === b.path && a.message === b.message;

/** Whether `path` is `parent` or in it. Names may contain dots, so both are compared as text. */
export const isWithin = (path: string, parent: string) =>
  path === parent || path.startsWith(`${parent}.`) || path.startsWith(`${parent}[`);
