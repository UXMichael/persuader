import { describe as suite, expect, test } from "vitest";
import lspSource from "../../src/lsp/config.rs?raw";
import { schema, type JsonObject } from "./config";
import { BUILT_IN_LANGUAGE_SERVERS, isWithin, nameProblem, problemsOf, validate } from "./validation";

const messages = (config: JsonObject, environment?: string[]) =>
  validate(config, environment).map(({ path, message }) => `${path}: ${message}`);

test("accepts what persuader accepts", () => {
  expect(
    messages({
      read: "README.md",
      "context-compaction-threshold": 1,
      mcp_servers: {
        docs: { url: "https://example.com", oauth: { scopes: "a b" } },
        local: { command: "npx", oauth: true, headers: { Authorization: "x" } },
      },
      lsp_servers: {
        rust: { settings: { any: [1] } },
        own: { command: "x", file_names: ["X"] },
        off: { enabled: false },
      },
      team: { enabled: true, lead: { prompt: "plan" }, agents: { "rust_dev-1": { prompt: "code" } } },
    }),
  ).toEqual([]);
});

test("explains all mistakes at once, each at its field", () => {
  expect(
    messages({
      "map-tokens": -1,
      "lsp-timeout": 1.5,
      "context-compaction-threshold": 0,
      "chat-mode": "chat",
      "api-base": "localhost:1234",
      read: ["a", 1],
      stream: "yes",
      file: 3,
      typo: 1,
      mcp_servers: { docs: { oauth: { redirect_port: 70000 } } },
      team: { agents: { "Rust developer": {}, reviewer: { prompt: " " } } },
    }).sort(),
  ).toEqual(
    [
      "map-tokens: Must be at least 0.",
      "lsp-timeout: Must be a whole number.",
      "context-compaction-threshold: Must be greater than 0.",
      "chat-mode: Must be one of code, ask, architect.",
      "api-base: Must be an address that starts with http:// or https://.",
      "read[2]: Must be text.",
      "stream: Must be on or off.",
      "file: Must be text or a list.",
      ": “typo” is not a known key.",
      "mcp_servers.docs.command: Enter command or url.",
      "mcp_servers.docs.oauth.redirect_port: Must be at most 65535.",
      "team.agents.Rust developer: May only contain letters, digits, _ and -.",
      "team.agents.Rust developer.prompt: This is required.",
      "team.agents.reviewer.prompt: Must not be empty.",
    ].sort(),
  );
});

test("tells values nobody has entered from wrong ones", () => {
  const found = validate({ team: { agents: { a: {}, "b c": { prompt: "x" } } } });
  expect(found.map(({ path, missing }) => [path, missing])).toEqual([
    ["team.agents.a.prompt", true],
    ["team.agents.b c", false],
  ]);
});

