import { createHash, randomBytes } from "node:crypto";

export function base64url(buffer: Buffer): string {
  return buffer.toString("base64").replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

/** A PKCE code verifier (RFC 7636 section 4.1): 32 random bytes, 43 characters. */
export function generateCodeVerifier(): string {
  return base64url(randomBytes(32));
}

/** The S256 code challenge for a verifier (RFC 7636 section 4.2). */
export function codeChallengeS256(verifier: string): string {
  return base64url(createHash("sha256").update(verifier, "ascii").digest());
}

/** An unguessable `state` value to bind the callback to this login. */
export function generateState(): string {
  return base64url(randomBytes(24));
}
