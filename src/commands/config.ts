import { Argument } from "commander";
import { normalizeBaseUrl } from "../config.js";
import {
  CONFIG_KEYS,
  CONFIG_KEY_HELP,
  isConfigKey,
  parseConfigValue,
  unknownKeyError,
  type ConfigKey,
} from "../config-file.js";
import { stripControl } from "../errors.js";
import type { CommandModule } from "./types.js";

/** `nocal config list --json` output. Public contract: add fields only. */
export interface ConfigListOutput {
  profile: string;
  /** Every key `nocal config` knows. `null` when the profile does not set it. */
  values: Record<ConfigKey, string | number | null>;
}

/** `nocal config get|set|unset --json` output. Public contract: add fields only. */
export interface ConfigValueOutput {
  profile: string;
  key: ConfigKey;
  /** The saved value, or `null` when it is not set. */
  value: string | number | null;
}

/** The environment variable that wins over a key, if there is one. */
const ENV_FOR_KEY: Partial<Record<ConfigKey, string>> = { api_url: "NOCAL_API_URL", timeout: "NOCAL_TIMEOUT" };

function checkKey(key: string): ConfigKey {
  if (!isConfigKey(key)) throw unknownKeyError(key);
  return key;
}

function keyText(r: ConfigValueOutput): string {
  return r.value === null ? "" : stripControl(String(r.value));
}

export const configCommand: CommandModule = (program, ctx) => {
  const config = program
    .command("config")
    .description("Show and change CLI settings for a profile (config.json)")
    .addHelpText(
      "after",
      `
Keys:
${CONFIG_KEYS.map((k) => `  ${k.padEnd(8)} ${CONFIG_KEY_HELP[k]}`).join("\n")}

Settings belong to a profile: --profile <name>, else NOCAL_PROFILE, else
"default". Each profile also has its own saved logins (\`nocal login --profile <name>\`).
A flag or environment variable wins over a saved setting.

The file is config.json in the config directory: NOCAL_CONFIG_DIR, else
$XDG_CONFIG_HOME/nocal, else ~/.config/nocal (%APPDATA%\\nocal on Windows).
An unknown key exits 2.

Examples:
  nocal config set output json
  nocal config set api_url https://staging.example.com --profile staging
  nocal config get org
  nocal config list --json`,
    );

  config
    .command("list")
    .description("List the settings of the profile")
    .addHelpText("after", '\nOutput: {"profile","values":{"api_url","output","org","timeout"}}. A key that is not set is null.')
    .action(() => {
      const { profile, values } = ctx.settings();
      const result: ConfigListOutput = {
        profile,
        values: Object.fromEntries(CONFIG_KEYS.map((k) => [k, values[k] ?? null])) as ConfigListOutput["values"],
      };
      ctx.output().result(result, (r) => {
        const lines = CONFIG_KEYS.filter((k) => r.values[k] !== null).map((k) => `${k}=${stripControl(String(r.values[k]))}`);
        return lines.length > 0 ? lines.join("\n") : `No settings in profile ${r.profile}.`;
      });
    });

  config
    .command("get")
    .description("Print one setting of the profile")
    .addArgument(new Argument("<key>", "The setting").choices(CONFIG_KEYS))
    .addHelpText("after", '\nOutput: {"profile","key","value"}. value is null when the key is not set; text mode then prints an empty line.')
    .action((rawKey: string) => {
      const key = checkKey(rawKey);
      const { profile, values } = ctx.settings();
      const result: ConfigValueOutput = { profile, key, value: values[key] ?? null };
      ctx.output().result(result, keyText);
    });

  config
    .command("set")
    .description("Save one setting in the profile")
    .addArgument(new Argument("<key>", "The setting").choices(CONFIG_KEYS))
    .argument("<value>", "The value")
    .addHelpText("after", '\nOutput: {"profile","key","value"}.')
    .action(async (rawKey: string, raw: string) => {
      const key = checkKey(rawKey);
      const value = parseConfigValue(key, raw, key, normalizeBaseUrl);
      const { profile, file } = ctx.settings();
      await file.set(profile, key, value);
      const env = ENV_FOR_KEY[key];
      if (env && ctx.runtime.env[env]) ctx.output().note(`Note: ${env} is set, and it wins over this setting until you unset it.`);
      const result: ConfigValueOutput = { profile, key, value };
      ctx.output().result(result, (r) => `Set ${r.key} to ${keyText(r)} in profile ${r.profile}.`);
    });

  config
    .command("unset")
    .description("Remove one setting from the profile")
    .addArgument(new Argument("<key>", "The setting").choices(CONFIG_KEYS))
    .addHelpText("after", '\nOutput: {"profile","key","value":null}. Removing a key that is not set is not an error.')
    .action(async (rawKey: string) => {
      const key = checkKey(rawKey);
      const { profile, file } = ctx.settings();
      const removed = await file.unset(profile, key);
      const result: ConfigValueOutput = { profile, key, value: null };
      ctx
        .output()
        .result(result, (r) => (removed ? `Removed ${r.key} from profile ${r.profile}.` : `${r.key} is not set in profile ${r.profile}.`));
    });
};
