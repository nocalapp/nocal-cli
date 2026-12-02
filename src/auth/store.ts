import { readFile, rm } from "node:fs/promises";
import { join } from "node:path";
import { DEFAULT_PROFILE } from "../config-file.js";
import { CliError, ExitCode } from "../errors.js";
import { hasOwn, isRecord } from "../json.js";
import { withFileLock, writePrivateJson, type FileLockOptions, type PrivateFileOptions } from "../private-file.js";
import type { StoredTokens } from "./oauth.js";

/** Saved credentials, one entry per API base URL (within one profile). */
export interface TokenStore {
  get(apiUrl: string): Promise<StoredTokens | null>;
  /**
   * Save an entry. Merges into the saved entry: fields in `tokens` win
   * (an undefined value removes the field), other saved fields stay.
   */
  set(apiUrl: string, tokens: StoredTokens): Promise<void>;
  /** Returns true if there was an entry to delete. */
  delete(apiUrl: string): Promise<boolean>;
  /**
   * Throw if the store cannot be changed (for example, a newer CLI saved
   * it). Call this before any step with a side effect elsewhere, such as a
   * refresh that rotates the server's refresh token.
   */
  assertWritable(): Promise<void>;
}

/**
 * The file format. `version` goes up only for a change an older CLI cannot
 * read safely. Unknown top-level keys and unknown entry fields are kept on
 * write, so an older CLI does not drop what a newer one saved.
 */
interface CredentialsFile {
  version: number;
  /** The `default` profile's logins. */
  hosts: Record<string, StoredTokens>;
  /** Other profiles: `{"<name>": {"hosts": {...}}}`. */
  profiles?: Record<string, { hosts?: Record<string, StoredTokens>; [key: string]: unknown }>;
  [key: string]: unknown;
}

export const CREDENTIALS_FILE_VERSION = 1;
export const CREDENTIALS_FILE_NAME = "credentials.json";

export function credentialsPath(configDirectory: string): string {
  return join(configDirectory, CREDENTIALS_FILE_NAME);
}

/** Merge a new entry into a saved one. The new entry wins; undefined removes a field. */
export function mergeEntry(saved: StoredTokens | undefined, next: StoredTokens): StoredTokens {
  const merged: Record<string, unknown> = { ...saved, ...next };
  for (const key of Object.keys(merged)) if (merged[key] === undefined) delete merged[key];
  return merged as StoredTokens;
}

export interface FileTokenStoreOptions extends PrivateFileOptions {
  /**
   * The profile whose logins this store reads and writes. Default:
   * `default`, whose logins sit in the top-level `hosts` map, as in every
   * earlier CLI. Other profiles sit in `profiles.<name>.hosts`.
   */
  profile?: string;
  /** Lock timing (tests). */
  lock?: FileLockOptions;
}

/**
 * Stores tokens in a JSON file that only the current user can read or write
 * (mode 0600, in a 0700 directory). Writes go to a new temp file first and
 * then replace the real file, so a crash never leaves half a file.
 *
 * Profiles: the `default` profile uses the top-level `hosts` map, so a file
 * from an older CLI is the default profile as it is, with no migration. A
 * named profile uses `profiles.<name>.hosts`. An older CLI keeps the
 * `profiles` key when it writes (it keeps unknown top-level keys), so the
 * format version stays 1 and an older CLI can still refresh its login.
 */
export class FileTokenStore implements TokenStore {
  private readonly profile: string;

  constructor(
    readonly filePath: string,
    private readonly options: FileTokenStoreOptions = {},
  ) {
    this.profile = options.profile ?? DEFAULT_PROFILE;
  }

  async assertWritable(): Promise<void> {
    this.assertVersion(await this.read());
  }

  async get(apiUrl: string): Promise<StoredTokens | null> {
    const hosts = this.hostsOf(await this.read(), false);
    return hosts && hasOwn(hosts, apiUrl) ? (hosts[apiUrl] as StoredTokens) : null;
  }