suite("rules across keys", () => {
  test("a chat can only start with a profile that exists", () => {
    const profiles = { reviewer: { mode: "ask" } };
    expect(messages({ "agent-profile": "reviewer", profiles })).toEqual([]);
    expect(messages({ "agent-profile": "none" })).toEqual([]);
    expect(messages({ "agent-profile": "other", profiles })).toEqual([
      "agent-profile: There is no agent profile “other”.",
    ]);
    expect(messages({ profiles: { none: {} } })).toHaveLength(1);
  });

  test("team mode needs a lead and members with other names", () => {
    expect(messages({ team: { enabled: false } })).toEqual([]);
    expect(messages({ team: { enabled: true } })).toEqual([
      "team.lead.prompt: Team mode needs a team lead.",
      "team.agents: Team mode needs at least one member.",
    ]);
    const agents = { teamlead: { prompt: "x" } };
    expect(messages({ team: { enabled: true, lead: { prompt: "x" }, agents } })).toEqual([
      "team.agents.teamlead: The team lead already has this name.",
    ]);
    expect(messages({ team: { enabled: true, lead: { name: "boss", prompt: "x" }, agents } })).toEqual([]);
  });

  test("other teams are checked without team mode", () => {
    const teams = (team: JsonObject) => messages({ teams: { web: team } });
    expect(teams({ lead: { prompt: "x" }, agents: { coder: { prompt: "y" } } })).toEqual([]);
    expect(teams({ lead: { prompt: "x" }, agents: {} })).toEqual([
      "teams.web.agents: A team needs at least one member.",
    ]);
    expect(teams({ lead: { name: "coder", prompt: "x" }, agents: { coder: { prompt: "y" } } })).toEqual([
      "teams.web.agents.coder: The team lead already has this name.",
    ]);
    expect(messages({ teams: { default: { lead: { prompt: "x" }, agents: { a: { prompt: "y" } } } } })).toEqual([
      "teams.default: May only contain letters, digits, _ and -, and must not be default.",
    ]);
  });

  test("a name of an MCP server stands for one server in the whole team", () => {
    const team = (shared: JsonObject, a: JsonObject, b: JsonObject) =>
      messages({
        mcp_servers: shared,
        team: {
          enabled: true,
          lead: { prompt: "x" },
          agents: { a: { prompt: "x", mcp_servers: a }, b: { prompt: "x", mcp_servers: b } },
        },
      });
    const server = { command: "db", args: ["test"] };
    expect(team({ wiki: { command: "w" } }, { db: server }, { db: server })).toEqual([]);
    expect(team({ wiki: { command: "w" } }, { wiki: server }, {})).toEqual([
      "team.agents.a.mcp_servers.wiki: The shared MCP servers already have this name. Choose another one.",
    ]);
    expect(team({}, { db: server }, { db: { command: "db", args: ["live"] } })).toEqual([
      "team.agents.b.mcp_servers.db: Another agent has a different MCP server with this name. Choose another one.",
    ]);
    expect(team({}, { s: { url: "https://x", oauth: true, type: "sse" } }, {})).toEqual([
      "team.agents.a.mcp_servers.s.oauth: OAuth does not work with the sse transport.",
    ]);
  });

  test("OAuth of an MCP server", () => {
    const server = (value: JsonObject) => messages({ mcp_servers: { s: { url: "https://x", ...value } } });
    expect(server({ oauth: true, headers: { authorization: "x" }, type: "sse" })).toEqual([
      "mcp_servers.s.oauth: Use either OAuth or an Authorization header.",
      "mcp_servers.s.oauth: OAuth does not work with the sse transport.",
    ]);
    expect(server({ oauth: false, type: "sse" })).toEqual([]);
    expect(server({ oauth: { token_endpoint: "https://t" } })).toEqual([
      "mcp_servers.s.oauth.authorization_endpoint: Required together with token_endpoint.",
    ]);
    expect(
      server({ oauth: { token_endpoint: "https://t", authorization_endpoint: "https://a" } }),
    ).toEqual(["mcp_servers.s.oauth.client_id: Required when the endpoints are set."]);
  });

  test("SAP ADT takes the address and user from the environment, too", () => {
    const config = { sap_adt: { enabled: true, url: "https://sap" } };
    expect(messages(config)).toEqual(["sap_adt.user: Required when SAP ADT is on."]);
    expect(messages(config, ["PERSUADER_SAP_ADT_USER"])).toEqual([]);
  });

  test("a new language server needs a command and files", () => {
    expect(messages({ lsp_servers: { own: {} } })).toEqual([
      "lsp_servers.own.command: A new server needs a command.",
      "lsp_servers.own.extensions: A new server needs extensions or file_names.",
    ]);
  });
});

test("the built-in language servers are those of persuader", () => {
  const source = lspSource.slice(
    lspSource.indexOf("pub fn builtin_servers"),
    lspSource.indexOf("pub fn apply_config"),
  );
  const names = [...source.matchAll(/ServerSpec::new\(\s*"([^"]+)"/g)].map((match) => match[1]);
  expect([...BUILT_IN_LANGUAGE_SERVERS].sort()).toEqual(names.sort());
});

test("values of the files below count", () => {
  const below = { team: { agents: { a: { prompt: "x" } } } };
  expect(problemsOf(below, { team: { agents: { a: { mode: "ask" } } } })).toEqual([]);
});

test("names are checked before an entry is added", () => {
  const agents = schema.properties!.team!.properties!.agents!;
  expect(nameProblem(agents, "Rust developer")).toBe("May only contain letters, digits, _ and -.");
  expect(nameProblem(agents, "rust-developer")).toBeNull();
  expect(nameProblem(schema.properties!.mcp_servers!, "any name")).toBeNull();
});

test("paths contain their parts, not names that start the same", () => {
  expect(isWithin("read[2]", "read")).toBe(true);
  expect(isWithin("team.agents", "team")).toBe(true);
  expect(isWithin("lsp-timeout", "lsp")).toBe(false);
});
