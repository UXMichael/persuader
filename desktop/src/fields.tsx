// Form fields generated from the config schema. A field edits the value one
// config file sets; `undefined` means the file does not set it and the value of
// a lower layer or the default applies.
import { Badge, Button, Disclosure, FieldError, Input, Rule, RuleList, Select, Textarea } from "@uxmichael/glut";
import { createContext, useContext, useEffect, useId, useRef, useState, type ReactNode } from "react";
import {
  describe,
  environmentVariable,
  equal,
  isObject,
  merge,
  resolve,
  schema,
  type Json,
  type JsonObject,
  type Schema,
} from "./config";
import { t, useTexts } from "./i18n";
import { LibraryModelInput, type LibraryState } from "./library";
import { ModelFields } from "./model";
import { isWithin, nameProblem, type Problem } from "./validation";

/** A problem as the form shows it. */
export interface FieldProblem extends Problem {
  /** Only shown after the user was in the field: nobody has filled it in yet. */
  quiet: boolean;
}

/** The same key in another config file. */
export interface Source {
  label: string;
  value: Json | undefined;
}

export interface FormContext {
  environment: string[];
  /** The file may be committed, so secrets do not belong there. */
  shared: boolean;
  /** What is wrong; every field shows its own. */
  problems: FieldProblem[];
  /** Reports text that is no valid value yet (null: resolved). */
  reportInvalid: (path: string, message: string | null) => void;
  /** The models to choose from; without them their names are typed. */
  library?: LibraryState;
  /** What outside of the `llm` object decides about its model; for forms that show it. */
  llm?: LlmContext;
}

export interface LlmContext {
  /** `api-key` and `api-base`, which win over `api_key` and `base_url`. */
  apiKey?: Json;
  apiBase?: Json;
  /** Whether the option `model` or its variable wins over `llm.model`. */
  overridden: boolean;
  /** Addresses of LLM servers that the saved user config names. */
  addresses: string[];
}

export const Form = createContext<FormContext>({
  environment: [],
  shared: false,
  problems: [],
  reportInvalid: () => {},
});

/** The attributes that connect a control to the frame around it. */
const Attributes = createContext<{ "aria-describedby"?: string; "aria-invalid"?: true }>({});
export const useAttributes = () => useContext(Attributes);

export interface FieldProps {
  name: string;
  path: string;
  node: Schema;
  value: Json | undefined;
  /** Files with lower and higher precedence, highest first. */
  lower: Source[];
  upper: Source[];
  onChange: (value: Json | undefined) => void;
}

const child = (sources: Source[], key: string): Source[] =>
  sources.map(({ label, value }) => ({ label, value: isObject(value) ? value[key] : undefined }));

export const firstSet = (sources: Source[]) => sources.find(({ value }) => value !== undefined);

const isSecret = (name: string) => /^(api[-_]key|secret_access_key|session_token)$/.test(name);
const mayBeSecret = (name: string) => /key|token|secret|password|authorization|cookie/i.test(name);

function show(value: Json | undefined): string {
  if (value === undefined || value === null) return "";
  if (typeof value === "boolean") return value ? t("settings:field.on") : t("settings:field.off");
  if (Array.isArray(value) && value.every((item) => typeof item !== "object")) {
    return value.join(", ");
  }
  return typeof value === "object" ? JSON.stringify(value) : String(value);
}

/** The choice to set nothing, with the value that applies then. */
const unset = (fallback: Json | undefined) =>
  fallback === undefined ? t("settings:field.unset") : t("settings:field.unsetWith", { value: show(fallback) });

type Kind = "boolean" | "enum" | "number" | "string" | "list" | "strings" | "map" | "items" | "object" | "oauth" | "json";

function kindOf(node: Schema): Kind {
  if (node.enum) return "enum";
  switch (node.type) {
    case "boolean":
      return "boolean";
    case "integer":
    case "number":
      return "number";
    case "string":
      return "string";
    case "array":
      return resolve(node.items ?? {}).type === "string" ? "list" : "items";
    case "object": {
      if (node.properties) return "object";
      const entry = node.additionalProperties;
      if (typeof entry !== "object") return "json";
      const type = resolve(entry).type;
      return type === "string" ? "strings" : type === "object" ? "map" : "json";
    }
  }
  const types = (node.anyOf ?? []).map((option) => resolve(option).type);
  if (types.includes("string") && types.includes("array")) return "list";
  if (types.includes("boolean") && types.includes("object")) return "oauth";
  return "json";
}