  async set(apiUrl: string, tokens: StoredTokens): Promise<void> {
    // Read, change and write under the lock, so a write from another
    // process (another profile, or a refresh) is not lost.
    await withFileLock(this.filePath, async () => {
      const data = await this.read();
      this.assertVersion(data);
      const hosts = this.hostsOf(data, true)!;
      hosts[apiUrl] = mergeEntry(hasOwn(hosts, apiUrl) ? (hosts[apiUrl] as StoredTokens) : undefined, tokens);
      await this.write(data);
    }, this.options.lock);
  }

  async delete(apiUrl: string): Promise<boolean> {
    return withFileLock(this.filePath, () => this.deleteLocked(apiUrl), this.options.lock);
  }

  private async deleteLocked(apiUrl: string): Promise<boolean> {
    const data = await this.read();
    const hosts = this.hostsOf(data, false);
    if (!hosts || !hasOwn(hosts, apiUrl)) return false;
    this.assertVersion(data);
    delete hosts[apiUrl];
    if (this.profile !== DEFAULT_PROFILE && Object.keys(hosts).length === 0) {
      const profiles = data.profiles as Record<string, Record<string, unknown>>;
      const entry = profiles[this.profile]!;
      if (Object.keys(entry).every((key) => key === "hosts")) delete profiles[this.profile];
      if (Object.keys(profiles).length === 0) delete data.profiles;
    }
    const otherKeys = Object.keys(data).filter((key) => key !== "version" && key !== "hosts");
    if (Object.keys(data.hosts).length === 0 && otherKeys.length === 0) {
      await rm(this.filePath, { force: true });
    } else {
      await this.write(data);
    }
    return true;
  }

  /** The hosts map of this store's profile. With `create`, adds it when missing. */
  private hostsOf(data: CredentialsFile, create: boolean): Record<string, StoredTokens> | undefined {
    if (this.profile === DEFAULT_PROFILE) return data.hosts;
    if (!isRecord(data.profiles)) {
      if (!create) return undefined;
      data.profiles = {};
    }
    const profiles = data.profiles as Record<string, unknown>;
    if (!hasOwn(profiles, this.profile) || !isRecord(profiles[this.profile])) {
      if (!create) return undefined;
      profiles[this.profile] = {};
    }
    const entry = profiles[this.profile] as Record<string, unknown>;
    if (!isRecord(entry.hosts)) {
      if (!create) return undefined;
      entry.hosts = {};
    }
    return entry.hosts as Record<string, StoredTokens>;
  }

  private async read(): Promise<CredentialsFile> {
    let text: string;
    try {
      text = await readFile(this.filePath, "utf8");
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") return { version: CREDENTIALS_FILE_VERSION, hosts: {} };
      throw err;
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(text);
    } catch {
      throw new Error(`The credentials file is not valid JSON: ${this.filePath}. Delete it and run \`nocal login\`.`);
    }
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
      throw new Error(`The credentials file is not a JSON object: ${this.filePath}. Delete it and run \`nocal login\`.`);
    }
    const file = parsed as Partial<CredentialsFile>;
    return {
      ...file,
      version: typeof file.version === "number" ? file.version : CREDENTIALS_FILE_VERSION,
      hosts: typeof file.hosts === "object" && file.hosts !== null ? file.hosts : {},
    };
  }

  /** A newer CLI wrote a format this one does not know. Do not overwrite it. */
  private assertVersion(data: CredentialsFile): void {
    if (data.version > CREDENTIALS_FILE_VERSION) {
      throw new CliError(
        `The credentials file ${this.filePath} was saved by a newer nocal CLI (format ${data.version}). Upgrade nocal to change your login.`,
        { code: "error", exitCode: ExitCode.Error },
      );
    }
  }

  private async write(data: CredentialsFile): Promise<void> {
    await writePrivateJson(this.filePath, data, this.options);
  }
}
