// Config logic without UI: the schema, where a value comes from and the
// changes between two versions of a config file. Validation is in validation.ts.
import rawSchema from "../../config/persuader.conf.schema.json";
import { fromSource } from "./i18n";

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
  pattern?: string;
  /** What to say when `pattern` does not match (an extension VS Code knows, too). */
  patternErrorMessage?: string;
  propertyNames?: Schema;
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

/** The English description without the trailing `--option / PERSUADER_OPTION`. */
export function englishDescription(node: Schema): string {
  return (node.description ?? "")
    .replace(/\s*--[a-z-]+(?: \/ PERSUADER_[A-Z_]+)?\.\s*$/, "")
    .trim();
}

/** The description in the language of the app. */
export const describe = (node: Schema): string => fromSource("config", englishDescription(node));
