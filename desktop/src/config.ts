// Config logic without UI: the schema, where a value comes from, validation
// and the changes between two versions of a config file.
import rawSchema from "../../config/persuader.conf.schema.json";

export type Json = null | boolean | number | string | Json[] | JsonObject;
export type JsonObject = { [key: string]: Json };

export type Change =
  | { kind: "set"; path: string[]; value: Json }
  | { kind: "remove"; path: string[] };

/** The subset of JSON Schema 2020-12 that the config schema uses. */
export interface Schema {
  $id?: string;
  $ref?: string;
  $defs?: Record<string, Schema>;
  description?: string;
  type?: "object" | "array" | "string" | "boolean" | "number" | "integer";
  enum?: string[];
  default?: Json;
  examples?: Json[];
  properties?: Record<string, Schema>;
  additionalProperties?: boolean | Schema;
  required?: string[];
  items?: Schema;
  anyOf?: Schema[];
  minimum?: number;
  exclusiveMinimum?: number;
  maximum?: number;
}

export const schema = rawSchema as unknown as Schema;

export const isObject = (value: Json | undefined): value is JsonObject =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** Follows `$ref`; keys next to it (a description) win over the target's. */
export function resolve(node: Schema): Schema {
  if (!node.$ref) return node;
  const target = schema.$defs?.[node.$ref.replace("#/$defs/", "")];
  if (!target) throw new Error(`unknown schema reference ${node.$ref}`);
  const { $ref: _, ...own } = node;
  return { ...resolve(target), ...own };
}

export function equal(a: Json | undefined, b: Json | undefined): boolean {
  if (a === b) return true;
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((item, index) => equal(item, b[index]));
  }
  if (isObject(a) && isObject(b)) {
    const keys = Object.keys(a);
    return (
      keys.length === Object.keys(b).length &&
      keys.every((key) => Object.hasOwn(b, key) && equal(a[key], b[key]))
    );
  }
  return false;
}

/** `"sap_adt": true` is short for `"sap_adt": { "enabled": true }`. */
export function normalize(config: JsonObject): JsonObject {
  const enabled = config.sap_adt;
  return typeof enabled === "boolean" ? { ...config, sap_adt: { enabled } } : config;
}

/** Merges like the CLI: objects key by key, anything else is replaced. */
export function merge(base: Json | undefined, overlay: Json | undefined): Json | undefined {
  if (overlay === undefined) return base;
  if (!isObject(base) || !isObject(overlay)) return overlay;
  const result: JsonObject = { ...base };
  for (const [key, value] of Object.entries(overlay)) {
    result[key] = merge(result[key], value) as Json;
  }
  return result;
}

/**
 * The smallest changes that turn the file's `raw` content into `draft`. Only
 * these are written, so everything else in the file stays as it is.
 */
export function diff(raw: JsonObject, draft: JsonObject): Change[] {
  const before = normalize(raw);
  // Expanding a short form is no change by itself, but it has to be written as
  // a whole when something in it changes.
  const base: JsonObject = {};
  for (const [key, value] of Object.entries(before)) {
    base[key] = equal(value, draft[key]) ? value : raw[key]!;
  }
  return diffObject(base, draft, []);
}

function diffObject(before: JsonObject, after: JsonObject, path: string[]): Change[] {
  const changes: Change[] = [];
  for (const [key, value] of Object.entries(after)) {
    const old = before[key];
    const here = [...path, key];
    if (equal(old, value)) continue;
    if (isObject(old) && isObject(value)) changes.push(...diffObject(old, value, here));
    else changes.push({ kind: "set", path: here, value });
  }
  for (const key of Object.keys(before)) {
    if (!Object.hasOwn(after, key)) changes.push({ kind: "remove", path: [...path, key] });
  }
  return changes;
}

/** The option's environment variable, named in the description by convention. */
export function environmentVariable(node: Schema): string | undefined {
  return / \/ (PERSUADER_[A-Z_]+)/.exec(node.description ?? "")?.[1];
}

/** The description without the trailing `--option / PERSUADER_OPTION`. */
export function describe(node: Schema): string {
  return (node.description ?? "")
    .replace(/\s*--[a-z-]+(?: \/ PERSUADER_[A-Z_]+)?\.\s*$/, "")
    .trim();
}

export interface Problem {
  path: string;
  message: string;
}

/** Checks a value the way the editor would with the same schema. */
export function validate(node: Schema, value: Json, path = ""): Problem[] {
  const rule = resolve(node);
  const problem = (message: string) => [{ path, message }];
  if (rule.type && !hasType(rule.type, value)) {
    return problem(`expected ${rule.type === "integer" ? "a whole number" : rule.type}`);
  }
  if (rule.enum && !rule.enum.includes(value as string)) {
    return problem(`must be one of ${rule.enum.join(", ")}`);
  }
  const problems: Problem[] = [];
  if (typeof value === "number") {
    if (rule.minimum !== undefined && value < rule.minimum) {
      problems.push(...problem(`must be at least ${rule.minimum}`));
    }
    if (rule.exclusiveMinimum !== undefined && value <= rule.exclusiveMinimum) {
      problems.push(...problem(`must be greater than ${rule.exclusiveMinimum}`));
    }
    if (rule.maximum !== undefined && value > rule.maximum) {
      problems.push(...problem(`must be at most ${rule.maximum}`));
    }
  }
  if (rule.anyOf && !rule.anyOf.some((option) => validate(option, value, path).length === 0)) {
    const required = rule.anyOf.flatMap((option) => option.required ?? []);
    // The alternative of the same type explains best what is wrong.
    const closest = rule.anyOf
      .map(resolve)
      .find((option) => option.type && hasType(option.type, value));
    if (required.length > 0) problems.push(...problem(`needs ${required.join(" or ")}`));
    else if (closest) problems.push(...validate(closest, value, path));
    else problems.push(...problem("has the wrong type"));
  }
  if (isObject(value)) {
    for (const key of rule.required ?? []) {
      if (!Object.hasOwn(value, key)) problems.push(...problem(`needs ${key}`));
    }
    for (const [key, item] of Object.entries(value)) {
      const here = path ? `${path}.${key}` : key;
      const property = rule.properties?.[key] ?? rule.additionalProperties;
      if (property === false) problems.push({ path: here, message: "is not a known key" });
      else if (typeof property === "object") problems.push(...validate(property, item, here));
    }
  }
  if (Array.isArray(value) && rule.items) {
    for (const [index, item] of value.entries()) {
      problems.push(...validate(rule.items, item, `${path}[${index + 1}]`));
    }
  }
  return problems;
}

function hasType(type: NonNullable<Schema["type"]>, value: Json): boolean {
  switch (type) {
    case "object":
      return isObject(value);
    case "array":
      return Array.isArray(value);
    case "integer":
      return Number.isInteger(value);
    default:
      return typeof value === type;
  }
}

/** Problems of `config` on top of the files below it, as the CLI merges them. */
export const problemsOf = (below: JsonObject, config: JsonObject): Problem[] =>
  validate(schema, merge(below, config) ?? {});
