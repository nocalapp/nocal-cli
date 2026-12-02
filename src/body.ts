import { usageError } from "./errors.js";

/**
 * `-F key=value` and `-f key=value` fields, shared by `nocal api` and the
 * generated commands.
 *
 * - `-F` (typed) turns `true`, `false`, `null` and integers into JSON values.
 *   `-f` (raw) always sends a string.
 * - A key ending in `[]` builds an array: `-F ids[]=1 -F ids[]=2`.
 */
export function parseField(raw: string, typed: boolean): [string, unknown] {
  const eq = raw.indexOf("=");
  if (eq <= 0) throw usageError(`Field "${raw}" must look like key=value.`);
  const key = raw.slice(0, eq);
  const value = raw.slice(eq + 1);
  return [key, typed ? convertValue(value) : value];
}

function convertValue(value: string): unknown {
  if (value === "true") return true;
  if (value === "false") return false;
  if (value === "null") return null;
  if (/^-?(0|[1-9]\d{0,14})$/.test(value)) return Number(value);
  return value;
}

/** Build a JSON object from parsed fields. `key[]` fields collect into an array. */
export function buildBody(fields: Array<[string, unknown]>): Record<string, unknown> {
  const body: Record<string, unknown> = {};
  for (const [key, value] of fields) {
    if (key.endsWith("[]")) {
      const name = key.slice(0, -2);
      const existing = body[name];
      if (existing !== undefined && !Array.isArray(existing)) {
        throw usageError(`Field "${name}" is set both as a value and as an array.`);
      }
      body[name] = [...((existing as unknown[] | undefined) ?? []), value];
    } else {
      if (key in body) throw usageError(`Field "${key}" is set more than once. Use ${key}[]=... for an array.`);
      body[key] = value;
    }
  }
  return body;
}
