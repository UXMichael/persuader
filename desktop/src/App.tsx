import logo from "../app-icon.svg";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AgentBar, useAgent } from "./agent";
import {
  chooseFolder,
  confirmDiscard,
  guardClose,
  loadConfig,
  saveConfig,
  type Layer,
  type LayerId,
  type Snapshot,
} from "./api";
import {
  describe,
  diff,
  isObject,
  merge,
  normalize,
  problemsOf,
  resolve,
  schema,
  type Json,
  type JsonObject,
} from "./config";
import { ChatView } from "./ChatView";
import { Field, Form } from "./fields";
import { KnowledgeView } from "./KnowledgeView";
import { addressesOf } from "./providers";
import { sections } from "./sections";
import { NoProject, projectState, Setup } from "./Setup";
import { Button, Notice } from "./ui";

const LABELS: Record<LayerId, string> = {
  user: "User config",
  repository: "Repository config",
  project: "Project config",
};
const PROJECT_KEY = "persuader.project";
/** Folders the user does not want to set up. */
const SKIPPED_KEY = "persuader.setup-skipped";

function skippedFolders(): string[] {
  try {
    const stored: unknown = JSON.parse(localStorage.getItem(SKIPPED_KEY) ?? "[]");
    return Array.isArray(stored) ? stored.filter((item) => typeof item === "string") : [];
  } catch {
    return [];
  }
}

type Drafts = Partial<Record<LayerId, JsonObject>>;

