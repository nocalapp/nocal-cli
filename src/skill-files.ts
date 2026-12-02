// The agent skill (skills/nocal), built into nocal as text, so `nocal setup`
// can install it from npm and from the one-file binary alike.
import generated from "../skills/nocal/generated.md";
import reference from "../skills/nocal/reference.md";
import skill from "../skills/nocal/SKILL.md";

/** Each file of the skill folder, by name. */
export const SKILL_FILES: Readonly<Record<string, string>> = {
  "SKILL.md": skill,
  "reference.md": reference,
  "generated.md": generated,
};
