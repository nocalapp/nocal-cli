import { mkdtempSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { createHash, createHmac } from "node:crypto";
import {
  MAX_PAIR_ATTEMPTS,
  PAIR_CODE_TTL_MS,
  bearer,
  newPairCode,
  pairUrl,
  pairingProofs,
  readState,
  redeemPairCode,
  revokeAll,
  statePath,
  tokenValid,
} from "../src/agent/pairing.js";

const ORIGIN = "https://go.nocal.app";
const dir = () => mkdtempSync(join(tmpdir(), "nocal-pair-"));

describe("pairing", () => {
  it("trades a code once for a token tied to the origin", async () => {
    const config = dir();
    const code = await newPairCode(config, 1000);
    expect(statSync(statePath(config)).mode & 0o777).toBe(0o600);
    expect(JSON.stringify(await readState(config))).not.toContain(code);

    const result = await redeemPairCode(config, code, ORIGIN, 2000);
    expect(result.ok).toBe(true);
    const token = result.ok ? result.token : "";
    expect(JSON.stringify(await readState(config))).not.toContain(token);
    expect(await tokenValid(config, token, ORIGIN)).toBe(true);
    expect(await tokenValid(config, token, "http://localhost:5175")).toBe(false);
    expect(await tokenValid(config, "nca_wrong", ORIGIN)).toBe(false);
    expect(await tokenValid(config, undefined, ORIGIN)).toBe(false);

    // A second use fails.
    expect(await redeemPairCode(config, code, ORIGIN, 2000)).toEqual({ ok: false, reason: "no_code" });
  });

  it("refuses an expired code", async () => {
    const config = dir();
    const code = await newPairCode(config, 0);
    expect(await redeemPairCode(config, code, ORIGIN, PAIR_CODE_TTL_MS + 1)).toEqual({ ok: false, reason: "expired" });
  });

  it("drops the code after too many wrong guesses", async () => {
    const config = dir();
    const code = await newPairCode(config, 0);
    for (let i = 0; i < MAX_PAIR_ATTEMPTS; i++) {
      expect(await redeemPairCode(config, "guess", ORIGIN, 1)).toEqual({ ok: false, reason: "wrong_code" });
    }
    expect(await redeemPairCode(config, code, ORIGIN, 1)).toEqual({ ok: false, reason: "no_code" });
  });

  it("counts wrong guesses per code and starts again for a new code", async () => {
    const config = dir();
    await newPairCode(config, 0);
    for (let i = 0; i < MAX_PAIR_ATTEMPTS - 1; i++) await redeemPairCode(config, "guess", ORIGIN, 1);
    expect((await readState(config)).pending?.attempts).toBe(MAX_PAIR_ATTEMPTS - 1);
    const code = await newPairCode(config, 0);
    expect((await readState(config)).pending?.attempts).toBe(0);
    // One wrong guess no longer drops the new code.
    await redeemPairCode(config, "guess", ORIGIN, 1);
    expect((await redeemPairCode(config, code, ORIGIN, 1)).ok).toBe(true);
  });

  it("gives one token when the same code is sent twice at once", async () => {
    const config = dir();
    const code = await newPairCode(config, 0);
    const results = await Promise.all([1, 2, 3, 4].map(() => redeemPairCode(config, code, ORIGIN, 1)));
    expect(results.filter((r) => r.ok)).toHaveLength(1);
    expect((await readState(config)).tokens).toHaveLength(1);
  });

  it("proves it holds a pairing without the token", async () => {
    const config = dir();
    const code = await newPairCode(config, 0);
    const result = await redeemPairCode(config, code, ORIGIN, 1);
    const token = result.ok ? result.token : "";
    const nonce = "n".repeat(32);
    // What the page computes from its own token.
    const key = createHash("sha256").update(token).digest("hex");
    const expected = createHmac("sha256", key).update(nonce).digest("hex");
    expect(await pairingProofs(config, ORIGIN, nonce)).toEqual([expected]);
    expect(await pairingProofs(config, "https://other.example", nonce)).toEqual([]);
    expect(JSON.stringify(await pairingProofs(config, ORIGIN, nonce))).not.toContain(key);
  });

  it("revokes every pairing and the open code", async () => {
    const config = dir();
    const code = await newPairCode(config, 0);
    const result = await redeemPairCode(config, code, ORIGIN, 1);
    await newPairCode(config, 0);
    expect(await revokeAll(config)).toBe(1);
    expect(await tokenValid(config, result.ok ? result.token : "", ORIGIN)).toBe(false);
    expect(await readState(config)).toEqual({ version: 1, tokens: [], pending: null });
  });

  it("puts the code in the URL fragment", () => {
    const url = new URL(pairUrl("http://localhost:5175", 47821, "abc"));
    expect(url.search).toBe("");
    expect(new URLSearchParams(url.hash.slice(1)).get("nocal-agent-pair")).toBe("abc");
    expect(new URLSearchParams(url.hash.slice(1)).get("nocal-agent-port")).toBe("47821");
  });

  it("reads a bearer token", () => {
    expect(bearer("Bearer nca_abc-_1")).toBe("nca_abc-_1");
    expect(bearer("Basic x")).toBeUndefined();
    expect(bearer(undefined)).toBeUndefined();
  });
});
