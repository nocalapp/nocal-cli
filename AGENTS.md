# Agent guidance (nocal-cli)

For any agent working in this repo (Claude Code, Codex, Cursor and others).

## What this is

`nocal` is a command-line client for the nocal REST API. It serves scripts and
coding agents. It calls the REST API directly. It is not an MCP client and
runs no model.

One exception: `nocal agent` (`src/agent/`) is a local companion server for
the nocal web app. It starts Claude Code, Codex or Gemini CLI with fixed,
locked-down flags and nocal's MCP server as its only tool source. It never
sends the user's nocal login anywhere: the run carries its own run token
from the API. Keep its security checks (loopback bind, Host and Origin
checks, pairing, the start request validation in `server.ts`) on every
route. The model runs in the local CLI: never call nocal's cloud AI from
the CLI. Each run sets `NOCAL_AGENT=1` (`childEnv` in `runner.ts`), so it
counts as an AI agent's run (`src/agent-run.ts`), and `NOCAL_AGENT_RUN=1`,
which only nocal sets.

The second exception: `nocal ask` (`src/agent/ask.ts`) starts a local run
through the API and runs the same engines the same way, with the run token
only. It checks the API's start answer with the companion's
`validateStart`, and never calls nocal's cloud AI. It refuses to run
inside a nocal agent run (`NOCAL_AGENT_RUN` or `NOCAL_RUN_TOKEN`).

## Rules

1. Branch off `main`. Never push to `main`. Open PRs as drafts.
2. **Commands, flags, `--json` output, error codes and exit codes are a public
   contract.** Add new ones freely. Never rename or remove one, and never
   change what a field means. Update the README tables and `CHANGELOG.md` when
   you add one.
3. Follow the JSON output rules below for every curated command.
4. There are two kinds of command. Curated commands are hand-written in
   `src/commands/`. Generated commands come only from the manifest
   (`manifest/*.json`, see `manifest/README.md`): one command per API
   operation the manifest maps to a `command`. Do not hand-edit
   `src/generated/`. A curated command takes over an operation when its
   manifest entry says `curated`. The manifest pins each command name: never
   rename a shipped command, even when the API's `operationId` changes. Run
   `npm run generate` after you change the schema or the manifest;
   `test/drift.test.ts` fails when they disagree. `manifest/_surface.json`
   locks each generated command's arguments, flags and output: a change may
   add to it, never take away. To retire a command, give it a `removed`
   tombstone there (see `manifest/README.md`). Follow the naming rules in
   `manifest/README.md` (verbs, id flags, PUT twins, agent commands).
5. The CLI must never approve or reject agent proposals. Do not add a
   command for it. `ApiClient.request` refuses every path that can decide a
   proposal, in any spelling, with `approve_requires_nocal`
   (`src/guard.ts`): the REST approve, reject and undo routes and the MCP endpoint
   `/mcp`. Keep that check on the one path every request takes, and add any
   new deciding route to it.
6. Never publish to npm. The maintainer decides the package name and publishing.
7. No secrets in code. Do not read `.env` files.
8. The agent skill in `skills/nocal/` must match the CLI. When you add or
   change a command, flag, JSON field or exit code, update
   `skills/nocal/SKILL.md` (and `reference.md` for JSON shapes) in the same
   PR. `test/skill.test.ts` fails if the skill names a command or flag that
   does not exist.

## JSON output rules

The README's "The JSON contract" section is the source of truth. In short:

1. Every curated command prints one top-level JSON object. Never print a bare
   array or a bare value.
