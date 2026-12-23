// Whether the open folder is a persuader project, and the form that turns a Git
// repository into one. It writes nothing before the last step.
import { Button, ErrorSummary, Radio, Stepper, Table } from "@uxmichael/glut";
import { useEffect, useRef, useState } from "react";
import type { Layer, LayerId, Snapshot } from "./api";
import { isObject, schema, type JsonObject } from "./config";
import { Field, Form } from "./fields";
import { problemsOf, sameProblem } from "./validation";

/**
 * `configured`: the folder or its Git root has a config file; `repository`: a
 * Git repository without one; `folder`: neither. Null without a project.
 */
export type ProjectState = "configured" | "repository" | "folder";

export function projectState({ layers, repository }: Snapshot): ProjectState | null {
  const own = layers.filter((layer) => layer.id !== "user");
  if (own.length === 0) return null;
  if (own.some((layer) => layer.exists)) return "configured";
  return repository === null ? "folder" : "repository";
}

interface Step {
  title: string;
  heading: string;
  intro: string;
  /** The settings it asks for. */
  keys: string[];
}

const PROJECT: Step = {
  title: "Project",
  heading: "Set up this repository",
  intro:
    "This Git repository has no persuader config yet. The next steps create one. Everything you leave open follows your user config.",
  keys: [],
};
const REVIEW: Step = {
  title: "Review",
  heading: "Review and create",
  intro:
    "The file is created with these values. You can change them later under Settings, and commit the file to share it.",
  keys: [],
};
const STEPS: Step[] = [
  PROJECT,
  {
    title: "Model",
    heading: "Choose the model",
    intro: "Which model works on this project, and how it starts.",
    keys: ["model", "api-base", "chat-mode"],
  },
  {
    title: "Changes",
    heading: "Commits and tests",
    intro: "What happens after the model has changed files.",
    keys: ["auto-commits", "auto-test", "test-cmd"],
  },
  {
    title: "Context",
    heading: "Language and context",
    intro: "What the model knows about the project and how it answers.",
    keys: ["chat-language", "project-instructions", "memory", "rag"],
  },
  REVIEW,
];

/** Settings in `llm` that apply when the key itself is not set. */
const IN_LLM: Record<string, string> = { model: "model", "api-base": "base_url" };

const TARGETS: Partial<Record<LayerId, string>> = {
  repository: "Whole repository",
  project: "Only this folder",
};

