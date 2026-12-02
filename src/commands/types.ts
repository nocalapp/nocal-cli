import type { Command } from "commander";
import type { CommandContext } from "../context.js";

/**
 * A command module. It adds one command (or a command group) to the program.
 * To add a command: write `src/commands/<name>.ts` that exports a
 * `CommandModule`, then list it in `src/commands/index.ts`.
 */
export type CommandModule = (program: Command, ctx: CommandContext) => void;
