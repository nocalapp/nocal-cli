import { agentCommand } from "./agent.js";
import { apiCommand } from "./api.js";
import { askCommand } from "./ask.js";
import { briefCommand } from "./brief.js";
import { calendarsCommand } from "./calendars.js";
import { conversationsCommand } from "./conversations.js";
import { completionCommand } from "./completion.js";
import { configCommand } from "./config.js";
import { eventsCommand } from "./events.js";
import { foldersCommand } from "./folders.js";
import { loginCommand } from "./login.js";
import { logoutCommand } from "./logout.js";
import { needsYouCommand } from "./needs-you.js";
import { notesCommand } from "./notes.js";
import { proposalsCommand } from "./proposals.js";
import { setupCommand } from "./setup.js";
import { tasksCommand } from "./tasks.js";
import { teamCommand } from "./team.js";
import type { CommandModule } from "./types.js";
import { updateCommand } from "./update.js";
import { weekCommand } from "./week.js";
import { whoamiCommand } from "./whoami.js";
import { workingOnCommand } from "./working-on.js";

/**
 * Every command, in help order. Each curated command is a `CommandModule` in
 * its own file.
 */
export const commands: CommandModule[] = [
  setupCommand,
  loginCommand,
  logoutCommand,
  whoamiCommand,
  notesCommand,
  foldersCommand,
  tasksCommand,
  weekCommand,
  eventsCommand,
  calendarsCommand,
  workingOnCommand,
  teamCommand,
  needsYouCommand,
  proposalsCommand,
  briefCommand,
  askCommand,
  conversationsCommand,
  agentCommand,
  apiCommand,
  configCommand,
  completionCommand,
  updateCommand,
];