/** The keys of `approvals`, of the config or of an agent profile. */
const RULE_KEY = /^(?:profiles\.[^.]+\.)?approvals\.(.+)$/;
const inProfile = (path: string) => path.startsWith("profiles.");

const NESTED: Kind[] = ["object", "map", "items", "strings"];
/** Their entries show their own problems. */
const WITH_FIELDS: Kind[] = [...NESTED, "oauth"];

interface FrameProps extends Pick<FieldProps, "name" | "path" | "value" | "lower" | "upper"> {
  id: string;
  node: Schema;
  kind: Kind;
  /** Replaces the description of the schema. */
  description?: string;
  /** What wins over the value besides `upper` and the environment. */
  overriding?: string;
  onReset?: () => void;
  /** Leaves the problems of what is in the value to other fields. */
  shallow?: boolean;
  children: ReactNode;
}

/** The label, origin and description around a control. */
export function Frame(props: FrameProps) {
  const t = useTexts();
  const { id, name, path, node, kind, value, lower, upper, onReset, children } = props;
  const { environment, problems } = useContext(Form);
  const [visited, setVisited] = useState(false);
  const shallow = props.shallow ?? WITH_FIELDS.includes(kind);
  const messages = problems
    .filter((problem) => (shallow ? problem.path === path : isWithin(problem.path, path)))
    .filter((problem) => visited || !problem.quiet)
    .map((problem) => problem.message);
  const inherited = firstSet(lower);
  const variable = environmentVariable(node);
  const overriding =
    variable && environment.includes(variable)
      ? variable
      : (props.overriding ?? firstSet(upper)?.label);
  const nested = NESTED.includes(kind);
  // Nested values are merged per key; their own fields show the origin.
  const origin = nested
    ? null
    : value !== undefined
      ? null
      : inherited
        ? t("settings:field.from", { source: inherited.label })
        : node.default !== undefined
          ? t("settings:field.default")
          : t("settings:field.notSet");

  return (
    <div
      className={`field field-${kind}`}
      data-path={path}
      onBlur={(event) => {
        // Fields in this one bubble, too.
        if (event.target.closest("[data-path]") === event.currentTarget) setVisited(true);
      }}
    >
      <div className="field-head">
        {nested ? (
          <h3 className="title-3" id={id}>{name}</h3>
        ) : (
          <label htmlFor={id} id={`${id}-label`}>
            {name}
          </label>
        )}
        {origin && <span className="origin">{origin}</span>}
        {!nested && overriding && (
          <span className="overridden">{t("settings:field.overridden", { source: overriding })}</span>
        )}
        {!nested && value !== undefined && onReset && (
          <Button aria-label={t("settings:field.resetNamed", { name })} variant="ghost" small onClick={onReset}>{t("settings:field.reset")}</Button>
        )}
      </div>
      <p className="description" id={`${id}-description`}>
        {props.description ?? describe(node)}
      </p>
      <Attributes.Provider
        value={{
          "aria-describedby": messages.length > 0 ? `${id}-description ${id}-error` : `${id}-description`,
          "aria-invalid": messages.length > 0 || undefined,
        }}
      >
        {children}
      </Attributes.Provider>
      <div className="errors" id={`${id}-error`} role="status">
        {[...new Set(messages)].map((message) => (
          <FieldError key={message} id={`${id}-error-${message}`}>{message}</FieldError>
        ))}
      </div>
    </div>
  );
}

/** The problems of values that have no frame, such as entries of a list. */
export function Problems({ path, within }: { path: string; within?: boolean }) {
  const { problems } = useContext(Form);
  const id = useId();
  return problems
    .filter((problem) => !problem.quiet && (within ? isWithin(problem.path, path) : problem.path === path))
    .map(({ path: at, message }) => (
      <FieldError key={`${at} ${message}`} id={`${id}-${at}`}>
        {at === path ? message : `${at.slice(path.length).replace(/^\./, "")}: ${message}`}
      </FieldError>
    ));
}

