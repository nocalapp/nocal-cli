import { sanitizeBody, stripControl, usageError } from "../errors.js";
import type { components } from "../generated/api.js";
import { withOrganizationAdvice } from "../http.js";
import type { ListOutput } from "../paging.js";
import { request } from "../request.js";
import type { CommandModule } from "./types.js";
import { threadLine, toReporterOutput, type ReporterOutput } from "./working-on.js";

type ApiMember = components["schemas"]["TeamMember"];
type ApiTeamThread = components["schemas"]["TeamThread"];

/** A thread as a teammate sees it. Public contract: add fields only. */
export interface TeamThreadOutput {
  id: string;
  title: string;
  /** active, waiting or done. More values may be added. */
  status: string;
  summary: string;
  last_activity_at: string;
  pinned: boolean;
}

/** A teammate in `nocal team list` output. Public contract: add fields only. */
export interface TeamMemberOutput {
  user: {
    id: number;
    /** The full name, else the email. */
    name: string;
    email: string;
    avatar_url: string | null;
  };
  /** True for your own card. */
  is_self: boolean;
  narrative: string;
  updated_at: string | null;
  /** "user", "agent", an assistant listed in `reporters`, or "". */
  updated_by: string;
  reporters: ReporterOutput[];
  threads: TeamThreadOutput[];
}

/**
 * `nocal team list --json` output. Public contract: add fields only.
 *
 * The API sends the whole team in one response, so `next` is always null
 * today.
 */
export interface TeamListOutput extends ListOutput<TeamMemberOutput> {
  organization: { id: string; name: string };
}

function toTeamThread(t: ApiTeamThread): TeamThreadOutput {
  return {
    id: t.id,
    title: t.title,
    status: t.status,
    summary: t.summary,
    last_activity_at: t.last_activity_at,
    pinned: t.pinned ?? false,
  };
}

export function toTeamMember(m: ApiMember): TeamMemberOutput {
  return {
    user: { id: m.user.id, name: m.user.name, email: m.user.email, avatar_url: m.user.avatar_url ?? null },
    is_self: m.is_self,
    narrative: m.narrative,
    updated_at: m.updated_at ?? null,
    updated_by: m.updated_by,
    reporters: (m.reporters ?? []).map(toReporterOutput),
    threads: (m.threads ?? []).map(toTeamThread),
  };
}

function teamText(team: TeamListOutput): string {
  const header = `${stripControl(team.organization.name)} (${stripControl(team.organization.id)})`;
  if (team.items.length === 0) return `${header}\nNo teammates share their Working on card yet.`;
  const blocks = team.items.map((m) => {
    const lines = [`${stripControl(m.user.name)} <${stripControl(m.user.email)}>${m.is_self ? " (you)" : ""}`];
    // Indent each line of the narrative under the name.
    if (m.narrative) lines.push(...sanitizeBody(m.narrative).split(/\r\n|\r|\n/).map((line) => `  ${line}`));
    lines.push(...m.threads.map(threadLine));
    if (m.updated_at) lines.push(`  Updated ${stripControl(m.updated_at)}`);
    return lines.join("\n");
  });
  return [header, ...blocks].join("\n\n");
}

export const teamCommand: CommandModule = (program, ctx) => {
  const team = program.command("team").description("See what your teammates are working on (read only)");

  team
    .command("list")
    .description("List your teammates' shared Working on cards")
    .option(
      "--org <id>",
      "The organization (default: the profile's org setting, else your active organization). Needed only when you have no active organization and are in more than one",
    )
    .addHelpText(
      "after",
      `
Only teammates who share their card are listed, you included. Each card shows
active and waiting threads, and threads done in the last 3 days. Threads a
teammate hid from the team are never listed.

Without --org, it reads your active organization. If you have no active
organization and are in more than one, the command exits 4 with error code
organization_required. error.details.choices lists {"id","name"}. Pass one id
with --org.

If your own card is not listed, it is not shared with your team. Share it in
the nocal app; the CLI cannot change that.

Output: {"organization":{"id","name"},"items":[member...],"next":null}.`,
    )
    .action(async (options: { org?: string }) => {
      if (options.org !== undefined && !options.org.trim()) throw usageError("--org needs an organization id.");
      const org = options.org ?? ctx.setting("org");
      let body;
      try {
        body = await request(ctx.api(), "get", "/agent/team/", { query: { organization_id: org } });
      } catch (err) {
        throw withOrganizationAdvice(err, "Pass --org <id>") ?? err;
      }
      const result: TeamListOutput = {
        organization: { id: body.organization.id, name: body.organization.name },
        items: (body.members ?? []).map(toTeamMember),
        next: null,
      };
      ctx.output().result(result, teamText);
    });
};
