import type { components } from "../generated/api.js";
import { request, type RequestClient } from "../request.js";

type ApiUser = components["schemas"]["User"];

/**
 * The user object in CLI JSON output. Part of the public contract: add
 * fields, never rename or remove them.
 */
export interface UserOutput {
  id: number;
  login_email: string;
  email: string;
  /** Null when the account has no name set (as the API sends it). */
  first_name: string | null;
  last_name: string | null;
}

export function toUserOutput(user: ApiUser): UserOutput {
  return {
    id: user.id,
    login_email: user.login_email,
    email: user.email,
    first_name: user.first_name ?? null,
    last_name: user.last_name ?? null,
  };
}

export function describeUser(user: UserOutput): string {
  const name = [user.first_name, user.last_name].filter(Boolean).join(" ");
  return name ? `${name} <${user.login_email}>` : user.login_email;
}

export async function fetchMe(api: RequestClient): Promise<UserOutput> {
  return toUserOutput(await request(api, "get", "/me/"));
}