/** The number of problems in an entry, for its closed state. */
function ProblemCount({ path }: { path: string }) {
  const t = useTexts();
  const { problems } = useContext(Form);
  const count = problems.filter((problem) => !problem.quiet && isWithin(problem.path, path)).length;
  if (count === 0) return null;
  return <Badge tone="danger">{t("settings:field.errors", { count })}</Badge>;
}

/** An object inside of another one: closed, so that it does not hide what follows it. */
function NestedObject(props: FieldProps & { node: Schema }) {
  const t = useTexts();
  const { name, path, node, value, lower } = props;
  const inherited = firstSet(lower);
  return (
    <div className="field" data-path={path}>
      <Disclosure
        bare
        summary={
          <>
            <strong>{name}</strong>{" "}
            <span className="origin">
              {value !== undefined
                ? t("settings:field.setHere")
                : inherited
                  ? t("settings:field.from", { source: inherited.label })
                  : t("settings:field.notSet")}
            </span>{" "}
            <ProblemCount path={path} />
          </>
        }
      >
        <div className="nested-head">
          <p className="description">{describe(node)}</p>
          <Problems path={path} />
        </div>
        <Properties {...props} id="" kind="object" fallback={undefined} secret={false} />
      </Disclosure>
    </div>
  );
}

/** One key with its label, description, origin and control. */
export function Field(props: FieldProps) {
  const t = useTexts();
  const { name, value, lower, onChange } = props;
  const node = resolve(props.node);
  const kind = kindOf(node);
  const id = useId();
  const { shared } = useContext(Form);
  const ruleKey = RULE_KEY.exec(props.path)?.[1];
  const fallback = firstSet(lower)?.value ?? node.default;
  const secret = isSecret(name);

  return (
    <Frame
      {...props}
      // The rules of all files apply together, none replaces another one.
      upper={ruleKey === undefined ? props.upper : []}
      id={id}
      node={node}
      kind={kind}
      onReset={() => onChange(undefined)}
    >
      <Control
        {...props}
        node={node}
        kind={kind}
        id={id}
        fallback={fallback}
        secret={secret}
      />
      {shared && ruleKey === "allow_commands" && (
        <p className="warning">
          {t("settings:field.allowCommandsShared")}
        </p>
      )}
      {secret && shared && value !== undefined && (
        <p className="warning">
          {t("settings:field.secretShared")}
        </p>
      )}
    </Frame>
  );
}

interface ControlProps extends FieldProps {
  id: string;
  kind: Kind;
  fallback: Json | undefined;
  secret: boolean;
}

function Control(props: ControlProps) {
  const t = useTexts();
  const { id, kind, name, node, path, value, fallback, onChange, secret } = props;
  const { library } = useContext(Form);
  const attributes = useAttributes();
  const example = node.examples?.[0];
  const hint =
    fallback !== undefined
      ? secret
        ? t("settings:field.secretSet")
        : show(fallback)
      : example !== undefined && !Array.isArray(example)
        ? t("settings:field.example", { value: show(example) })
        : "";
  switch (kind) {
    case "boolean":
      return (
        <Choice
          id={id}
          value={value}
          fallback={fallback}
          options={[
            [true, t("on")],
            [false, t("off")],
          ]}
          onChange={onChange}
        />
      );
    case "enum":
      return (
        <Choice
          id={id}
          value={value}
          fallback={fallback}
          options={(node.enum ?? []).map((item) => [item, item])}
          onChange={onChange}
        />
      );
    case "number":
      return <NumberInput id={id} value={value} hint={hint} onChange={onChange} />;
    case "string":
      if (library && name === "model" && inProfile(path)) {
        return (
          <LibraryModelInput
            id={id}
            library={library}
            value={show(value)}
            placeholder={hint || t("settings:field.asInChat")}
            describedBy={attributes["aria-describedby"]}
            invalid={attributes["aria-invalid"]}
            onChange={(model) => onChange(model || undefined)}
          />
        );
      }
      return <TextInput {...props} hint={hint} />;
    case "list":
      return <ListInput id={id} value={value} hint={show(fallback)} onChange={onChange} />;
    case "strings":
      return <StringMap {...props} />;
    case "map":
      return <ObjectMap {...props} />;
    case "items":
      return <ObjectList {...props} />;
    case "object":
      // The known tools, and any others by name.
      return node.additionalProperties ? <ToolRules {...props} /> : <Properties {...props} />;
    case "oauth":
      return <BooleanOrObject {...props} />;
    case "json":
      return <JsonInput {...props} />;
  }
}

