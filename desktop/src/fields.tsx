// Form fields generated from the config schema. A field edits the value one
// config file sets; `undefined` means the file does not set it and the value of
// a lower layer or the default applies.
import { createContext, useContext, useEffect, useId, useState, type ReactNode } from "react";
import { Button } from "./ui";
import { ModelFields } from "./model";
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

/** The same key in another config file. */
export interface Source {
  label: string;
  value: Json | undefined;
}

export interface FormContext {
  environment: string[];
  /** The file may be committed, so secrets do not belong there. */
  shared: boolean;
  /** Reports text that is no valid value yet (null: resolved). */
  reportInvalid: (path: string, message: string | null) => void;
  /** What outside of the `llm` object decides about its model. */
  llm: LlmContext;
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
  reportInvalid: () => {},
  llm: { overridden: false, addresses: [] },
});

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
  if (typeof value === "boolean") return value ? "on" : "off";
  if (Array.isArray(value) && value.every((item) => typeof item !== "object")) {
    return value.join(", ");
  }
  return typeof value === "object" ? JSON.stringify(value) : String(value);
}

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

const NESTED: Kind[] = ["object", "map", "items", "strings"];

interface FrameProps extends Pick<FieldProps, "name" | "path" | "value" | "lower" | "upper"> {
  id: string;
  node: Schema;
  kind: Kind;
  /** Replaces the description of the schema. */
  description?: string;
  /** What wins over the value besides `upper` and the environment. */
  overriding?: string;
  onReset?: () => void;
  children: ReactNode;
}

/** The label, origin and description around a control. */
export function Frame(props: FrameProps) {
  const { id, name, path, node, kind, value, lower, upper, onReset, children } = props;
  const { environment } = useContext(Form);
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
        ? `from ${inherited.label}`
        : node.default !== undefined
          ? "default"
          : "not set";

  return (
    <div className={`field field-${kind}`} data-path={path}>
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
          <span className="overridden">overridden by {overriding}</span>
        )}
        {!nested && value !== undefined && onReset && (
          <Button aria-label={`Reset ${name}`} variant="ghost" small onClick={onReset}>Reset</Button>
        )}
      </div>
      <p className="description" id={`${id}-description`}>
        {props.description ?? describe(node)}
      </p>
      {children}
    </div>
  );
}

