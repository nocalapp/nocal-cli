import { describe, expect, expectTypeOf, it } from "vitest";
import type { components } from "../src/generated/api.js";
import type { ApiRequest } from "../src/http.js";
import { fillPath, request, toQuery } from "../src/request.js";

/** A fake ApiClient that records the request and answers with `body`. */
function fakeApi(body: unknown = {}) {
  const calls: Array<{ req: ApiRequest; options: unknown }> = [];
  return {
    calls,
    async requestJson<T>(req: ApiRequest, options?: unknown): Promise<T> {
      calls.push({ req, options });
      return body as T;
    },
  };
}

describe("typed request helper", () => {
  it("fills path parameters, URL-encoded", () => {
    expect(fillPath("/notes/{id}/", { id: "a b/c" })).toBe("/notes/a%20b%2Fc/");
    expect(() => fillPath("/notes/{id}/", {})).toThrow(/Missing path parameter "id"/);
  });

  it.each([".", ".."])("refuses the path value %j (usage error)", (value) => {
    expect(() => fillPath("/notes/{id}/", { id: value })).toThrow(expect.objectContaining({ code: "usage", exitCode: 2 }));
    expect(fillPath("/notes/{id}/", { id: "..." })).toBe("/notes/.../");
  });

  it("builds query pairs and skips undefined", () => {
    expect(toQuery({ a: 1, b: undefined, c: true, d: "", e: ["x", "y"] })).toEqual([
      ["a", "1"],
      ["c", "true"],
      ["d", ""],
      ["e", "x"],
      ["e", "y"],
    ]);
  });

  it("sends the method, path, query and body to requestJson", async () => {
    const api = fakeApi({ id: "n1" });
    await request(api, "patch", "/notes/{id}/", { path: { id: "n1" }, body: { title: "T" } });
    expect(api.calls[0]!.req).toEqual({ method: "PATCH", path: "/notes/n1/", query: [], json: { title: "T" } });
    await request(api, "get", "/notes/", { query: { folder_id: "f1", per_page: 5 } });
    expect(api.calls[1]!.req).toEqual({
      method: "GET",
      path: "/notes/",
      query: [
        ["folder_id", "f1"],
        ["per_page", "5"],
      ],
      json: undefined,
    });
  });

  it("asks for allowEmpty only for DELETE (any empty 204 is fine anyway)", async () => {
    const api = fakeApi();
    await request(api, "delete", "/notes/{id}/", { path: { id: "n1" } });
    await request(api, "get", "/me/");
    expect(api.calls.map((c) => c.options)).toEqual([{ allowEmpty: true }, { allowEmpty: false }]);
  });

  it("types the response from the schema and rejects bad calls", async () => {
    const api = fakeApi();
    const me = await request(api, "get", "/me/");
    expectTypeOf(me).toEqualTypeOf<components["schemas"]["User"]>();
    const note = await request(api, "get", "/notes/{id}/", { path: { id: "x" } });
    expectTypeOf(note).toEqualTypeOf<components["schemas"]["Note"]>();

    // These lines must not compile. `tsc --noEmit` (npm run typecheck) checks them.
    const neverRun = async () => {
      // @ts-expect-error: no such path
      await request(api, "get", "/nope/");
      // @ts-expect-error: /me/ has no POST
      await request(api, "post", "/me/");
      // @ts-expect-error: the path parameter is required
      await request(api, "get", "/notes/{id}/");
      // @ts-expect-error: wrong path parameter name
      await request(api, "get", "/notes/{id}/", { path: { note_id: "x" } });
      // @ts-expect-error: unknown query parameter
      await request(api, "get", "/notes/", { query: { bogus: 1 } });
      // @ts-expect-error: title must be a string
      await request(api, "post", "/notes/", { body: { title: 5 } });
    };
    expect(typeof neverRun).toBe("function");
  });
});