function Choice(props: {
  id: string;
  value: Json | undefined;
  fallback: Json | undefined;
  options: [Json, string][];
  onChange: (value: Json | undefined) => void;
}) {
  const t = useTexts();
  const { id, value, fallback, options, onChange } = props;
  const attributes = useAttributes();
  const selected = options.findIndex(([option]) => option === value);
  const inherited = unset(fallback);
  return (
    <Select
      id={id}
      {...attributes}
      value={value === undefined ? "" : selected}
      onChange={(event) => {
        const index = event.target.value;
        onChange(index === "" ? undefined : options[Number(index)]?.[0]);
      }}
    >
      <option value="">{inherited}</option>
      {options.map(([, label], index) => (
        <option key={label} value={index}>
          {label}
        </option>
      ))}
      {value !== undefined && selected < 0 && <option value={-1}>{t("settings:field.invalid", { value: show(value) })}</option>}
    </Select>
  );
}

function NumberInput(props: {
  id: string;
  value: Json | undefined;
  hint: string;
  onChange: (value: Json | undefined) => void;
}) {
  const { id, value, hint, onChange } = props;
  const attributes = useAttributes();
  // Text that is no number is kept as a string, which validation reports.
  const parse = (text: string): Json | undefined => {
    const trimmed = text.trim();
    if (trimmed === "") return undefined;
    const number = Number(trimmed);
    return Number.isFinite(number) ? number : trimmed;
  };
  const [text, setText] = useSyncedText(value, show, parse);
  return (
    <Input
      id={id}
      {...attributes}
      className="number"
      inputMode="decimal"
      autoComplete="off"
      placeholder={hint}
      value={text}
      onChange={(event) => {
        setText(event.target.value);
        onChange(parse(event.target.value));
      }}
    />
  );
}

/**
 * Text of an input whose value is parsed from it. The text follows the value
 * only when that changes from outside (reset), so typing "0." is not cut to "0".
 */
function useSyncedText(
  value: Json | undefined,
  format: (value: Json | undefined) => string,
  parse: (text: string) => Json | undefined,
) {
  const [text, setText] = useState(() => format(value));
  const current = equal(parse(text), value) ? text : format(value);
  return [current, setText] as const;
}

function TextInput({ id, name, value, secret, hint, onChange }: ControlProps & { hint: string }) {
  const t = useTexts();
  const attributes = useAttributes();
  const [revealed, setRevealed] = useState(false);
  const text = show(value);
  const common = {
    id,
    ...attributes,
    placeholder: hint,
    value: text,
    spellCheck: false,
  };
  if (/(^|-)prompt$/.test(name) || text.includes("\n")) {
    return (
      <Textarea
        {...common}
        rows={4}
        onChange={(event) => onChange(event.target.value || undefined)}
      />
    );
  }
  return (
    <div className="row">
      <Input
        {...common}
        type={secret && !revealed ? "password" : "text"}
        autoComplete="off"
        onChange={(event) => onChange(event.target.value || undefined)}
      />
      {secret && (
        <Button onClick={() => setRevealed(!revealed)}>
          {revealed ? t("hide") : t("show")}
        </Button>
      )}
    </div>
  );
}

function ListInput(props: {
  id: string;
  value: Json | undefined;
  hint: string;
  onChange: (value: Json | undefined) => void;
}) {
  const t = useTexts();
  const { id, value, hint, onChange } = props;
  const attributes = useAttributes();
  const parse = (text: string): Json | undefined => {
    const lines = text.split("\n").filter((line) => line.trim() !== "");
    return lines.length > 0 ? lines : undefined;
  };
  const list = typeof value === "string" ? [value] : value;
  const format = (value: Json | undefined) => (Array.isArray(value) ? value.join("\n") : show(value));
  const [text, setText] = useSyncedText(list, format, parse);
  return (
    <Textarea
      id={id}
      {...attributes}
      rows={Math.min(8, Math.max(2, text.split("\n").length))}
      placeholder={hint || t("settings:field.listHint")}
      spellCheck={false}
      value={text}
      onChange={(event) => {
        setText(event.target.value);
        onChange(parse(event.target.value));
      }}
    />
  );
}

