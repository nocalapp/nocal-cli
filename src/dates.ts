import { usageError } from "./errors.js";

const DATE = /^(\d{4})-(\d{2})-(\d{2})$/;
// ISO 8601 date and time, with an optional offset (Z, +02:00, -0500).
const DATE_TIME = /^(\d{4})-(\d{2})-(\d{2})T\d{2}:\d{2}(:\d{2}(\.\d{1,9})?)?(Z|[+-]\d{2}:?\d{2})?$/i;

/**
 * Parse `--from`, `--to` or `--until` into an instant. `--until` uses the
 * "start" edge.
 *
 * - `YYYY-MM-DD` is a whole day in the local time zone (the TZ environment
 *   variable, else the system's). For `--from` it is the start of that day.
 *   For `--to` it is the end of that day, so `--from 2026-10-09 --to
 *   2026-10-09` covers one day.
 * - A date and time with an offset (`2026-10-09T09:00:00Z`,
 *   `2026-10-09T09:00-04:00`) is that exact instant.
 * - A date and time without an offset is local time.
 */
export function parseTimeBound(value: string, flag: string, edge: "start" | "end"): Date {
  const day = DATE.exec(value);
  const dateTime = day ? null : DATE_TIME.exec(value);
  let date: Date;
  if (day) {
    const [year, month, dayOfMonth] = checkDay(day, value, flag);
    date = new Date(year, month - 1, dayOfMonth + (edge === "end" ? 1 : 0));
  } else if (dateTime) {
    // `new Date("2026-02-30T09:00")` rolls over to March 2. Check the day first.
    checkDay(dateTime, value, flag);
    // ECMAScript reads a date-time with no offset as local time.
    date = new Date(value);
  } else {
    throw usageError(`${flag} must be a date (YYYY-MM-DD) or an ISO 8601 date and time, not ${JSON.stringify(value)}.`);
  }
  if (Number.isNaN(date.getTime())) throw usageError(`${flag} ${JSON.stringify(value)} is not a real date and time.`);
  return date;
}

/** Check that a year, month and day form a real calendar date. */
function checkDay(match: RegExpExecArray, value: string, flag: string): [number, number, number] {
  const [year, month, dayOfMonth] = [Number(match[1]), Number(match[2]), Number(match[3])];
  // Date.UTC rolls an impossible day over, the same way in every time zone.
  const check = new Date(Date.UTC(year, month - 1, dayOfMonth));
  if (check.getUTCFullYear() !== year || check.getUTCMonth() !== month - 1 || check.getUTCDate() !== dayOfMonth) {
    throw usageError(`${flag} ${JSON.stringify(value)} is not a real date.`);
  }
  return [year, month, dayOfMonth];
}

/** The first and last day the API takes for a date. */
const FIRST_DAY = "1900-01-01";
const LAST_DAY = "9998-12-31";

/**
 * Check a flag that takes one calendar day, such as `--week`. It must be
 * `YYYY-MM-DD`, a real date, and from 1900-01-01 to 9998-12-31 (the API's
 * range). Returns the value unchanged.
 */
export function parseDay(value: string, flag: string): string {
  const day = DATE.exec(value);
  if (!day) throw usageError(`${flag} must be a date (YYYY-MM-DD), not ${JSON.stringify(value)}.`);
  checkDay(day, value, flag);
  if (value < FIRST_DAY || value > LAST_DAY) {
    throw usageError(`${flag} must be from ${FIRST_DAY} to ${LAST_DAY}, not ${JSON.stringify(value)}.`);
  }
  return value;
}
