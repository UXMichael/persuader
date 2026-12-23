import { Badge, Button, ErrorSummary, Input, NavBar, Notice, Segment, SideNav } from "@uxmichael/glut";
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
  resolve,
  schema,
  type Json,
  type JsonObject,
} from "./config";
import { ChatView } from "./ChatView";
import { Field, Form, type FieldProblem } from "./fields";
import { KnowledgeView } from "./KnowledgeView";
import { addressesOf } from "./providers";
import { sections } from "./sections";
import { NoProject, projectState, Setup } from "./Setup";
import { isWithin, problemsOf, sameProblem, type Problem } from "./validation";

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
      <NavBar
        brand={
          <>
            <img className="brand-mark" src={logo} alt="" width={28} height={28} />
            persuader
          </>
        }
        label="Main"
        items={
          project && !settingUp
            ? [
                { value: "chat", label: "Chat" },
                { value: "knowledge", label: "Knowledge" },
                { value: "settings", label: `Settings${dirty ? " (unsaved)" : ""}` },
              ]
            : []
        }
        value={view}
        onChange={setView}
      >
        <div className="project">
          <span className="project-path" title={project ?? undefined}>
            {project ? <bdi>{project}</bdi> : "No project open"}
          </span>
          {state === "configured" && <Badge tone="ok">Project</Badge>}
          {state === "repository" && <Badge tone="warn">Not set up</Badge>}
          {state === "folder" && <Badge>No Git repository</Badge>}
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
      </NavBar>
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
          <Segment
            label="Config file"
            options={layers.map((other) => ({
              value: other.id,
              label: `${LABELS[other.id]}${changesOf(other, drafts).length > 0 ? " (unsaved)" : ""}`,
            }))}
            value={layer?.id ?? layerId}
            onChange={setLayerId}
          />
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
  // After an attempt to save, empty fields that need a value are marked, too.
  const [attempted, setAttempted] = useState(false);
  const [target, setTarget] = useState<string | null>(null);
  const layer = snapshot.layers[index]!;
  const draft = draftOf(layer, drafts);
  const original = normalize(layer.values);
  const readOnly = layer.error !== null;

  const below = snapshot.layers
    .slice(0, index)
    .reduce<JsonObject>((all, other) => merge(all, draftOf(other, drafts)) as JsonObject, {});
  const { environment } = snapshot;
  const existing = problemsOf(below, original, environment);
  const isOld = (problem: Problem) => existing.some((other) => sameProblem(problem, other));
  const found: Problem[] = [
    // Text that is not in the draft yet.
    ...Object.entries(invalid).map(([path, message]) => ({
      path,
      key: Object.keys(schema.properties!).find((key) => isWithin(path, key)) ?? "",
      message,
      missing: false,
    })),
    ...problemsOf(below, draft, environment),
  ];
  // Old mistakes are shown but do not keep the user from saving something else.
  const blocking = found.filter((problem) => problem.path in invalid || !isOld(problem));
  const problems: FieldProblem[] = found.map((problem) => ({
    ...problem,
    quiet: problem.missing && !attempted && !isOld(problem),
  }));
  const loud = problems.filter((problem) => !problem.quiet);
  const paths = [...new Set(loud.map((problem) => problem.path))].filter((path) => path !== "");
  const unknown = loud.filter((problem) => problem.path === "");

  const sources = (key: string, from: Layer[]) =>
    from.map((other) => ({ label: LABELS[other.id], value: draftOf(other, drafts)[key] }));

  // Without any `model`, llm.model names the model.
  const llm = merge(below, draft) as JsonObject;
  const llmModel = { label: "llm.model", value: isObject(llm.llm) ? llm.llm.model : undefined };

  const keys = useMemo(() => matching(query, section), [query, section]);
  const context = {
    environment: snapshot.environment,
    shared: layer.id !== "user",
    problems,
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

  const goTo = (path: string) => {
    const key = found.find((problem) => problem.path === path)?.key;
    const position = sections.findIndex(({ keys }) => key !== undefined && keys.includes(key));
    if (position < 0) return;
    props.onQuery("");
    props.onSection(position);
    setTarget(path);
  };
  useEffect(() => {
    if (target === null) return;
    showField(target);
    setTarget(null);
  }, [target]);

  const save = () => {
    const first = blocking[0];
    if (first) {
      setAttempted(true);
      goTo(first.path);
    } else {
      setAttempted(false);
      props.onSave();
    }
  };

  return (
    <>
      <div className="settings">
        <nav aria-label="Settings">
          <Input
            type="search"
            aria-label="Search settings"
            placeholder="Search settings"
            value={query}
            onChange={(event) => props.onQuery(event.target.value)}
          />
          <SideNav
            items={sections.map(({ title, keys }, position) => ({
              value: position,
              label: title,
              errors: paths.filter((path) =>
                loud.some((problem) => problem.path === path && keys.includes(problem.key)),
              ).length,
            }))}
            value={query === "" ? section : null}
            onChange={(position) => {
              props.onQuery("");
              props.onSection(position);
            }}
          />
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
          {unknown.length > 0 && (
            <Notice kind="danger" title="This file has unknown settings">
              {unknown.map(({ message }) => message).join(" ")}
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
        <div className="problems">
          <ErrorSummary items={paths.map((path) => ({ id: path, label: path }))} onSelect={goTo} />
        </div>
        <span>
          {changeCount === 0
            ? "No unsaved changes"
            : `${changeCount} unsaved ${changeCount === 1 ? "change" : "changes"}`}
        </span>
        <Button
          disabled={(changeCount === 0 && Object.keys(invalid).length === 0) || props.saving}
          onClick={props.onDiscard}
        >
          Discard
        </Button>
        <Button
          variant="primary"
          disabled={
            (changeCount === 0 && Object.keys(invalid).length === 0) || readOnly || props.saving
          }
          onClick={save}
        >
          Save
        </Button>
      </footer>
    </>
  );
}

/** Opens what the field at `path`, or the closest one around it, is in and focuses it. */
function showField(path: string) {
  let closest: HTMLElement | null = null;
  for (const element of document.querySelectorAll<HTMLElement>(".settings [data-path]")) {
    const own = element.dataset.path!;
    if (isWithin(path, own) && own.length > (closest?.dataset.path!.length ?? 0)) closest = element;
  }
  if (!closest) return;
  for (let parent = closest.closest("details"); parent; parent = parent.parentElement?.closest("details") ?? null) {
    parent.open = true;
  }
  closest.scrollIntoView?.({ block: "center" });
  const control =
    closest.querySelector<HTMLElement>("input, textarea, select") ?? closest.querySelector("button");
  control?.focus({ preventScroll: true });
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