/** Any JSON, for values the schema does not describe further. */
function JsonInput({ id, path, value, fallback, onChange }: ControlProps) {
  const t = useTexts();
  const attributes = useAttributes();
  const { reportInvalid } = useContext(Form);
  const format = (value: Json | undefined) =>
    value === undefined ? "" : JSON.stringify(value, null, 2);
  const [text, setText] = useState(() => format(value));
  const [broken, setBroken] = useState(false);
  const error = broken ? t("validation:json") : null;
  const [last, setLast] = useState(value);
  if (!equal(last, value)) {
    setLast(value);
    setText(format(value));
    setBroken(false);
  }
  useEffect(() => {
    reportInvalid(path, error);
    return () => reportInvalid(path, null);
  }, [path, error, reportInvalid]);
  return (
    <Textarea
      code
      id={id}
      {...attributes}
      rows={Math.min(14, Math.max(3, text.split("\n").length))}
      placeholder={format(fallback) || "JSON"}
      spellCheck={false}
      value={text}
      onChange={(event) => {
        const text = event.target.value;
        setText(text);
        try {
          const parsed = text.trim() === "" ? undefined : (JSON.parse(text) as Json);
          setBroken(false);
          setLast(parsed);
          onChange(parsed);
        } catch {
          setBroken(true);
        }
      }}
    />
  );
}

function setKey(object: Json | undefined, key: string, value: Json | undefined): JsonObject {
  const next: JsonObject = isObject(object) ? { ...object } : {};
  if (value === undefined) delete next[key];
  else next[key] = value;
  return next;
}

const orUnset = (object: JsonObject) => (Object.keys(object).length > 0 ? object : undefined);

/** One key of an object, with the props of that object. */
export function Property(props: FieldProps & { nested?: boolean }) {
  const { name, path, value, lower, upper, nested, onChange } = props;
  const node = resolve(props.node);
  const property = node.properties![name]!;
  const own: FieldProps = {
    name,
    path: `${path}.${name}`,
    node: property,
    value: isObject(value) ? value[name] : undefined,
    lower: child(lower, name),
    upper: child(upper, name),
    onChange: (next) => onChange(orUnset(setKey(value, name, next))),
  };
  // The provider and the model share one key: `<provider>/<model>`.
  if (name === "model" && node.properties === schema.$defs?.llm?.properties) {
    return <ModelFields {...own} llm={effective(value, lower)} main={path === "llm"} />;
  }
  const resolved = resolve(property);
  // The rules about tools are a list, which needs no fold of its own.
  return nested && kindOf(resolved) === "object" && !resolved.additionalProperties ? (
    <NestedObject {...own} node={resolved} />
  ) : (
    <Field {...own} />
  );
}

function Properties({ path, node, value, lower, upper, onChange }: ControlProps) {
  return (
    <div className="group">
      {Object.keys(node.properties ?? {}).map((name) => (
        <Property key={name} nested {...{ name, path, node, value, lower, upper, onChange }} />
      ))}
    </div>
  );
}

/** An object with the keys it inherits from the files below. */
function effective(value: Json | undefined, lower: Source[]): JsonObject {
  const all = [value, ...lower.map((source) => source.value)].reverse();
  const merged = all.reduce<Json | undefined>((below, own) => merge(below, own), undefined);
  return isObject(merged) ? merged : {};
}

/** Asks for a new, unused name. */
function AddEntry(props: {
  taken: string[];
  label: string;
  /** What is wrong with a name. */
  check?: (name: string) => string | null;
  onAdd: (name: string) => void;
}) {
  const t = useTexts();
  const { taken, label, check, onAdd } = props;
  const id = useId();
  const [name, setName] = useState("");
  const trimmed = name.trim();
  const error =
    trimmed === "" ? null : taken.includes(trimmed) ? t("settings:entry.exists", { name: trimmed }) : (check?.(trimmed) ?? null);
  const add = () => {
    if (trimmed === "" || error) return;
    onAdd(trimmed);
    setName("");
  };
  return (
    <div className="row add">
      <Input
        aria-label={label}
        aria-describedby={error ? id : undefined}
        aria-invalid={error !== null || undefined}
        placeholder={label}
        value={name}
        spellCheck={false}
        onChange={(event) => setName(event.target.value)}
        onKeyDown={(event) => event.key === "Enter" && add()}
      />
      <Button disabled={trimmed === "" || error !== null} onClick={add}>
        {t("add")}
      </Button>
      {error && <FieldError id={id} role="status">{error}</FieldError>}
    </div>
  );
}

