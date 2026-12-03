/** Guards for values parsed from JSON. */

/** A plain JSON object (not null, not an array). */
export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** True when `key` is the object's own property (not one from Object.prototype, such as `constructor`). */
export function hasOwn(object: unknown, key: string): boolean {
  return typeof object === "object" && object !== null && Object.prototype.hasOwnProperty.call(object, key);
}