export function Setup(props: {
  project: string;
  snapshot: Snapshot;
  draft: JsonObject;
  saving: boolean;
  onChange: (draft: JsonObject) => void;
  onCreate: (target: LayerId) => void;
  onSkip: () => void;
}) {
  const { project, snapshot, draft, saving, onChange, onCreate, onSkip } = props;
  const [index, setIndex] = useState(0);
  // Below the Git root there are two places for the file, the root comes first.
  const places = snapshot.layers.filter((layer) => layer.id !== "user");
  const [target, setTarget] = useState<LayerId>(places[0]?.id ?? "project");
  const file = places.find((layer) => layer.id === target);
  const step = STEPS[index]!;

  // Announces the new step and keeps the focus off the buttons that changed.
  const heading = useRef<HTMLHeadingElement>(null);
  const shown = useRef(index);
  useEffect(() => {
    if (shown.current !== index) heading.current?.focus();
    shown.current = index;
  }, [index]);

  const user = snapshot.layers.find((layer) => layer.id === "user")?.values ?? {};
  const { environment } = snapshot;
  const inherited = problemsOf(user, {}, environment);
  const problems = problemsOf(user, draft, environment)
    .filter((problem) => !inherited.some((other) => sameProblem(problem, other)))
    .map((problem) => ({ ...problem, quiet: false }));
  const context = { environment, shared: true, problems, reportInvalid: () => {} };

  const next = () => {
    if (problems.length > 0 || saving) return;
    if (step === REVIEW) onCreate(target);
    else setIndex(index + 1);
  };

  return (
    <form
      className="setup"
      aria-label="Set up project"
      onSubmit={(event) => {
        event.preventDefault();
        next();
      }}
    >
      <main>
        <Stepper
          steps={STEPS.map(({ title }) => title)}
          current={index}
          disabled={saving}
          onSelect={setIndex}
        />
        <h2 className="title-2" ref={heading} tabIndex={-1}>
          {step.heading}
        </h2>
        <p className="page-description">{step.intro}</p>
        {step === PROJECT && (
          <>
            <Table>
              <tbody>
                <tr>
                  <th scope="row">Folder</th>
                  <td>{project}</td>
                </tr>
                <tr>
                  <th scope="row">Git repository</th>
                  <td>{snapshot.repository}</td>
                </tr>
                <tr>
                  <th scope="row">New config file</th>
                  <td>{file?.path}</td>
                </tr>
              </tbody>
            </Table>
            {places.length > 1 && (
              <Places places={places} target={target} onChange={setTarget} />
            )}
          </>
        )}
        <Form.Provider value={context}>
          <fieldset disabled={saving}>
            {step.keys.map((key) => {
              const inLlm = IN_LLM[key];
              return (
                <Field
                  key={key}
                  name={key}
                  path={key}
                  node={schema.properties![key]!}
                  value={draft[key]}
                  lower={[
                    { label: "User config", value: user[key] },
                    ...(inLlm && isObject(user.llm)
                      ? [{ label: `llm.${inLlm}`, value: user.llm[inLlm] }]
                      : []),
                  ]}
                  upper={[]}
                  onChange={(value) => {
                    const { [key]: _, ...rest } = draft;
                    onChange(value === undefined ? rest : { ...rest, [key]: value });
                  }}
                />
              );
            })}
          </fieldset>
        </Form.Provider>
        {step === REVIEW && <Summary path={file?.path} draft={draft} />}
      </main>
      <footer>
        <Button variant="ghost" disabled={saving} onClick={onSkip}>
          Skip setup
        </Button>
        <div className="problems">
          <ErrorSummary
            items={problems.map(({ path }) => ({ id: path, label: path }))}
            onSelect={(path) => {
              const position = STEPS.findIndex(({ keys }) => keys.includes(path));
              if (position >= 0) setIndex(position);
            }}
          />
        </div>
        {index > 0 && (
          <Button disabled={saving} onClick={() => setIndex(index - 1)}>
            Back
          </Button>
        )}
        <Button type="submit" variant="primary" disabled={problems.length > 0 || saving}>
          {step === REVIEW ? "Create project" : "Next"}
        </Button>
      </footer>
    </form>
  );
}

function Places(props: {
  places: Layer[];
  target: LayerId;
  onChange: (target: LayerId) => void;
}) {
  return (
    <fieldset className="targets">
      <legend>The config applies to</legend>
      {props.places.map(({ id }) => (
        <Radio
          key={id}
          name="target"
          checked={id === props.target}
          onChange={() => props.onChange(id)}
        >
          {TARGETS[id]}
        </Radio>
      ))}
    </fieldset>
  );
}

function Summary({ path, draft }: { path: string | undefined; draft: JsonObject }) {
  // In the order of the steps, however the user went through them.
  const keys = STEPS.flatMap((step) => step.keys).filter((key) => Object.hasOwn(draft, key));
  return (
    <Table>
      <tbody>
        <tr>
          <th scope="row">New config file</th>
          <td>{path}</td>
        </tr>
        {keys.map((key) => (
          <tr key={key}>
            <th scope="row">{key}</th>
            <td>
              <code>{JSON.stringify(draft[key])}</code>
            </td>
          </tr>
        ))}
        <tr>
          <th scope="row">{keys.length > 0 ? "Everything else" : "All settings"}</th>
          <td>from your user config or the defaults</td>
        </tr>
      </tbody>
    </Table>
  );
}

/** A folder without config and Git. persuader works there, but commits nothing. */
export function NoProject({ onContinue }: { onContinue: () => void }) {
  return (
    <div className="setup">
      <main>
        <h2 className="title-2">This folder is not a project yet</h2>
        <p className="page-description">
          It has no .persuader.conf.json and is not in a Git repository. Run <code>git init</code>{" "}
          in the folder and come back to this window to set it up. You can also work without a
          project; the model's changes are then not committed.
        </p>
        <div>
          <Button onClick={onContinue}>Continue without project</Button>
        </div>
      </main>
    </div>
  );
}