/** Renames an entry when the user leaves the field, so its fields stay while typing. */
function EntryName(props: {
  name: string;
  path: string;
  taken: string[];
  description: string;
  check: (name: string) => string | null;
  onRename: (name: string) => void;
}) {
  const t = useTexts();
  const { name, path, taken, description, check, onRename } = props;
  const id = useId();
  const [text, setText] = useState(name);
  const form = useContext(Form);
  const { problems, reportInvalid } = form;
  const trimmed = text.trim();
  const changed = trimmed !== name;
  const error = !changed
    ? null
    : trimmed === ""
      ? t("validation:required")
      : taken.includes(trimmed)
        ? t("settings:entry.exists", { name: trimmed })
        : check(trimmed);
  useEffect(() => {
    reportInvalid(path, error);
    return () => reportInvalid(path, null);
  }, [path, error, reportInvalid]);
  // The mistake of the old name no longer matters once there is a new one.
  const shown = changed
    ? problems.filter((problem) => problem.path !== path || problem.message === error)
    : problems;
  const rename = () => {
    if (changed && error === null) onRename(trimmed);
  };
  return (
    <Form.Provider value={{ ...form, problems: shown }}>
      <Frame
        {...{ id, path, description, shallow: true, name: t("settings:entry.name"), node: {}, kind: "string" }}
        value={name}
        lower={[]}
        upper={[]}
      >
        <NameInput id={id} value={text} onChange={setText} onDone={rename} />
      </Frame>
    </Form.Provider>
  );
}

function NameInput(props: {
  id: string;
  value: string;
  onChange: (text: string) => void;
  onDone: () => void;
}) {
  const attributes = useAttributes();
  return (
    <Input
      id={props.id}
      {...attributes}
      autoComplete="off"
      spellCheck={false}
      value={props.value}
      onChange={(event) => props.onChange(event.target.value)}
      onBlur={props.onDone}
      onKeyDown={(event) => event.key === "Enter" && props.onDone()}
    />
  );
}

function Inherited(props: {
  path: string;
  names: [string, string][];
  onOverride?: (name: string) => void;
}) {
  const t = useTexts();
  const { path, names, onOverride } = props;
  if (names.length === 0) return null;
  return (
    <ul className="inherited">
      {names.map(([name, label]) => (
        <li key={name} data-path={`${path}.${name}`}>
          <span>
            <strong>{name}</strong> {t("settings:field.from", { source: label })}
            <Problems within path={`${path}.${name}`} />
          </span>
          {onOverride && (
            <Button aria-label={t("settings:entry.overrideNamed", { name })} onClick={() => onOverride(name)}>{t("settings:entry.override")}</Button>
          )}
        </li>
      ))}
    </ul>
  );
}

/** Keys that only lower layers define, with the layer that wins. */
function inheritedNames(lower: Source[], own: JsonObject): [string, string][] {
  const names = new Map<string, string>();
  for (const { label, value } of lower) {
    if (!isObject(value)) continue;
    for (const key of Object.keys(value)) {
      if (!Object.hasOwn(own, key) && !names.has(key)) names.set(key, label);
    }
  }
  return [...names];
}

