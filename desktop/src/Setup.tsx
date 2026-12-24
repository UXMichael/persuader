// Whether the open folder is a persuader project, and the form that turns a Git
// repository into one. It writes nothing before the last step.
import { Button, ErrorSummary, Radio, Stepper, Table } from "@uxmichael/glut";
import { useEffect, useRef, useState } from "react";
import type { Layer, LayerId, Snapshot } from "./api";
import { isObject, schema, type JsonObject } from "./config";
import { Field, Form } from "./fields";
import { Trans, useTexts } from "./i18n";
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
  /** Its texts in locales/<language>/setup.json. */
  id: "project" | "model" | "changes" | "context" | "review";
  /** The settings it asks for. */
  keys: string[];
}

const PROJECT: Step = {
  id: "project",
  keys: [],
};
const REVIEW: Step = {
  id: "review",
  keys: [],
};
const STEPS: Step[] = [
  PROJECT,
  {
    id: "model",
    keys: ["model", "api-base", "chat-mode"],
  },
  {
    id: "changes",
    keys: ["auto-commits", "auto-test", "test-cmd"],
  },
  {
    id: "context",
    keys: ["chat-language", "project-instructions", "memory", "rag"],
  },
  REVIEW,
];

/** Settings in `llm` that apply when the key itself is not set. */
const IN_LLM: Record<string, string> = { model: "model", "api-base": "base_url" };

export function Setup(props: {
  project: string;
  snapshot: Snapshot;
  draft: JsonObject;
  saving: boolean;
  onChange: (draft: JsonObject) => void;
  onCreate: (target: LayerId) => void;
  onSkip: () => void;
}) {
  const t = useTexts();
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
      aria-label={t("setup:label")}
      onSubmit={(event) => {
        event.preventDefault();
        next();
      }}
    >
      <main>
        <Stepper
          steps={STEPS.map(({ id }) => t(`setup:${id}.title`))}
          current={index}
          disabled={saving}
          onSelect={setIndex}
        />
        <h2 className="title-2" ref={heading} tabIndex={-1}>
          {t(`setup:${step.id}.heading`)}
        </h2>
        <p className="page-description">{t(`setup:${step.id}.intro`)}</p>
        {step === PROJECT && (
          <>
            <Table>
              <tbody>
                <tr>
                  <th scope="row">{t("setup:folder")}</th>
                  <td>{project}</td>
                </tr>
                <tr>
                  <th scope="row">{t("setup:repository")}</th>
                  <td>{snapshot.repository}</td>
                </tr>
                <tr>
                  <th scope="row">{t("setup:file")}</th>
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
                    { label: t("settings:file.user"), value: user[key] },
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
          {t("setup:skip")}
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
            {t("back")}
          </Button>
        )}
        <Button type="submit" variant="primary" disabled={problems.length > 0 || saving}>
          {step === REVIEW ? t("setup:create") : t("next")}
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
  const t = useTexts();
  return (
    <fieldset className="targets">
      <legend>{t("setup:target.label")}</legend>
      {props.places.map(({ id }) => (
        <Radio
          key={id}
          name="target"
          checked={id === props.target}
          onChange={() => props.onChange(id)}
        >
          {id !== "user" && t(`setup:target.${id}`)}
        </Radio>
      ))}
    </fieldset>
  );
}

function Summary({ path, draft }: { path: string | undefined; draft: JsonObject }) {
  const t = useTexts();
  // In the order of the steps, however the user went through them.
  const keys = STEPS.flatMap((step) => step.keys).filter((key) => Object.hasOwn(draft, key));
  return (
    <Table>
      <tbody>
        <tr>
          <th scope="row">{t("setup:file")}</th>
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
          <th scope="row">{keys.length > 0 ? t("setup:rest") : t("setup:all")}</th>
          <td>{t("setup:inherited")}</td>
        </tr>
      </tbody>
    </Table>
  );
}

/** A folder without config and Git. persuader works there, but commits nothing. */
export function NoProject({ onContinue }: { onContinue: () => void }) {
  const t = useTexts();
  return (
    <div className="setup">
      <main>
        <h2 className="title-2">{t("setup:noProject.title")}</h2>
        <p className="page-description">
          <Trans t={t} i18nKey="setup:noProject.text" components={{ code: <code /> }} />
        </p>
        <div>
          <Button onClick={onContinue}>{t("setup:noProject.continue")}</Button>
        </div>
      </main>
    </div>
  );
}
