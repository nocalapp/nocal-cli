import type { paths } from "./generated/api.js";
import { usageError } from "./errors.js";
import type { ApiClient, HttpMethod } from "./http.js";

/**
 * Typed API calls keyed on the generated `paths` type.
 *
 * `request(api, "get", "/notes/{id}/", { path: { id } })` checks the path,
 * its path and query parameters and its JSON body against the OpenAPI schema,
 * and returns the schema's success body type. A path and its response type
 * cannot drift apart: regenerate `src/generated/api.ts` and the compiler
 * shows every call that no longer fits.
 *
 * It is a thin layer over `ApiClient.requestJson`, so errors, the token
 * refresh, the timeout and the host guard all work the same way.
 */

export type Method = "get" | "post" | "put" | "patch" | "delete";

/** The paths that have an operation for `M`. */
export type PathsFor<M extends Method> = {
  [P in keyof paths]: [NonNullable<paths[P][M]>] extends [never] ? never : P;
}[keyof paths];

type Operation<P extends keyof paths, M extends Method> = NonNullable<paths[P][M]>;

type Params<Op> = Op extends { parameters: infer Ps } ? Ps : never;
type PathParams<Op> = Params<Op> extends { path: infer X } ? X : never;
type QueryParams<Op> = Params<Op> extends { query?: infer X } ? NonNullable<X> : never;
type JsonBody<Op> = Op extends { requestBody?: { content: { "application/json": infer B } } } ? B : never;

/** The JSON body of the first 2xx response the schema lists, or undefined for 204. */
export type SuccessBody<Op> = Op extends { responses: infer R }
  ? R extends { 200: { content: { "application/json": infer B } } }
    ? B
    : R extends { 201: { content: { "application/json": infer B } } }
      ? B
      : R extends { 204: unknown }
        ? undefined
        : unknown
  : never;

/** `K` is required with type `T`, unless `T` is never: then `K` must be left out. */
type RequiredUnlessNever<K extends string, T> = [T] extends [never] ? { [_ in K]?: never } : { [_ in K]: T };
/** `K` is optional with type `T`, unless `T` is never: then `K` must be left out. */
type OptionalUnlessNever<K extends string, T> = [T] extends [never] ? { [_ in K]?: never } : { [_ in K]?: T };

/** The `path`, `query` and `body` an operation takes. */
export type RequestOptions<Op> = RequiredUnlessNever<"path", PathParams<Op>> &
  OptionalUnlessNever<"query", QueryParams<Op>> &
  OptionalUnlessNever<"body", JsonBody<Op>>;

/** What `request` needs from an API client. */
export type RequestClient = Pick<ApiClient, "requestJson">;

/**
 * Put path parameters into a path template. Each value is URL-encoded. A
 * value of "." or ".." is refused: the URL parser would treat it as a path
 * step and send the request to another route.
 */
export function fillPath(template: string, params: Record<string, unknown> = {}): string {
  return template.replace(/\{([^}]+)\}/g, (_match, name: string) => {
    const value = params[name];
    if (value === undefined || value === null) throw new Error(`Missing path parameter "${name}" for ${template}`);
    const text = String(value);
    if (text === "." || text === "..") throw usageError(`${JSON.stringify(text)} is not a valid ${name}.`);
    return encodeURIComponent(text);
  });
}

/** Turn a query object into pairs. Skips undefined; arrays repeat the key. */
export function toQuery(query: Record<string, unknown> = {}): Array<[string, string]> {
  const pairs: Array<[string, string]> = [];
  for (const [key, value] of Object.entries(query)) {
    if (value === undefined) continue;
    for (const item of Array.isArray(value) ? value : [value]) pairs.push([key, item === null ? "" : String(item)]);
  }
  return pairs;
}

export async function request<M extends Method, P extends PathsFor<M>>(
  api: RequestClient,
  method: M,
  path: P,
  // `init` is required when the path has parameters to fill.
  ...[init]: [PathParams<Operation<P, M>>] extends [never]
    ? [init?: RequestOptions<Operation<P, M>>]
    : [init: RequestOptions<Operation<P, M>>]
): Promise<SuccessBody<Operation<P, M>>> {
  const options = (init ?? {}) as { path?: Record<string, unknown>; query?: Record<string, unknown>; body?: unknown };
  return api.requestJson<SuccessBody<Operation<P, M>>>(
    {
      method: method.toUpperCase() as HttpMethod,
      path: fillPath(path as string, options.path),
      query: toQuery(options.query),
      json: options.body,
    },
    // Any 204 may be empty. A DELETE may also answer 200 with no body.
    { allowEmpty: method === "delete" },
  );
}