/** Named objects, such as MCP servers. */
function ObjectMap({ path, node, value, lower, upper, onChange }: ControlProps) {
  const t = useTexts();
  const entries = isObject(value) ? value : {};
  const entry = node.additionalProperties as Schema;
  // Identifies the entries, so that one keeps its fields when it is renamed.
  const keys = useRef(new Map<string, number>());
  const next = useRef(0);
  const keyOf = (name: string) => {
    let key = keys.current.get(name);
    if (key === undefined) keys.current.set(name, (key = next.current++));
    return key;
  };
  const [added, setAdded] = useState<number | null>(null);
  const check = (name: string) => nameProblem(node, name);
  const add = (name: string) => {
    keys.current.delete(name);
    setAdded(keyOf(name));
    onChange(setKey(value, name, {}));
  };
  const rename = (from: string, to: string) => {
    keys.current.set(to, keyOf(from));
    keys.current.delete(from);
    onChange(
      Object.fromEntries(Object.entries(entries).map(([name, item]) => [name === from ? to : name, item])),
    );
  };
  return (
    <div className="entries">
      <Inherited path={path} names={inheritedNames(lower, entries)} onOverride={add} />
      {Object.entries(entries).map(([name, item]) => (
        <Disclosure
          bare
          key={keyOf(name)}
          open={keyOf(name) === added || undefined}
          summary={
            <>
              <strong>{name}</strong> <ProblemCount path={`${path}.${name}`} />
            </>
          }
        >
          <div className="group entry-name">
            <EntryName
              key={name}
              name={name}
              path={`${path}.${name}`}
              taken={Object.keys(entries)}
              description={describe(resolve(node.propertyNames ?? {}))}
              check={check}
              onRename={(to) => rename(name, to)}
            />
          </div>
          <Properties
            {...{ id: "", kind: "object", fallback: undefined, secret: false }}
            name={name}
            path={`${path}.${name}`}
            node={resolve(entry)}
            value={item}
            lower={child(lower, name)}
            upper={child(upper, name)}
            onChange={(next) => onChange(setKey(value, name, next ?? {}))}
          />
          <Button
            variant="danger"
            onClick={() => onChange(orUnset(setKey(value, name, undefined)))}
          >
            {t("removeNamed", { name })}
          </Button>
        </Disclosure>
      ))}
      <AddEntry label={t("settings:entry.new")} taken={Object.keys(entries)} check={check} onAdd={add} />
    </div>
  );
}

/** A list of objects. Unlike maps, the list replaces that of lower layers. */
function ObjectList({ path, node, value, lower, onChange }: ControlProps) {
  const t = useTexts();
  const items = Array.isArray(value) ? value : [];
  const inherited = firstSet(lower);
  const update = (next: Json[]) => onChange(next.length > 0 ? next : undefined);
  return (
    <div className="entries">
      {items.length === 0 && inherited && (
        <p className="origin">
          {t("settings:entry.inherited", {
            total: Array.isArray(inherited.value) ? inherited.value.length : 0,
            source: inherited.label,
          })}
        </p>
      )}
      {items.map((item, index) => (
        // The entries have no identity but their position.
        <Disclosure
          bare
          key={index}
          open
          summary={
            <>
              <strong>{(isObject(item) && show(item.name)) || t("settings:entry.numbered", { number: index + 1 })}</strong>{" "}
              <ProblemCount path={`${path}[${index + 1}]`} />
            </>
          }
        >
          <Problems path={`${path}[${index + 1}]`} />
          <Properties
            {...{ id: "", kind: "object", fallback: undefined, secret: false }}
            name={String(index + 1)}
            path={`${path}[${index + 1}]`}
            node={resolve(node.items ?? {})}
            value={item}
            lower={[]}
            upper={[]}
            onChange={(next) => update(items.with(index, next ?? {}))}
          />
          <Button
            variant="danger"
            onClick={() => update(items.toSpliced(index, 1))}
          >
            {t("settings:entry.removeNumbered", { number: index + 1 })}
          </Button>
        </Disclosure>
      ))}
      <Button onClick={() => update([...items, {}])}>
        {t("settings:entry.add")}
      </Button>
    </div>
  );
}

/** Names with text values: headers, environment variables. */
function StringMap({ path, value, lower, onChange }: ControlProps) {
  const t = useTexts();
  const entries = isObject(value) ? value : {};
  return (
    <div className="entries">
      <Inherited path={path} names={inheritedNames(lower, entries)} />
      {Object.entries(entries).map(([name, item]) => (
        <div className="row pair" key={name}>
          <span className="pair-name">{name}</span>
          <Input
            aria-label={name}
            type={mayBeSecret(name) ? "password" : "text"}
            autoComplete="off"
            spellCheck={false}
            value={show(item)}
            onChange={(event) => onChange(setKey(value, name, event.target.value))}
          />
          <Button aria-label={t("removeNamed", { name })} onClick={() => onChange(orUnset(setKey(value, name, undefined)))}>{t("remove")}</Button>
          <Problems path={`${path}.${name}`} />
        </div>
      ))}
      <AddEntry
        label={t("settings:entry.new")}
        taken={Object.keys(entries)}
        onAdd={(name) => onChange(setKey(value, name, ""))}
      />
    </div>
  );
}

