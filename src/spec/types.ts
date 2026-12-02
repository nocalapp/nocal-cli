/**
 * The shape of one generated command. `scripts/generate-commands.mjs` writes
 * a list of these to `src/generated/commands.ts`; `src/spec/run.ts` turns
 * each one into a Commander command. Data, not code, so a schema change
 * gives a small diff.
 */

/** The value type of a flag. `file` is a multipart file upload (a local path). */
export type ValueType = "string" | "integer" | "number" | "boolean" | "array" | "object" | "file";

/**
 * How the runtime reads and prints the response.
 *
 * - `json`: an object, printed as is.
 * - `page`: a DRF page `{count,next,previous,results}`. Prints `{items,next,count}`.
 * - `before`: `{<itemsKey>:[...],has_more}`, paged with `before=<last id>`. Prints `{items,next}`.
 * - `array`: a bare array. Prints `{items,next:null}`.
 * - `empty`: no body (204). Prints `{ok:true}` plus the path ids.
 * - `binary`: a file (for example a zip). Written to `--output`.
 */
export type ResponseKind =
  | { kind: "json" }
  | { kind: "page" }
  | { kind: "before"; itemsKey: string }
  | { kind: "array" }
  | { kind: "empty" }
  | { kind: "binary" };

export interface PathParamSpec {
  name: string;
  description?: string;
}

export interface FieldSpec {
  /** The API name. */
  name: string;
  /** The flag, without `--`. */
  flag: string;
  type: ValueType;
  required: boolean;
  enum?: string[];
  /** For `array`: the type of each item. */
  itemType?: ValueType;
  /** The API takes JSON null. The flag value `null` sends it. */
  nullable?: boolean;
  description?: string;
}

export interface BodySpec {
  contentType: "json" | "multipart";
  required: boolean;
  /** The body is too nested for flags: only `--input` sends it. */
  inputOnly: boolean;
  fields: FieldSpec[];
}

export interface CommandSpec {
  operationId: string;
  /** The command words, such as `["notes", "trash", "list"]`. Pinned in the manifest. */
  command: string[];
  method: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  /** The path template, such as `/notes/{id}/`. */
  path: string;
  /** One line for the parent command's list. */
  summary: string;
  /** The operation's full description from the schema. */
  description: string;
  /** The OAuth scopes the API needs (`x-oauth-scopes`). */
  scopes: string[];
  /** In path order. They become positional arguments. */
  pathParams: PathParamSpec[];
  /** Query parameters, without the paging ones. They become flags. */
  query: FieldSpec[];
  body: BodySpec | null;
  response: ResponseKind;
  /** Asks to confirm on a terminal; needs `--yes` in a script. */
  destructive: boolean;
  /** The API's page size cap for a `page` or `before` list, when below 100. */
  maxLimit?: number;
  /** Text-mode table columns for a list. */
  columns?: string[];
  /** Query parameters the command always sends, such as `flat=true`. */
  fixedQuery?: Record<string, string>;
  /** The question a destructive command asks. `<name>` becomes that path argument. */
  confirm?: string;
  /** A boolean field that makes the command a preview. When it is true, the command does not ask first. */
  previewFlag?: string;
}

/** Why a reserved command is not available yet (the manifest's `blocked` reason). */
export type BlockedReason = "no_oauth_scope" | "not_in_cli_cap" | "knox_only";

/** A reserved name: a hidden command that exits 2 with `not_available_yet`. */
export interface BlockedCommandSpec {
  command: string[];
  reason: BlockedReason;
  method: CommandSpec["method"];
  path: string;
  operationId: string;
}

/** A removed command: a hidden command that exits 2 with `command_removed`. */
export interface RemovedCommandSpec {
  command: string[];
  /** What to use instead. */
  message: string;
}
