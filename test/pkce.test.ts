import { createHash } from "node:crypto";
import { describe, expect, it } from "vitest";
import { base64url, codeChallengeS256, generateCodeVerifier, generateState } from "../src/auth/pkce.js";

describe("PKCE", () => {
  it("makes a 43-character verifier from the unreserved set (RFC 7636 4.1)", () => {
    const verifier = generateCodeVerifier();
    expect(verifier).toHaveLength(43);
    expect(verifier).toMatch(/^[A-Za-z0-9\-._~]+$/);
  });

  it("makes a new verifier each time", () => {
    expect(generateCodeVerifier()).not.toBe(generateCodeVerifier());
  });

  it("matches the RFC 7636 appendix B S256 example", () => {
    expect(codeChallengeS256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")).toBe(
      "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
    );
  });

  it("makes an unpadded base64url challenge", () => {
    const verifier = generateCodeVerifier();
    const challenge = codeChallengeS256(verifier);
    expect(challenge).toMatch(/^[A-Za-z0-9_-]{43}$/);
    expect(challenge).toBe(base64url(createHash("sha256").update(verifier).digest()));
  });

  it("makes an unguessable state", () => {
    expect(generateState()).toMatch(/^[A-Za-z0-9_-]{32}$/);
    expect(generateState()).not.toBe(generateState());
  });
});