/** One key with its label, description, origin and control. */
export function Field(props: FieldProps) {
  const { name, value, lower, onChange } = props;
  const node = resolve(props.node);
  const kind = kindOf(node);
  const id = useId();
  const { shared } = useContext(Form);
  const fallback = firstSet(lower)?.value ?? node.default;
  const secret = isSecret(name);

  return (
    <Frame {...props} id={id} node={node} kind={kind} onReset={() => onChange(undefined)}>
      <Control
        {...props}
        node={node}
        kind={kind}
        id={id}
        fallback={fallback}
        secret={secret}
      />
      {secret && shared && value !== undefined && (
        <p className="warning">
          This file belongs to the project and may be committed. Prefer an environment variable or
          the user config for secrets.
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
  const { id, kind, node, value, fallback, onChange, secret } = props;
  const example = node.examples?.[0];
  const hint =
    fallback !== undefined
      ? secret
        ? "set"
        : show(fallback)
      : example !== undefined && !Array.isArray(example)
        ? `e.g. ${show(example)}`
        : "";
  switch (kind) {
    case "boolean":
      return (
        <Choice
          id={id}
          value={value}
          fallback={fallback}
          options={[
            [true, "On"],
            [false, "Off"],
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
      return <Properties {...props} />;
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
  const { id, value, fallback, options, onChange } = props;
  const selected = options.findIndex(([option]) => option === value);
  const inherited = fallback === undefined ? "Not set" : `Not set (${show(fallback)})`;
  return (
    <select
      className="g-select"
      id={id}
      aria-describedby={`${id}-description`}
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
      {value !== undefined && selected < 0 && <option value={-1}>{show(value)} (invalid)</option>}
    </select>
  );
}

function NumberInput(props: {
  id: string;
  value: Json | undefined;
  hint: string;
  onChange: (value: Json | undefined) => void;
}) {
  const { id, value, hint, onChange } = props;
  // Text that is no number is kept as a string, which validation reports.
  const parse = (text: string): Json | undefined => {
    const trimmed = text.trim();
    if (trimmed === "") return undefined;
    const number = Number(trimmed);
    return Number.isFinite(number) ? number : trimmed;
  };
  const [text, setText] = useSyncedText(value, show, parse);
  return (
    <input
      id={id}
      aria-describedby={`${id}-description`}
      className="g-input number"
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
  const [revealed, setRevealed] = useState(false);
  const text = show(value);
  const common = {
    id,
    className: "g-input",
    "aria-describedby": `${id}-description`,
    placeholder: hint,
    value: text,
    spellCheck: false,
  };
  if (/(^|-)prompt$/.test(name) || text.includes("\n")) {
    return (
      <textarea
        {...common}
        className="g-input g-textarea"
        rows={4}
        onChange={(event) => onChange(event.target.value || undefined)}
      />
    );
  }
  return (
    <div className="row">
      <input
        {...common}
        type={secret && !revealed ? "password" : "text"}
        autoComplete="off"
        onChange={(event) => onChange(event.target.value || undefined)}
      />
      {secret && (
        <Button onClick={() => setRevealed(!revealed)}>
          {revealed ? "Hide" : "Show"}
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
  const { id, value, hint, onChange } = props;
  const parse = (text: string): Json | undefined => {
    const lines = text.split("\n").filter((line) => line.trim() !== "");
    return lines.length > 0 ? lines : undefined;
  };
  const list = typeof value === "string" ? [value] : value;
  const format = (value: Json | undefined) => (Array.isArray(value) ? value.join("\n") : show(value));
  const [text, setText] = useSyncedText(list, format, parse);
  return (
    <textarea
      className="g-input g-textarea"
      id={id}
      aria-describedby={`${id}-description`}
      rows={Math.min(8, Math.max(2, text.split("\n").length))}
      placeholder={hint || "One entry per line"}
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
  const { reportInvalid } = useContext(Form);
  const format = (value: Json | undefined) =>
    value === undefined ? "" : JSON.stringify(value, null, 2);
  const [text, setText] = useState(() => format(value));
  const [error, setError] = useState<string | null>(null);
  const [last, setLast] = useState(value);
  if (!equal(last, value)) {
    setLast(value);
    setText(format(value));
    setError(null);
  }
  useEffect(() => {
    reportInvalid(path, error);
    return () => reportInvalid(path, null);
  }, [path, error, reportInvalid]);
  return (
    <>
      <textarea
        id={id}
        aria-describedby={`${id}-description`}
        aria-invalid={error !== null}
        className="g-input g-textarea g-code-input"
        rows={Math.min(14, Math.max(3, text.split("\n").length))}
        placeholder={format(fallback) || "JSON"}
        spellCheck={false}
        value={text}
        onChange={(event) => {
          const text = event.target.value;
          setText(text);
          try {
            const parsed = text.trim() === "" ? undefined : (JSON.parse(text) as Json);
            setError(null);
            setLast(parsed);
            onChange(parsed);
          } catch {
            setError("is not valid JSON");
          }
        }}
      />
      {error && <p className="error">This is not valid JSON yet.</p>}
    </>
  );
}

function setKey(object: Json | undefined, key: string, value: Json | undefined): JsonObject {
  const next: JsonObject = isObject(object) ? { ...object } : {};
  if (value === undefined) delete next[key];
  else next[key] = value;
  return next;
}

const orUnset = (object: JsonObject) => (Object.keys(object).length > 0 ? object : undefined);

function Properties({ path, node, value, lower, upper, onChange }: ControlProps) {
  const isLlm = node.properties === schema.$defs?.llm?.properties;
  return (
    <div className="group">
      {Object.entries(node.properties ?? {}).map(([key, property]) => {
        const props: FieldProps = {
          name: key,
          path: `${path}.${key}`,
          node: property,
          value: isObject(value) ? value[key] : undefined,
          lower: child(lower, key),
          upper: child(upper, key),
          onChange: (next) => onChange(orUnset(setKey(value, key, next))),
        };
        // The provider and the model share one key: `<provider>/<model>`.
        return isLlm && key === "model" ? (
          <ModelFields key={key} {...props} llm={effective(value, lower)} main={path === "llm"} />
        ) : (
          <Field key={key} {...props} />
        );
      })}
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
function AddEntry({ taken, label, onAdd }: { taken: string[]; label: string; onAdd: (name: string) => void }) {
  const [name, setName] = useState("");
  const trimmed = name.trim();
  const exists = taken.includes(trimmed);
  const add = () => {
    if (trimmed === "" || exists) return;
    onAdd(trimmed);
    setName("");
  };
  return (
    <div className="row add">
      <input
        className="g-input"
        aria-label={label}
        placeholder={label}
        value={name}
        spellCheck={false}
        onChange={(event) => setName(event.target.value)}
        onKeyDown={(event) => event.key === "Enter" && add()}
      />
      <Button disabled={trimmed === "" || exists} onClick={add}>
        Add
      </Button>
      {exists && <span className="error">{trimmed} already exists.</span>}
    </div>
  );
}

function Inherited({ names, onOverride }: { names: [string, string][]; onOverride?: (name: string) => void }) {
  if (names.length === 0) return null;
  return (
    <ul className="inherited">
      {names.map(([name, label]) => (
        <li key={name}>
          <span>
            <strong>{name}</strong> from {label}
          </span>
          {onOverride && (
            <Button aria-label={`Override ${name}`} onClick={() => onOverride(name)}>Override</Button>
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
  const entries = isObject(value) ? value : {};
  const entry = node.additionalProperties as Schema;
  const [added, setAdded] = useState<string | null>(null);
  const add = (name: string) => {
    setAdded(name);
    onChange(setKey(value, name, {}));
  };
  return (
    <div className="entries">
      <Inherited names={inheritedNames(lower, entries)} onOverride={add} />
      {Object.entries(entries).map(([name, item]) => (
        <details className="g-disclosure" key={name} open={name === added || undefined}>
          <summary>
            <strong>{name}</strong>
          </summary>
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
            Remove {name}
          </Button>
        </details>
      ))}
      <AddEntry label="New name" taken={Object.keys(entries)} onAdd={add} />
    </div>
  );
}

/** A list of objects. Unlike maps, the list replaces that of lower layers. */
function ObjectList({ path, node, value, lower, onChange }: ControlProps) {
  const items = Array.isArray(value) ? value : [];
  const inherited = firstSet(lower);
  const update = (next: Json[]) => onChange(next.length > 0 ? next : undefined);
  return (
    <div className="entries">
      {items.length === 0 && inherited && (
        <p className="origin">
          {Array.isArray(inherited.value) ? inherited.value.length : 0} from {inherited.label}
        </p>
      )}
      {items.map((item, index) => (
        // The entries have no identity but their position.
        <details className="g-disclosure" key={index} open>
          <summary>
            <strong>{(isObject(item) && show(item.name)) || `Entry ${index + 1}`}</strong>
          </summary>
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
            Remove entry {index + 1}
          </Button>
        </details>
      ))}
      <Button onClick={() => update([...items, {}])}>
        Add entry
      </Button>
    </div>
  );
}

/** Names with text values: headers, environment variables. */
function StringMap({ value, lower, onChange }: ControlProps) {
  const entries = isObject(value) ? value : {};
  return (
    <div className="entries">
      <Inherited names={inheritedNames(lower, entries)} />
      {Object.entries(entries).map(([name, item]) => (
        <div className="row pair" key={name}>
          <span className="pair-name">{name}</span>
          <input
            className="g-input"
            aria-label={name}
            type={mayBeSecret(name) ? "password" : "text"}
            autoComplete="off"
            spellCheck={false}
            value={show(item)}
            onChange={(event) => onChange(setKey(value, name, event.target.value))}
          />
          <Button aria-label={`Remove ${name}`} onClick={() => onChange(orUnset(setKey(value, name, undefined)))}>Remove</Button>
        </div>
      ))}
      <AddEntry
        label="New name"
        taken={Object.keys(entries)}
        onAdd={(name) => onChange(setKey(value, name, ""))}
      />
    </div>
  );
}

/** `oauth`: on, off or an object with details. */
function BooleanOrObject(props: ControlProps) {
  const { id, node, value, fallback, lower, upper, onChange } = props;
  const details = (node.anyOf ?? []).map(resolve).find((option) => option.properties);
  const custom = isObject(value);
  const inherited: ReactNode = fallback === undefined ? "Not set" : `Not set (${show(fallback)})`;
  return (
    <>
      <select
      className="g-select"
        id={id}
        aria-describedby={`${id}-description`}
        value={value === undefined ? "" : custom ? "custom" : String(value)}
        onChange={(event) => {
          const choice = event.target.value;
          onChange(choice === "" ? undefined : choice === "custom" ? {} : choice === "true");
        }}
      >
        <option value="">{inherited}</option>
        <option value="true">On</option>
        <option value="false">Off</option>
        <option value="custom">Custom</option>
      </select>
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
