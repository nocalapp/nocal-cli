import { mkdirSync, mkdtempSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { createHash, createHmac } from "node:crypto";
import {
  MAX_PAIR_ATTEMPTS,
  PAIR_CODE_TTL_MS,
  bearer,
  expectedPairProof,
  newPairCode,
  pairCodeProofs,
  pairUrl,
  pairingProofs,
  readState,
  redeemPairCode,
  revokeAll,
  splitPairCode,
  statePath,
  tokenValid,
} from "../src/agent/pairing.js";

const ORIGIN = "https://go.nocal.app";
const dir = () => mkdtempSync(join(tmpdir(), "nocal-pair-"));
/** Half A: what the page sends to POST /v1/pair. */
const halfA = (code: string) => splitPairCode(code)!.a;
const sha = (text: string) => createHash("sha256").update(text).digest("hex");

describe("pairing", () => {
  it("trades a code once for a token tied to the origin", async () => {
    const config = dir();
    const code = await newPairCode(config, 1000);
    expect(statSync(statePath(config)).mode & 0o777).toBe(0o600);
    expect(code).toMatch(/^[A-Za-z0-9_-]{22}\.[A-Za-z0-9_-]{22}$/);
    const { a, b } = splitPairCode(code)!;
    const saved = JSON.stringify(await readState(config));
    expect(saved).not.toContain(a);
    expect(saved).not.toContain(b);
    expect((await readState(config)).pending).toMatchObject({ a_hash: sha(a), b_hash: sha(b), attempts: 0 });

    const result = await redeemPairCode(config, halfA(code), ORIGIN, 2000);
    expect(result.ok).toBe(true);
    const token = result.ok ? result.token : "";
    expect(JSON.stringify(await readState(config))).not.toContain(token);
    expect(await tokenValid(config, token, ORIGIN)).toBe(true);
    expect(await tokenValid(config, token, "http://localhost:5175")).toBe(false);
    expect(await tokenValid(config, "nca_wrong", ORIGIN)).toBe(false);
    expect(await tokenValid(config, undefined, ORIGIN)).toBe(false);

    // A second use fails.
    expect(await redeemPairCode(config, halfA(code), ORIGIN, 2000)).toEqual({ ok: false, reason: "no_code" });
  });

  it("refuses an expired code", async () => {
    const config = dir();
    const code = await newPairCode(config, 0);
    expect(await redeemPairCode(config, halfA(code), ORIGIN, PAIR_CODE_TTL_MS + 1)).toEqual({ ok: false, reason: "expired" });
  });

  it("drops the code after too many wrong guesses", async () => {
    const config = dir();
    const code = await newPairCode(config, 0);
    for (let i = 0; i < MAX_PAIR_ATTEMPTS; i++) {
      expect(await redeemPairCode(config, "guess", ORIGIN, 1)).toEqual({ ok: false, reason: "wrong_code" });
    }
    expect(await redeemPairCode(config, halfA(code), ORIGIN, 1)).toEqual({ ok: false, reason: "no_code" });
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
    expect((await redeemPairCode(config, halfA(code), ORIGIN, 1)).ok).toBe(true);
  });

  it("gives one token when the same code is sent twice at once", async () => {
    const config = dir();
    const code = await newPairCode(config, 0);
    const results = await Promise.all([1, 2, 3, 4].map(() => redeemPairCode(config, halfA(code), ORIGIN, 1)));
    expect(results.filter((r) => r.ok)).toHaveLength(1);
    expect((await readState(config)).tokens).toHaveLength(1);
  });

  it("proves it holds a pairing without the token", async () => {
    const config = dir();
    const code = await newPairCode(config, 0);
    const result = await redeemPairCode(config, halfA(code), ORIGIN, 1);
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
    const result = await redeemPairCode(config, halfA(code), ORIGIN, 1);
    await newPairCode(config, 0);
    expect(await revokeAll(config)).toBe(1);
    expect(await tokenValid(config, result.ok ? result.token : "", ORIGIN)).toBe(false);
    expect(await readState(config)).toEqual({ version: 1, tokens: [], pending: null });
  });

  it("redeems half A only: the whole code and half B are wrong codes", async () => {
    const config = dir();
    const code = await newPairCode(config, 0);
    expect(await redeemPairCode(config, code, ORIGIN, 1)).toEqual({ ok: false, reason: "wrong_code" });
    expect(await redeemPairCode(config, splitPairCode(code)!.b, ORIGIN, 1)).toEqual({ ok: false, reason: "wrong_code" });
    expect((await redeemPairCode(config, halfA(code), ORIGIN, 1)).ok).toBe(true);
  });

  it("proves it made the open pair code, keyed by half B, without giving A or B", async () => {
    const config = dir();
    const code = await newPairCode(config, 0);
    const { a, b } = splitPairCode(code)!;
    const nonce = "p".repeat(32);
    // What the page computes: HMAC-SHA256(key = sha256(B) as hex text, nonce), in hex.
    const expected = createHmac("sha256", sha(b)).update(nonce).digest("hex");
    expect(expectedPairProof(code, nonce)).toBe(expected);
    const proofs = await pairCodeProofs(config, nonce, 1);
    expect(proofs).toEqual([expected]);
    expect(JSON.stringify(proofs)).not.toContain(a);
    expect(JSON.stringify(proofs)).not.toContain(sha(a));
    // A key from half A would not match.
    expect(proofs).not.toContain(createHmac("sha256", sha(a)).update(nonce).digest("hex"));
    // No open code, or an expired one: no proofs.
    expect(await pairCodeProofs(config, nonce, PAIR_CODE_TTL_MS + 1)).toEqual([]);
    await redeemPairCode(config, a, ORIGIN, 1);
    expect(await pairCodeProofs(config, nonce, 1)).toEqual([]);
    expect(expectedPairProof("not-a-code", nonce)).toBeNull();
  });

  it("reads a missing or broken file as empty, and throws on any other read error", async () => {
    const config = dir();
    expect(await readState(config)).toEqual({ version: 1, tokens: [], pending: null });
    writeFileSync(statePath(config), "{not json");
    expect(await readState(config)).toEqual({ version: 1, tokens: [], pending: null });
    // A pending code in the old one-hash shape is not a code.
    writeFileSync(statePath(config), JSON.stringify({ version: 1, tokens: [], pending: { hash: "x", expires_at: 9, attempts: 0 } }));
    expect((await readState(config)).pending).toBeNull();
    // A read error is not "not paired": it must not turn into a 401 or a write.
    const broken = dir();
    mkdirSync(statePath(broken));
    await expect(readState(broken)).rejects.toThrow();
    await expect(tokenValid(broken, "nca_abc", ORIGIN)).rejects.toThrow();
    await expect(newPairCode(broken, 0)).rejects.toThrow();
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
