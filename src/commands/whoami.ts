import type { CommandModule } from "./types.js";
import { describeUser, fetchMe, type UserOutput } from "./user.js";

/** `nocal whoami --json` output. Public contract: add fields only. */
export interface WhoamiOutput {
  user: UserOutput;
  api_url: string;
}

export const whoamiCommand: CommandModule = (program, ctx) => {
  program
    .command("whoami")
    .description("Show the nocal account you are logged in as")
    .action(async () => {
      const user = await fetchMe(ctx.api());
      const result: WhoamiOutput = { user, api_url: ctx.endpoints().apiUrl };
      ctx.output().result(result, (r) => `Logged in to ${r.api_url} as ${describeUser(r.user)}`);
    });
};