/** The name of a rule; null for a value that is none. */
const ruleName = (rule: string) =>
  rule === "always" || rule === "ask" || rule === "never" ? t(`settings:rule.${rule}`) : null;

/** What happens when the model calls a tool, `approvals.tools`. */
function ToolRules({ path, node, value, lower, upper, onChange }: ControlProps) {
  const t = useTexts();
  const { shared } = useContext(Form);
  const entries = isObject(value) ? value : {};
  const known = node.properties ?? {};
  const inherited = inheritedNames(lower, entries);
  const others = [
    ...Object.keys(entries),
    ...inherited.map(([name]) => name),
  ].filter((name) => !Object.hasOwn(known, name));
  const names = [...Object.keys(known), ...others];
  const set = (name: string, rule: Json | undefined) => onChange(orUnset(setKey(value, name, rule)));
  return (
    <>
      <RuleList aria-label={t("settings:rule.label")}>
        {names.map((name) => {
          const tool = resolve(known[name] ?? (node.additionalProperties as Schema));
          const own = entries[name];
          const below = firstSet(child(lower, name));
          const above = firstSet(child(upper, name));
          // Without a rule of its own a profile keeps that of the config.
          const all = entries["*"];
          const fallback =
            below?.value ??
            (all !== undefined && tool.enum?.includes(show(all)) ? all : inProfile(path) ? undefined : tool.default);
          // A file of the project can only make the rules stricter.
          const rules = (tool.enum ?? []).filter((rule) => !shared || rule !== "always");
          return (
            <Rule
              key={name}
              data-path={`${path}.${name}`}
              name={name}
              description={describe(tool)}
              origin={
                above
                  ? t("settings:rule.stricter", { source: above.label })
                  : below && own === undefined && t("settings:field.from", { source: below.label })
              }
            >
              <Problems path={`${path}.${name}`} />
              <Select
                aria-label={name}
                value={own === undefined ? "" : show(own)}
                onChange={(event) => set(name, event.target.value || undefined)}
              >
                {(own === undefined || Object.hasOwn(known, name) || below) && (
                  <option value="">
                    {fallback !== undefined
                      ? t("settings:field.unsetWith", {
                          value: ruleName(show(fallback))?.toLowerCase() ?? show(fallback),
                        })
                      : inProfile(path)
                        ? t("settings:rule.withoutProfile")
                        : t("settings:field.unset")}
                  </option>
                )}
                {rules.map((rule) => (
                  <option key={rule} value={rule}>
                    {ruleName(rule) ?? rule}
                  </option>
                ))}
                {own !== undefined && !rules.includes(show(own)) && (
                  <option value={show(own)}>
                    {t(shared ? "settings:field.noEffect" : "settings:field.invalid", {
                      value: ruleName(show(own)) ?? show(own),
                    })}
                  </option>
                )}
              </Select>
              {own !== undefined && !Object.hasOwn(known, name) && (
                <Button aria-label={t("removeNamed", { name })} onClick={() => set(name, undefined)}>
                  {t("remove")}
                </Button>
              )}
            </Rule>
          );
        })}
      </RuleList>
      <AddEntry
        label={t("settings:rule.other")}
        taken={names}
        check={(name) => nameProblem(node, name)}
        onAdd={(name) => set(name, "ask")}
      />
    </>
  );
}

/** `oauth`: on, off or an object with details. */
function BooleanOrObject(props: ControlProps) {
  const t = useTexts();
  const { id, node, value, fallback, lower, upper, onChange } = props;
  const attributes = useAttributes();
  const details = (node.anyOf ?? []).map(resolve).find((option) => option.properties);
  const custom = isObject(value);
  const inherited = unset(fallback);
  return (
    <>
      <Select
        id={id}
        {...attributes}
        value={value === undefined ? "" : custom ? "custom" : String(value)}
        onChange={(event) => {
          const choice = event.target.value;
          onChange(choice === "" ? undefined : choice === "custom" ? {} : choice === "true");
        }}
      >
        <option value="">{inherited}</option>
        <option value="true">{t("on")}</option>
        <option value="false">{t("off")}</option>
        <option value="custom">{t("settings:field.custom")}</option>
      </Select>
      {custom && details && (
        <Properties
          {...props}
          node={details}
          lower={lower}
          upper={upper}
          onChange={(next) => onChange(next ?? {})}
        />
      )}
    </>
  );
}