export function App() {
  const [project, setProject] = useState(() => localStorage.getItem(PROJECT_KEY));
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [drafts, setDrafts] = useState<Drafts>({});
  const [layerId, setLayerId] = useState<LayerId>("user");
  const [section, setSection] = useState(0);
  const [query, setQuery] = useState("");
  const [error, setError] = useState<{ title: string; text: string } | null>(null);
  const [saving, setSaving] = useState(false);
  const [invalid, setInvalid] = useState<Record<string, string>>({});
  // Remounts the fields when their text has to follow the file again.
  const [revision, setRevision] = useState(0);

  const [skipped, setSkipped] = useState(skippedFolders);
  const [setupDraft, setSetupDraft] = useState<JsonObject>({});

  const agent = useAgent();
  const [view, setView] = useState<"chat" | "knowledge" | "settings">("chat");
  const state = project !== null && snapshot ? projectState(snapshot) : null;
  const settingUp =
    project !== null && state !== null && state !== "configured" && !skipped.includes(project);
  const chatting = project !== null && !settingUp && view === "chat";
  const configuring = project === null || (!settingUp && view === "settings");

  const layers = snapshot?.layers ?? [];
  const dirty = layers.some((layer) => changesOf(layer, drafts).length > 0);
  const dirtyRef = useRef(dirty);
  dirtyRef.current =
    dirty || Object.keys(invalid).length > 0 || Object.keys(setupDraft).length > 0;

  const reportInvalid = useCallback((path: string, message: string | null) => {
    setInvalid((current) => {
      if (message === null && !(path in current)) return current;
      const { [path]: _, ...rest } = current;
      return message === null ? rest : { ...rest, [path]: message };
    });
  }, []);

  const load = useCallback(async (folder: string | null) => {
    try {
      const next = await loadConfig(folder);
      setSnapshot(next);
      setDrafts({});
      setRevision((current) => current + 1);
      setError(null);
      return true;
    } catch (reason) {
      setError({ title: "Could not read the config", text: String(reason) });
      return false;
    }
  }, []);

  useEffect(() => {
    void (async () => {
      const folder = localStorage.getItem(PROJECT_KEY);
      if ((await load(folder)) || folder === null) return;
      // The remembered project is gone; the user config still opens.
      localStorage.removeItem(PROJECT_KEY);
      setProject(null);
      await load(null);
    })();
  }, [load]);

  // Pick up edits made in an editor, but never over unsaved changes.
  useEffect(() => {
    const refresh = () => {
      if (!dirtyRef.current) void load(project);
    };
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [load, project]);

  useEffect(() => {
    const unlisten = guardClose(() => dirtyRef.current);
    return () => void unlisten.then((stop) => stop());
  }, []);

  const openProject = async (folder: string | null) => {
    if (dirtyRef.current && !(await confirmDiscard())) return;
    if (!(await load(folder))) return;
    if (folder !== project) {
      void agent.stop();
      agent.clear();
    }
    setProject(folder);
    setSetupDraft({});
    setLayerId(folder === null ? "user" : "project");
    if (folder === null) localStorage.removeItem(PROJECT_KEY);
    else localStorage.setItem(PROJECT_KEY, folder);
  };

  const index = Math.max(0, layers.findIndex((layer) => layer.id === layerId));
  const layer = layers[index];
  const changes = layer ? changesOf(layer, drafts) : [];

  const save = async () => {
    if (!layer) return;
    setSaving(true);
    try {
      const next = await saveConfig(project, layer.id, changes);
      const saved = next.layers.find((other) => other.id === layer.id);
      // Other files keep the state their unsaved changes are based on.
      setSnapshot({
        ...next,
        layers: layers.map((other) => (other.id === layer.id && saved ? saved : other)),
      });
      setDrafts(({ [layer.id]: _, ...rest }) => rest);
      agent.configChanged();
      setError(null);
    } catch (reason) {
      setError({ title: "Could not save the config", text: String(reason) });
    } finally {
      setSaving(false);
    }
  };

  const skipSetup = (skip: boolean) => {
    if (project === null) return;
    const next = skipped.filter((folder) => folder !== project);
    if (skip) next.push(project);
    setSkipped(next);
    localStorage.setItem(SKIPPED_KEY, JSON.stringify(next));
    setSetupDraft({});
  };

  const startSetup = async () => {
    // The setup writes a file that unsaved settings may be based on.
    if (dirtyRef.current && !(await confirmDiscard())) return;
    setDrafts({});
    setRevision((current) => current + 1);
    skipSetup(false);
  };

  const createProject = async (target: LayerId) => {
    setSaving(true);
    try {
      // The link to the schema also creates the file when nothing else is set.
      const changes = diff({}, { $schema: schema.$id!, ...setupDraft });
      setSnapshot(await saveConfig(project, target, changes));
      skipSetup(false);
      setLayerId(target);
      setView("chat");
      agent.configChanged();
      setError(null);
    } catch (reason) {
      setError({ title: "Could not set up the project", text: String(reason) });
    } finally {
      setSaving(false);
    }
  };

  const discard = () => {
    if (!layer) return;
    setDrafts(({ [layer.id]: _, ...rest }) => rest);
    setRevision((current) => current + 1);
  };

  return (
    <div className="app g-root">
      <header className="g-nav">
        <span className="g-nav__brand">
          <img className="brand-mark" src={logo} alt="" width={28} height={28} />
          persuader
        </span>
        {project && !settingUp && (
          <nav className="g-nav__links" aria-label="Main">
            <button
              type="button"
              className="g-nav__link"
              aria-current={chatting ? "page" : undefined}
              onClick={() => setView("chat")}
            >
              Chat
            </button>
            <button
              type="button"
              className="g-nav__link"
              aria-current={view === "knowledge" ? "page" : undefined}
              onClick={() => setView("knowledge")}
            >
              Knowledge
            </button>
            <button
              type="button"
              className="g-nav__link"
              aria-current={configuring ? "page" : undefined}
              onClick={() => setView("settings")}
            >
              Settings{dirty && " (unsaved)"}
            </button>
          </nav>
        )}
        <div className="project">
          <span className="project-path" title={project ?? undefined}>
            {project ? <bdi>{project}</bdi> : "No project open"}
          </span>
          {state === "configured" && <span className="g-badge g-badge--ok">Project</span>}
          {state === "repository" && <span className="g-badge g-badge--warn">Not set up</span>}
          {state === "folder" && <span className="g-badge">No Git repository</span>}
          {state === "repository" && !settingUp && (
            <Button small onClick={startSetup}>
              Set up project
            </Button>
          )}
          <Button small onClick={async () => {
            const folder = await chooseFolder();
            if (folder) await openProject(folder);
          }}>
            Open project
          </Button>
          {project && (
            <Button small variant="ghost" onClick={() => openProject(null)}>
              Close project
            </Button>
          )}
        </div>
      </header>
      {project && !(settingUp && agent.status.state === "stopped") && (
        <AgentBar
          agent={agent}
          project={project}
          onReview={
            chatting
              ? undefined
              : () => {
                  if (settingUp) skipSetup(true);
                  setView("chat");
                }
          }
        />
      )}
      {error && (
        <div className="notices">
          <Notice kind="danger" title={error.title}>
            {error.text}
          </Notice>
        </div>
      )}
      {project && <ChatView key={project} agent={agent} project={project} hidden={!chatting} />}
      {project && (
        <KnowledgeView key={`knowledge ${project}`} agent={agent} hidden={settingUp || view !== "knowledge"} />
      )}
      {settingUp && state === "folder" && <NoProject onContinue={() => skipSetup(true)} />}
      {settingUp && state === "repository" && snapshot && (
        <Setup
          key={`setup ${project}`}
          project={project}
          snapshot={snapshot}
          draft={setupDraft}
          saving={saving}
          onChange={setSetupDraft}
          onCreate={createProject}
          onSkip={() => skipSetup(true)}
        />
      )}
      {configuring && (
        <div className="layers">
          <div className="g-segment" role="group" aria-label="Config file">
          {layers.map((other) => (
            <button
              type="button"
              key={other.id}
              aria-pressed={other === layer}
              onClick={() => setLayerId(other.id)}
            >
              {LABELS[other.id]}
              {changesOf(other, drafts).length > 0 && " (unsaved)"}
            </button>
          ))}
          </div>
        </div>
      )}
      {configuring && layer && snapshot && (
        <Editor
          key={`${layer.id}-${revision}`}
          snapshot={snapshot}
          index={index}
          drafts={drafts}
          section={section}
          query={query}
          onSection={setSection}
          onQuery={setQuery}
          reportInvalid={reportInvalid}
          onChange={(draft) => setDrafts((current) => ({ ...current, [layer.id]: draft }))}
          changeCount={changes.length}
          invalid={invalid}
          saving={saving}
          onSave={save}
          onDiscard={discard}
        />
      )}
    </div>
  );
}

const draftOf = (layer: Layer, drafts: Drafts) => drafts[layer.id] ?? normalize(layer.values);
const changesOf = (layer: Layer, drafts: Drafts) => diff(layer.values, draftOf(layer, drafts));

function Editor(props: {
  snapshot: Snapshot;
  index: number;
  drafts: Drafts;
  section: number;
  query: string;
  onSection: (section: number) => void;
  onQuery: (query: string) => void;
  reportInvalid: (path: string, message: string | null) => void;
  onChange: (draft: JsonObject) => void;
  changeCount: number;
  invalid: Record<string, string>;
  saving: boolean;
  onSave: () => void;
  onDiscard: () => void;
}) {
  const { snapshot, index, drafts, section, query, invalid, changeCount, reportInvalid } = props;
  const layer = snapshot.layers[index]!;
  const draft = draftOf(layer, drafts);
  const original = normalize(layer.values);
  const readOnly = layer.error !== null;

  const below = snapshot.layers
    .slice(0, index)
    .reduce<JsonObject>((all, other) => merge(all, draftOf(other, drafts)) as JsonObject, {});
  const problems = problemsOf(below, draft);
  const existing = new Set(problemsOf(below, original).map((item) => `${item.path} ${item.message}`));
  const invalidInputs = Object.entries(invalid).map(([path, message]) => ({ path, message }));
  // Old mistakes are shown but do not keep the user from saving something else.
  const blocked =
    invalidInputs.length > 0 ||
    problems.some((item) => !existing.has(`${item.path} ${item.message}`));

  const sources = (key: string, from: Layer[]) =>
    from.map((other) => ({ label: LABELS[other.id], value: draftOf(other, drafts)[key] }));

  // Without any `model`, llm.model names the model.
  const llm = merge(below, draft) as JsonObject;
  const llmModel = { label: "llm.model", value: isObject(llm.llm) ? llm.llm.model : undefined };

  const keys = useMemo(() => matching(query, section), [query, section]);
  const context = {
    environment: snapshot.environment,
    shared: layer.id !== "user",
    reportInvalid,
    llm: {
      apiKey: llm["api-key"],
      apiBase: llm["api-base"],
      overridden: llm.model !== undefined || snapshot.environment.includes("PERSUADER_MODEL"),
      addresses: addressesOf(snapshot.layers.find(({ id }) => id === "user")?.values ?? {}),
    },
  };

  const change = (key: string, value: Json | undefined) => {
    const next = { ...draft };
    if (value !== undefined) next[key] = value;
    // Keep an emptied section of the file: it may hold commented-out examples.
    else if (isObject(original[key])) next[key] = {};
    else delete next[key];
    props.onChange(next);
  };

  return (
    <>
      <div className="settings">
        <nav aria-label="Settings">
          <input
            type="search"
            className="g-input"
            aria-label="Search settings"
            placeholder="Search settings"
            value={query}
            onChange={(event) => props.onQuery(event.target.value)}
          />
          <ul className="g-sidenav">
            {sections.map(({ title }, position) => (
              <li key={title}>
                <button
                  type="button"
                  aria-current={query === "" && position === section ? "page" : undefined}
                  onClick={() => {
                    props.onQuery("");
                    props.onSection(position);
                  }}
                >
                  {title}
                </button>
              </li>
            ))}
          </ul>
        </nav>
        <main key={query === "" ? section : "search"}>
          <h2 className="title-2">{query === "" ? sections[section]?.title : "Search results"}</h2>
          <p className="path">
            {layer.path}
            {!layer.exists && " (created when you save)"}
          </p>
          {layer.error && (
            <Notice kind="danger" title="This file cannot be read">
              {layer.error}
            </Notice>
          )}
          <Form.Provider value={context}>
            <fieldset disabled={readOnly || props.saving}>
              {keys.map((key) => (
                <Field
                  key={key}
                  name={key}
                  path={key}
                  node={schema.properties![key]!}
                  value={draft[key]}
                  lower={[
                    ...sources(key, snapshot.layers.slice(0, index).reverse()),
                    ...(key === "model" ? [llmModel] : []),
                  ]}
                  upper={sources(key, snapshot.layers.slice(index + 1).reverse())}
                  onChange={(value) => change(key, value)}
                />
              ))}
              {keys.includes("sap_adt") && (
                <p className="description">
                  The password is only read from the environment variable PERSUADER_SAP_ADT_PASSWORD
                  (currently{" "}
                  {snapshot.environment.includes("PERSUADER_SAP_ADT_PASSWORD") ? "set" : "not set"}{" "}
                  for this app).
                </p>
              )}
            </fieldset>
          </Form.Provider>
          {keys.length === 0 && <p>No setting matches “{query}”.</p>}
        </main>
      </div>
      <footer>
        <div className="problems" role="status">
          {[...invalidInputs, ...problems].map(({ path, message }) => (
            <p className="error" key={`${path} ${message}`}>
              <strong>{path}</strong> {message}
            </p>
          ))}
        </div>
        <span>
          {changeCount === 0
            ? "No unsaved changes"
            : `${changeCount} unsaved ${changeCount === 1 ? "change" : "changes"}`}
        </span>
        <Button
          disabled={(changeCount === 0 && invalidInputs.length === 0) || props.saving}
          onClick={props.onDiscard}
        >
          Discard
        </Button>
        <Button
          variant="primary"
          disabled={changeCount === 0 || blocked || readOnly || props.saving}
          onClick={props.onSave}
        >
          Save
        </Button>
      </footer>
    </>
  );
}

/** The keys of the section, or of all sections that match the search. */
function matching(query: string, section: number): string[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length === 0) return sections[section]?.keys ?? [];
  return sections
    .flatMap(({ keys }) => keys)
    .filter((key) => {
      const text = `${key} ${describe(resolve(schema.properties![key]!))}`.toLowerCase();
      return words.every((word) => text.includes(word));
    });
}