2. Lists print `{"items":[...],"next":<cursor or null>}`.
3. A missing value is `null`, as the API sends it. Do not turn it into `""`.
4. Errors go to stderr as `{"error":{"code","message"}}`, plus `status` for
   HTTP errors and `details` (the API's error body) when there is one. The
   error object may gain fields. Throw a `CliError` (`src/errors.ts`); do not
   print errors yourself.
5. Only add. Never rename or remove a command, flag, field, error code or
   exit code, and never change what one means.
6. Exit codes are coarse classes. A new condition (for example
   `insufficient_scope`, `approval_required` or `rate_limited`) gets a new
   error code on an existing exit code. Add a new exit code only when a shell
   script must branch on it differently.
7. A conflict error carries the current value at the top level of the error
   object, as `current_<precondition>`, named after the flag the caller
   passes back. For example, `--expected-last-modified` goes with
   `current_last_modified`. Use `toConflictError()` in `src/errors.ts`.

## Terminal output

In human mode, never print API text raw. Run `stripControl()` on one-line
text (titles, names, ids from the API) and `sanitizeBody()` on multi-line
text (a note body, a description). Both are in `src/errors.ts`. JSON output
stays as the API sent it.

## Add a command

1. Write `src/commands/<name>.ts`. Export a `CommandModule` (see
   `src/commands/types.ts`).
2. Define an exported `<Name>Output` interface for the `--json` shape, and
   comment it "Public contract: add fields only."
3. Call the API with `request(ctx.api(), "get", "/notes/{id}/", { path, query, body })`
   from `src/request.ts`. It checks the path, its parameters and its body
   against the generated schema types, and returns the schema's response
   type. It throws a `CliError` with the right exit code for an error status,
   a timeout or a body that is not JSON. Do not call `requestJson<T>` with a
   hand-written `T` in a curated command.
4. For a list, add `--limit` and `--cursor` with `addPageOptions()`, read
   them with `pageQuery()`, build the output with `toListOutput()` and the
   text with `listText()` (`src/paging.ts`). Lists print
   `{"items":[...],"next":...}`.
5. Print with `ctx.output().result(data, toText)`: JSON for scripts, `toText`
   for a terminal. Send notes for people to `ctx.output().note(...)`.
6. Register the module in `src/commands/index.ts`.
7. Add tests in `test/` with a mocked `fetch` (see `test/helpers.ts`). Cover
   the JSON output, the text output and each error path.
8. Add the command and its JSON shape to the README tables and
   `CHANGELOG.md`.
9. Add the command to `skills/nocal/SKILL.md` if agents should use it, and
   its JSON shape to `skills/nocal/reference.md`.

## Before you push

```sh
npm run typecheck
npm test
npm run build
```

Use Node.js 22 or later (see `.nvmrc`).

Tests must not make real network calls. Mock `fetch` (see `test/helpers.ts`).
The loopback login tests talk to a local server on 127.0.0.1 only.

`test/harness-golden.test.ts` compares each CLI's flags, env, run files and
stream parser cases with `crates/nocal-harness/fixtures/harness-golden.json`.
The Rust crate's `golden_tests.rs` reads the same file. After a deliberate
change in `src/agent/`, write it again with
`UPDATE_GOLDEN=1 npx vitest run test/harness-golden.test.ts`, review the
diff, and make `cargo test` pass.

## Rust

The CLI is moving to Rust. The TypeScript CLI stays the reference until the
Rust CLI replaces it. The Cargo workspace is the root `Cargo.toml`, with one
crate per folder in `crates/`. Use std where you can, and no async runtime.
Before you push Rust changes:

```sh
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
```

`crates/nocal` builds the Rust `nocal` binary. It must behave exactly like
the TypeScript CLI: the same commands, flags, help, `--json` output, error
codes and exit codes. It ports every command: the core (global flags,
profiles and `config`, the token store and refresh, the HTTP client and
its guards, `api`, `whoami` and the generated commands) and every curated
command, `setup`, `completion` and `update` (with the update notice,
`src/update.rs`) included. `setup` builds `skills/nocal/*.md` in with
`include_str!`, and `src/style.rs` is its `Pen`. A Rust `nocal update` downloads the same release assets
and `SHA256SUMS` as the Bun build, so each build can update to the other;
a Rust build in cargo's `target/` folder counts as a source checkout and
never replaces itself. `src/args.rs` copies Commander's
parsing, errors and help layout, so do not swap it for clap. The generated
commands come from `spec/commands.json`, which `npm run generate` writes
next to `src/generated/commands.ts`; the drift check covers both. A new
curated command is a `commands/<name>.rs` with `pub fn command() -> Cmd`
(its action is `Action::Run(fn)`), plus one line in `commands::all()`.
Run the contract suite on it with
`cargo build -p nocal && NOCAL_BIN=target/debug/nocal cargo test -p nocal-contract`.
CI runs the suite on both builds. The Rust build skips the cases and
commands in `crates/nocal-contract/pending.json`; when you port a command,
remove its entries (a pending case that passes fails the run).

Rules for the parts still to port:

- `login`, the companion (`agent serve`, pairing) and `update` must use
  `ring` (already linked through rustls) for random bytes, SHA-256 and
  HMAC. Never use `private_file::random_hex` for them: it is unique, not
  secret, and is only for temp file names.
- The companion must reuse `config::is_loopback_host`, and keep the TS
  check that a run's MCP URL is under the default API or a configured API
  URL (`mcpUrlAllowed` in `src/agent/origins.ts`) before it calls
  `nocal_harness::run`.

`crates/nocal-harness` runs nocal's agent through a local coding-agent CLI
(Claude Code, Codex or Gemini CLI): detection, flags, env, run files,
stream parsers and the runner. It has no Tauri and no HTTP code. The nocal
desktop app uses it too, so keep its public API stable.

`crates/nocal-contract` is the black-box contract suite: it runs any
`nocal` binary against a fake API server and checks commands, flags,
`--json` output, error codes, exit codes and the requests sent. The cases
in `crates/nocal-contract/cases/` are recorded from the TypeScript build,
and the Rust CLI must pass them too. Run it with
`NOCAL_BIN="node dist/index.js" cargo test -p nocal-contract` after
`npm run build`. When you change what a command does on purpose, record
again with `RECORD=1` and review the diff. The help walk
(`tests/help.rs`) checks command and flag names, and compares each
command's help text byte for byte with `help-text.json`. After a change
to help text, record both files again with `RECORD=1`. See
`crates/nocal-contract/README.md`.

## Layout

| Path | What it holds |
| --- | --- |
| `src/index.ts` | The `nocal` bin entry. Exits quietly on a broken pipe. |
| `src/cli.ts` | Builds the program, maps errors to exit codes, turns Commander errors into usage errors. |
| `src/context.ts` | The `Runtime` (streams, env, fetch; tests pass fakes) and the per-command context. |
| `src/config.ts` | API and auth URLs, the https rule, the config directory, `NOCAL_TIMEOUT`. |
| `src/config-file.ts` | Profiles (`--profile`, `NOCAL_PROFILE`) and `config.json`: the `nocal config` keys and their checks. |
| `src/json.ts` | `isRecord` and `hasOwn`: the one guard for parsed JSON objects. |
| `src/private-file.ts` | Writes `credentials.json`, `config.json` and the agent companion's files safely (0600, temp file, then rename), a cross-process file lock, and private (0700) folders. |
| `src/commands/config.ts` | `config list`, `get`, `set` and `unset`. |
| `src/commands/completion.ts` | `completion bash\|zsh\|fish`: builds the script from the Commander tree, generated commands included. |
| `src/commands/` | One file per command. Register new ones in `src/commands/index.ts`. |
| `src/commands/user.ts` | The shared user object for `whoami` and `login`. |
| `src/commands/notes.ts` | `notes list`, `get`, `create` and `edit` (Markdown, `--create` for `d:`, `w:` and `e:` ids), `pin`, `unpin`, `trash restore` and `trash empty`, and the `d:`, `w:` and `e:` note ids. |
| `src/commands/folders.ts` | `folders tree`: the folder tree as indented text, and the tree reader `notes pin` uses. The other folder commands are generated. |
| `src/commands/tasks.ts` | `tasks list`, `add`, `done` and `undo`. `add` is not idempotent: never retry it. |
| `src/commands/week.ts` | `week start`: create the week's note, blank or copied from the last weekly note. Never overwrites text (`weekly_note_exists`). |
| `src/commands/events.ts` | `events list` (with `--view` and `--no-expand`) and `events get` (one id, or `--many` ids in one batch request). Read only. |
| `src/commands/calendars.ts` | `calendars list` and `calendars get` (read only). |
| `src/commands/brief.ts` | `brief today`: the agent's brief and close for today (read only). |
| `src/commands/working-on.ts` | `working-on get` and `working-on update` (one thread per update; never the narrative or `team_visible`). |
| `src/commands/team.ts` | `team list` (read only), with `--org` advice on `organization_required`. |
| `src/commands/needs-you.ts` | `needs-you list` and `needs-you dismiss`. |
| `src/commands/proposals.ts` | `proposals list` and `proposals get` (read only; never approve or reject). |
| `src/commands/agent.ts` | `agent serve`, `install`, `uninstall`, `status`, `pair`, `unpair`, `engines` and `test`: the local agent companion and its always-on service, and the engines `nocal ask` uses. `installCompanion()` is shared with `nocal setup`. |
| `src/agent/` | The companion: HTTP server and its checks (`server.ts`, `origins.ts`), pairing (`pairing.ts`), the per-CLI flags and stream parsers (`claude.ts`, `codex.ts`, `gemini.ts`, picked in `harness.ts`), detection (`detect.ts`), the run process (`runner.ts`), and the always-on service per OS (`service.ts`): the macOS LaunchAgent (`launchagent.ts`), the systemd user unit (`systemd.ts`) and the Windows Scheduled Task (`schtasks.ts`). `xml.ts` escapes text for the plist and the task XML. Every command the service code runs (launchctl, systemctl, schtasks, netstat, taskkill) goes through `AgentRuntime.exec`, so tests fake it. CLI runs (`runner.ts`) use `spawn` directly. |
| `src/commands/ask.ts` | `ask`: run nocal's agent through the user's own Claude Code, Codex or Gemini CLI (`--engine`, `--model`, `--continue`, `--conversation`). Also `agent engines` and `agent test`, which `agent.ts` registers. Refuses inside a nocal agent run (`agent_not_allowed`). |
| `src/commands/conversations.ts` | `conversations list` and `conversations get`: ask runs (local and from the app) grouped by conversation. |
| `src/agent/ask.ts` | The ask flow: pick a ready CLI, start the run (`POST /agent/runs/local/`), run it with `runner.ts`, map start errors, and the conversation lookups. `RunFieldsNext` reads the newer run fields as optional, so the CLI still works with APIs older than 4.3.0. |
| `src/agent/report.ts` | `RunReporter`: posts an ask run's text, heartbeat and finish to `/agent/runs/{id}/report/` with the run token. Keeps unsent texts for the next report, skips a heartbeat while a report is on its way, and bounds the final flush. |
| `src/request.ts` | The typed request helper, keyed on the generated `paths` type. |
| `src/paging.ts` | `--limit` and `--cursor`, the versioned cursor token, and the `{items, next}` list shape. |
| `src/dates.ts` | Parses `--from` and `--to` (dates are local days), and one-day flags such as `--week`. |
| `src/body.ts` | `-F` and `-f` field parsing and the JSON body they build, for `nocal api` and generated commands. |
| `src/download.ts` | `--output` for `nocal api` and generated downloads: stream to a temp file, then rename. |
| `src/input.ts` | Reads a file or stdin (`-`) for `--file` and `--input`. |
| `src/options.ts` | `collect()`: the parser for a flag you can repeat, such as `--link` or `-F`. |
| `src/auth/` | PKCE, the loopback callback server, the OAuth client, the token store and the session. |
| `src/http.ts` | The API client: User-Agent, bearer token, timeout, host guard, refresh on 401 and retry once. |
| `src/guard.ts` | Refuses requests that could decide an agent proposal: approve, reject and undo routes and `/mcp` (`approve_requires_nocal`). |
| `src/output.ts` | JSON or text output, and errors on stderr. |
| `src/errors.ts` | Exit codes, error codes, `CliError`, `SilentExit`, the `conflict` error, and the terminal text cleaners. |
| `src/version.ts` | The CLI version and User-Agent. |
| `src/commands/setup.ts` | `setup`: sign in, tab completion, the Claude Code skill and the agent companion, as questions at a terminal; the commands to run without one. |
| `src/commands/update.ts` | `update`: replace the one-file binary (checksum, then a `--version` run, then a rename), or update an npm install with npm. |
| `src/update.ts` | The update helpers and the update notice (every 4 hours, in the background; `update-check.json`). |
| `src/style.ts` | `Pen`: the marks (`✓`, `!`, `✗`, `›`, `$`) and colours for setup, update and the notice. Colour only at a terminal, off with NO_COLOR or TERM=dumb. |
| `src/agent-run.ts` | `agentRun()`: the variables that mark an AI agent's run (`NOCAL_AGENT`, `CLAUDECODE` and others). Agents get no notice and may not run `update` or `setup --yes`. |
| `src/skill-files.ts` | The agent skill (`skills/nocal/*.md`), built into the bundle as text for `nocal setup`. |
| `.github/workflows/release.yml` | On a `v*` tag only: the tag must match `crates/nocal/Cargo.toml`, `package.json` and `npm/cli/package.json`; the five Rust `nocal` binaries (Linux static musl), each smoke tested on its own OS; `SHA256SUMS`; the GitHub release; then, for a version without `-`, the npm packages: the same five programs (checked against the release's `SHA256SUMS`) in five platform packages, smoke tested through npm in `npm-pack` (no OIDC token), then published by `npm-publish` (the only job with the token): the platform packages first, then `@nocal/cli`, through npm trusted publishing (no token). A package npm already has at that version with the same bytes is skipped, so a failed run can be run again; other bytes fail the run. See "Release: npm packages". |
| `npm/cli/` | The `@nocal/cli` npm package: `bin/nocal.cjs`, a launcher with no dependencies that finds the platform package (`@nocal/cli-<os>-<cpu>`, an optional dependency at the same version) and runs its program, and `package.json`. Bump its version, and its five `optionalDependencies`, with `crates/nocal/Cargo.toml`: a unit test checks them. The root `package.json` is private: it is only the TypeScript build's. |
| `scripts/npm-packages.mjs` | Makes the five platform packages from the release programs, copies `npm/cli` with the README and LICENSE, and runs `npm pack` on each. `--allow-missing` packs only the programs that are there. |
| `scripts/npm-smoke.sh` | Installs the packed packages from a local registry (`scripts/npm-local-registry.mjs`, on 127.0.0.1) into a temp prefix, and runs `scripts/release-smoke.sh` through the npm bin shim, then checks the exit code, the install method npm and npx, and the launcher's error without its program. macOS and Linux. |
| `scripts/npm-publish.sh` | The release workflow's npm publish, in order. Skips a version npm has with the same integrity, fails on other bytes. `npm-smoke.sh` runs it against its local registry. Never run it by hand against npmjs.com. |
| `scripts/release-package.sh` | Fails on a missing binary or one over 8 MB, writes the `.gz` files and `SHA256SUMS` with the names the installers and `nocal update` use. Run it on local builds to check a release. |
| `scripts/release-smoke.sh` | Runs a built binary's `--version` (must print the bare version), `--help`, and `completion bash` once that command exists. |
| `.cargo/config.toml` | Links the C runtime into Windows builds (`crt-static`), so `nocal.exe` needs no Visual C++ Redistributable. |
| `src/generated/api.ts` | REST types. Do not edit by hand; run `npm run generate`. |
| `src/generated/commands.ts` | The generated command specs. Do not edit by hand; run `npm run generate`. |
| `src/spec/` | The runtime for generated commands: `types.ts` (the spec shape) and `run.ts` (spec to Commander command, request, output, and the hidden stubs for blocked and removed names). |
| `src/confirm.ts` | `confirmAction()`: asks on a terminal, else needs `--yes` (`confirmation_required`, exit 2). |
| `schema/nocal-api.json` | The vendored API schema, pinned to an API release. Update with `npm run sync:schema`. |
| `manifest/` | Maps every API operation to a generated command, a curated command or an exclusion. `_surface.json` is the surface lock. |
| `scripts/generate-commands.mjs` | Builds `src/generated/commands.ts`, `spec/commands.json`, `skills/nocal/generated.md` and `manifest/_surface.json`; `--check` is the drift check and the surface lock. |
| `scripts/reserved-flags.mjs` | The flags the CLI adds itself, which a schema field may not use. `test/reserved-flags.test.ts` checks it against the real program. |
| `scripts/sync-schema.mjs` | Vendors a released API schema into `schema/`. |
| `skills/nocal/` | The Agent Skill for coding agents: `SKILL.md` (how to use the CLI) and `reference.md` (JSON shapes). |
| `scripts/generate-api.mjs` | Builds `src/generated/api.ts` from `schema/nocal-api.json`, or a schema file or URL. |
| `Cargo.toml` | The Cargo workspace and the size-tuned release profile. |
| `crates/nocal/` | The Rust `nocal` binary: `args.rs` (Commander-compatible parser and help), `context.rs`, `spec.rs` (generated commands from `spec/commands.json`), `commands/` and ports of the TS modules with the same names. |
| `spec/commands.json` | The generated command specs as JSON, for the Rust CLI. Do not edit by hand; run `npm run generate`. |
| `crates/nocal-harness/` | The Rust local agent harness. `fixtures/` holds the golden file, the stream fixtures and the Windows npm shims that the Rust and TS tests share. |
| `crates/nocal-contract/` | The black-box contract tests (dev only): a fake API server, the case runner, the recorder, the help walk, the case files and `pending.json` (what the Rust CLI does not pass yet). |

## Release: npm packages

npm gets six packages per release: `@nocal/cli` (the launcher in
`npm/cli/`) and the five platform packages `@nocal/cli-darwin-arm64`,
`@nocal/cli-darwin-x64`, `@nocal/cli-linux-arm64`, `@nocal/cli-linux-x64`
and `@nocal/cli-win32-x64`. Agents never publish, tag or release: the
maintainer does.

Each release bumps the same version in `crates/nocal/Cargo.toml`,
`Cargo.lock`, `package.json`, `package-lock.json` and
`npm/cli/package.json` (its `version` and its five `optionalDependencies`).
The release workflow's `check-version` job fails when the tag does not
match `Cargo.toml`, `package.json` or `npm/cli/package.json`, and a unit
test checks `npm/cli/package.json`. The first release with the platform
packages must be 0.3.1 or later: 0.3.0 is on npm already, as the
TypeScript build.

npm trusted publishing is set up per package, and only on a package that
exists. So before the first tag that publishes the platform packages, the
maintainer does this once on his own computer and on npmjs.com:

1. For each of the five platform package names, publish a placeholder.
   In an empty folder, write this `package.json` (with that package's
   name), then run `npm publish --access public`:

   ```json
   {
     "name": "@nocal/cli-darwin-arm64",
     "version": "0.0.0",
     "description": "Placeholder. Install @nocal/cli.",
     "license": "MIT",
     "repository": {
       "type": "git",
       "url": "git+https://github.com/nocalapp/nocal-cli.git"
     }
   }
   ```

   No `bin`, no `os` and no `cpu`.
2. On npmjs.com, on each of the five packages: Settings, Trusted
   Publisher, GitHub Actions: organization `nocalapp`, repository
   `nocal-cli`, workflow `release.yml`, no environment.
3. Push the release tag within 2 days.
4. After that release published, on each of the five packages, set
   Publishing access to "Require two-factor authentication and disallow
   tokens". (`@nocal/cli` should have it already.)

## CI

GitHub Actions minutes are limited. CI runs only on PRs that are ready for
review. It runs typecheck, tests and the build on Node 22 and 24, then smoke
tests `dist/index.js`. A second job runs `cargo fmt --check`, `cargo clippy`
and `cargo test`, with the contract tests on the TypeScript build, then
runs the contract tests again on the Rust build, and checks that the
musl Linux build links. A Windows job builds `nocal` and runs its unit
tests, so Windows-only code compiles. An npm job packs the npm packages
from a debug build and runs `scripts/npm-smoke.sh` on Linux (Node.js 18)
and macOS (Node.js 24). Keep PRs as drafts while you work, test locally,
and mark them ready once.
