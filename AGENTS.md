# Agent guidance (nocal-cli)

For any agent working in this repo (Claude Code, Codex, Cursor and others).

## What this is

`nocal` is a command-line client for the nocal REST API. It serves scripts and
coding agents. It calls the REST API directly. It is not an MCP client and
runs no model. It is written in Rust: the `nocal` binary is
`crates/nocal`. The same program ships through the GitHub releases, the
install scripts and npm (`@nocal/cli` and its five platform packages).

One exception: `nocal agent` (`crates/nocal/src/agent/` and
`crates/nocal/src/commands/agent.rs`) is a local companion server for the
nocal web app. It starts Claude Code, Codex or Gemini CLI with the user's own
setup plus nocal's MCP server, through `crates/nocal-harness`. A guard is
always on: shell commands, file writes, web requests and other MCP servers'
tools ask the user first, through `permission` events
(`crates/nocal-harness/CONTRACT.md`). Keep that guard: it is on unless
the person picks Run without asking in the app, and even then edits to
protected files still ask. It never sends the user's nocal login anywhere
but the nocal API, and only for account pairing
(`POST /v1/pair/account`, `agent/account.rs`): the run carries its own
run token from the API. The Allow prompt (`agent/prompt.rs`) passes the
page's origin to the dialog as an argument, never in script text; tests
use a fake `Prompter` and never show a real dialog. Keep its security checks
(loopback bind, Host and Origin checks, pairing, the start request
validation `validate_start` in `agent/server.rs`) on every route. The
model runs in the local CLI: never call nocal's cloud AI from the CLI.
Each run sets `NOCAL_AGENT=1` and `NOCAL_AGENT_RUN=1` (`SET_ENV` in
`crates/nocal-harness/src/lib.rs`). The first makes it count as an AI
agent's run (`agent_run` in `commands/agent.rs`); only nocal sets the
second.

The second exception: `nocal ask` (`crates/nocal/src/commands/ask.rs` and
`agent/ask.rs`) starts a local run through the API and runs the same
engines the same way, with the run token only. It checks the API's start
answer with the companion's `validate_start`, and never calls nocal's
cloud AI. It refuses to run inside a nocal agent run (`NOCAL_AGENT_RUN` or
`NOCAL_RUN_TOKEN`).

Security rules for these parts:

- `login`, the companion (`agent serve`, pairing) and `update` use `ring`
  (linked through rustls) for random bytes, SHA-256 and HMAC. Never use
  `private_file::random_hex` for them: it is unique, not secret, and is
  only for temp file names.
- The companion reuses `config::is_loopback_host`, and checks that a run's
  MCP URL is under the default API or a configured API URL
  (`mcp_url_allowed` in `agent/origins.rs`) before it calls
  `nocal_harness::run`.

## Rules

1. Branch off `main`. Never push to `main`. Open PRs as drafts.
2. **Commands, flags, help text, `--json` output, error codes and exit
   codes are a public contract.** Add new ones freely. Never rename or
   remove one, and never change what a field means. Update the README
   tables and `CHANGELOG.md` when you add one.
3. Follow the JSON output rules below for every curated command.
4. There are two kinds of command. Curated commands are hand-written in
   `crates/nocal/src/commands/`. Generated commands come only from the
   manifest (`manifest/*.json`, see `manifest/README.md`): one command per
   API operation the manifest maps to a `command`. Do not hand-edit
   `spec/commands.json`, `skills/nocal/generated.md` or
   `manifest/_surface.json`. A curated command takes over an operation when
   its manifest entry says `curated`. The manifest pins each command name:
   never rename a shipped command, even when the API's `operationId`
   changes. Run `node scripts/generate-commands.mjs` after you change the
   schema or the manifest; its `--check` fails when they disagree.
   `manifest/_surface.json` locks each generated command's arguments, flags
   and output: a change may add to it, never take away. To retire a
   command, give it a `removed` tombstone there (see `manifest/README.md`).
   Follow the naming rules in `manifest/README.md` (verbs, id flags, PUT
   twins, agent commands).
5. The CLI must never approve or reject agent proposals. Do not add a
   command for it. The API client refuses every path that can decide a
   proposal, in any spelling, with `approve_requires_nocal`
   (`crates/nocal/src/guard.rs`): the REST approve, reject and undo routes
   and the MCP endpoint `/mcp`. Keep that check on the one path every
   request takes, and add any new deciding route to it. A test in
   `guard.rs` checks that it refuses exactly the operations the manifest
   marks `decides_proposal`.
6. Never publish to npm, tag or release. The maintainer does.
7. No secrets in code. Do not read `.env` files.
8. The agent skill in `skills/nocal/` must match the CLI. When you add or
   change a command, flag, JSON field or exit code, update
   `skills/nocal/SKILL.md` (and `reference.md` for JSON shapes) in the same
   PR. `crates/nocal/src/skill_tests.rs` fails if the skill names a command
   or flag that does not exist.

## JSON output rules

The README's "The JSON contract" section is the source of truth. In short:

1. Every curated command prints one top-level JSON object. Never print a bare
   array or a bare value.
2. Lists print `{"items":[...],"next":<cursor or null>}`.
3. A missing value is `null`, as the API sends it. Do not turn it into `""`.
4. Errors go to stderr as `{"error":{"code","message"}}`, plus `status` for
   HTTP errors and `details` (the API's error body) when there is one. The
   error object may gain fields. Return a `CliError`
   (`crates/nocal/src/errors.rs`); do not print errors yourself.
5. Only add. Never rename or remove a command, flag, field, error code or
   exit code, and never change what one means.
6. Exit codes are coarse classes. A new condition (for example
   `insufficient_scope`, `approval_required` or `rate_limited`) gets a new
   error code on an existing exit code. Add a new exit code only when a shell
   script must branch on it differently.
7. A conflict error carries the current value at the top level of the error
   object, as `current_<precondition>`, named after the flag the caller
   passes back. For example, `--expected-last-modified` goes with
   `current_last_modified`. Use `to_conflict_error()` in `errors.rs`.

## Terminal output

In human mode, never print API text raw. Run `strip_control()` on one-line
text (titles, names, ids from the API) and `sanitize_body()` on multi-line
text (a note body, a description). Both are in `crates/nocal/src/errors.rs`.
JSON output stays as the API sent it.

## Add a command

1. Write `crates/nocal/src/commands/<name>.rs` with `pub fn command() -> Cmd`.
   Its action is `Action::Run(fn)`, and the fn takes
   `(&Ctx, &[Vec<String>], &OptMap)`. Build flags with `Opt::new` and
   arguments with `Arg::new` (`crate::args`).
2. Build the `--json` value in a `to_<name>_output` fn, and comment it
   "Public contract: add fields only."
3. Call the API with
   `request(&ctx.api()?, "GET", "/notes/{id}/", &[("id", id)], query, body)`
   from `crate::request`. It fills and checks the path, and returns the JSON
   body. It returns a `CliError` with the right exit code for an error
   status, a timeout or a body that is not JSON.
4. For a list, add `--limit` and `--cursor` with `add_page_options()`, read
   them with `page_query()`, build the output with `to_list_output()` and
   the text with `list_text()` (`crate::paging`). Lists print
   `{"items":[...],"next":...}`.
5. Print with `ctx.output().result(&data, to_text)`: JSON for scripts,
   `to_text` for a terminal. Send notes for people to
   `ctx.output().note(...)`.
6. Add the module to `crates/nocal/src/commands/mod.rs` and one line to
   `commands::all()`.
7. Add unit tests in the module, and contract cases in
   `crates/nocal-contract/cases/` for the JSON output, the text output and
   each error path. Record them with `RECORD=1` and review the diff. The
   help walk then needs `RECORD=1` too, for `help-tree.json` and
   `help-text.json`.
8. Add the command and its JSON shape to the README tables and
   `CHANGELOG.md`.
9. Add the command to `skills/nocal/SKILL.md` if agents should use it, and
   its JSON shape to `skills/nocal/reference.md`.

## Before you push

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build -p nocal && NOCAL_BIN=target/debug/nocal cargo test -p nocal-contract
node scripts/generate-commands.mjs --check
node --test scripts/generate-commands.test.mjs
```

Use Rust 1.88 or later (CI and releases use 1.96) and Node.js 22 or later
for the scripts (see `.nvmrc`). Use std where you can, and no async
runtime.

Tests must not make real network calls. Fake servers listen on 127.0.0.1
only.

`crates/nocal-harness/fixtures/harness-golden.json` holds each CLI's flags,
env, run files and stream parser cases. `golden_tests.rs` checks the
harness against it, and the desktop app reads its models. To change one on
purpose, edit the file, review the diff, and make `cargo test` pass.

## Crates

The Cargo workspace is the root `Cargo.toml`, with one crate per folder in
`crates/`.

`crates/nocal` builds the `nocal` binary. `src/args.rs` copies Commander's
parsing, errors and help layout (the TypeScript CLI used Commander, and
scripts rely on its messages), so do not swap it for clap. `setup` builds
`skills/nocal/*.md` in with `include_str!`. The generated commands come
from `spec/commands.json`, also built in. `nocal update` downloads the
release assets and `SHA256SUMS`; a build in cargo's `target/` folder counts
as a source checkout and never replaces itself.

`crates/nocal-harness` runs nocal's agent through a local coding-agent CLI
(Claude Code, Codex or Gemini CLI): detection, flags, env, run files,
stream parsers and the runner. It has no Tauri and no HTTP code. The nocal
desktop app uses it too, so keep its public API stable.

`crates/nocal-contract` is the black-box contract suite: it runs a `nocal`
binary against a fake API server and checks commands, flags, `--json`
output, error codes, exit codes and the requests sent. The cases in
`crates/nocal-contract/cases/` were first recorded from the TypeScript
build, so they pin what scripts already rely on. When you change what a
command does on purpose, record again with `RECORD=1` and review the diff.
The help walk (`tests/help.rs`) checks command and flag names, and compares
each command's help text byte for byte with `help-text.json`. See
`crates/nocal-contract/README.md`.

## Layout

| Path | What it holds |
| --- | --- |
| `crates/nocal/src/main.rs` | The `nocal` bin entry. Everything else is in the library. |
| `crates/nocal/src/lib.rs` | `program()` (the command tree: curated, then generated), the run loop, and the mapping from errors to exit codes and usage errors. |
| `crates/nocal/src/args.rs` | The Commander-compatible parser and help layout: `Cmd`, `Opt`, `Arg`, `Action`. |
| `crates/nocal/src/context.rs` | `Ctx`: the env, the global flags, the API client and the output for one command. |
| `crates/nocal/src/config.rs` | API and auth URLs, the https rule, the config directory, `NOCAL_TIMEOUT`, `is_loopback_host`. |
| `crates/nocal/src/config_file.rs` | Profiles (`--profile`, `NOCAL_PROFILE`) and `config.json`: the `nocal config` keys and their checks. |
| `crates/nocal/src/private_file.rs` | Writes `credentials.json`, `config.json` and the companion's files safely (0600, temp file, then rename), a cross-process file lock, and private (0700) folders. |
| `crates/nocal/src/js.rs` | Helpers that give JavaScript's answers (`Number()`, `String(number)`, `encodeURIComponent`, UTF-16 lengths), so output stays as it was. |
| `crates/nocal/src/request.rs` | `request()`: the helper curated commands use to call the API. |
| `crates/nocal/src/http.rs` | The API client: User-Agent, bearer token, timeout, host guard, refresh on 401 and retry once. |
| `crates/nocal/src/guard.rs` | Refuses requests that could decide an agent proposal: approve, reject and undo routes and `/mcp` (`approve_requires_nocal`). |
| `crates/nocal/src/paging.rs` | `--limit` and `--cursor`, the versioned cursor token, and the `{items, next}` list shape. |
| `crates/nocal/src/dates.rs` | Parses `--from` and `--to` (dates are local days), and one-day flags such as `--week`. |
| `crates/nocal/src/body.rs` | `-F` and `-f` field parsing and the JSON body they build, for `nocal api` and generated commands. |
| `crates/nocal/src/download.rs` | `--output` for `nocal api` and generated downloads: stream to a temp file, then rename. |
| `crates/nocal/src/input.rs` | Reads a file or stdin (`-`) for `--file` and `--input`. |
| `crates/nocal/src/output.rs` | JSON or text output, and errors on stderr. |
| `crates/nocal/src/errors.rs` | Exit codes, error codes, `CliError`, the conflict error, and the terminal text cleaners. |
| `crates/nocal/src/confirm.rs` | `confirm_action()`: asks on a terminal, else needs `--yes` (`confirmation_required`, exit 2). |
| `crates/nocal/src/spec.rs` | The generated commands: `spec/commands.json` to `Cmd`, request, output, and the hidden stubs for blocked and removed names. |
| `crates/nocal/src/style.rs` | `Pen`: the marks (`✓`, `!`, `✗`, `›`, `$`) and colours for setup, update and the notice. Colour only at a terminal, off with NO_COLOR or TERM=dumb. |
| `crates/nocal/src/browser.rs` | Opens a URL in the browser, never through a shell. |
| `crates/nocal/src/signals.rs` | Ctrl-C, SIGTERM and SIGHUP for `agent serve`, `agent test` and `ask`. |
| `crates/nocal/src/desktop_app.rs`, `desktop_app/` | The desktop app for `nocal app install` and `setup`: the feeds (`mac/latest-mac.yml`, `win/latest.yml`), the zip choice, the streamed download (through `update::open_from_site`) with its SHA-512 check, the macOS checks (`codesign` against `MAC_REQUIREMENT`, `spctl`, bundle id, version), the running-app check, the rename-only swap and the cleanup of a stopped install (it puts an old copy back only when it passes the same checks), the install lock (`desktop-app.lock` in the config folder), and the Windows program lookup and signer check (`WINDOWS_SIGNER`) and silent installer. Programs run through `agent::service::exec_with`, with a timeout. `NOCAL_APP_FEED` and `NOCAL_APP_DIR` are read only by debug builds, for the tests. |
| `crates/nocal/src/update.rs`, `update/` | The update helpers and the update notice (every 4 hours, in the background; `update-check.json`). |
| `crates/nocal/src/auth/` | PKCE, the loopback callback server and its page, the OAuth client, the token store and the session. |
| `crates/nocal/src/skill_tests.rs` | Checks that `skills/nocal/*.md` names only real commands and flags, and its frontmatter. |
| `crates/nocal/src/commands/` | One file per curated command. `mod.rs` lists them in `all()`. |
| `crates/nocal/src/commands/whoami.rs` | `whoami`, and the shared user object for `login`. |
| `crates/nocal/src/commands/config.rs` | `config list`, `get`, `set` and `unset`. |
| `crates/nocal/src/commands/completion.rs` | `completion bash\|zsh\|fish`: builds the script from the command tree, generated commands included. |
| `crates/nocal/src/commands/notes.rs` | `notes list`, `get`, `create` and `edit` (Markdown, `--create` for `d:`, `w:` and `e:` ids), `pin`, `unpin`, `trash restore` and `trash empty`, and the `d:`, `w:` and `e:` note ids. |
| `crates/nocal/src/commands/folders.rs` | `folders tree`: the folder tree as indented text, and the tree reader `notes pin` uses. The other folder commands are generated. |
| `crates/nocal/src/commands/tasks.rs` | `tasks list`, `add`, `done` and `undo`. `add` is not idempotent: never retry it. |
| `crates/nocal/src/commands/week.rs` | `week start`: create the week's note, blank or copied from the last weekly note. Never overwrites text (`weekly_note_exists`). |
| `crates/nocal/src/commands/events.rs` | `events list` (with `--view` and `--no-expand`) and `events get` (one id, or `--many` ids in one batch request). Read only. |
| `crates/nocal/src/commands/calendars.rs` | `calendars list` and `calendars get` (read only). |
| `crates/nocal/src/commands/brief.rs` | `brief today`: the agent's brief and close for today (read only). |
| `crates/nocal/src/commands/working_on.rs` | `working-on get` and `working-on update` (one thread per update; never the narrative or `team_visible`). |
| `crates/nocal/src/commands/team.rs` | `team list` (read only), with `--org` advice on `organization_required`. |
| `crates/nocal/src/commands/needs_you.rs` | `needs-you list` and `needs-you dismiss`. |
| `crates/nocal/src/commands/proposals.rs` | `proposals list` and `proposals get` (read only; never approve or reject). |
| `crates/nocal/src/commands/api.rs` | `api`: a raw request to the REST API. |
| `crates/nocal/src/commands/login.rs`, `logout.rs` | `login` (browser or `--with-token`) and `logout`. |
| `crates/nocal/src/commands/setup.rs`, `setup/` | `setup`: sign in, tab completion, the Claude Code skill, the agent companion and the desktop app, as questions at a terminal; the commands to run without one. |
| `crates/nocal/src/commands/app.rs` | `app install`: install the desktop app on macOS and Windows; `no_desktop_app` elsewhere. Its signature check can be skipped only in a debug build (`NOCAL_TEST_SKIP_APP_SIGNATURE`, for the tests). Tests never start a program from a `.app` path: Gatekeeper would show a dialog. |
| `crates/nocal/src/commands/update.rs` | `update`: replace the one-file binary (checksum, then a `--version` run, then a rename), or update an npm install with npm. |
| `crates/nocal/src/commands/agent.rs` | `agent serve`, `install`, `uninstall`, `status`, `pair`, `unpair`, `engines` and `test`: the companion and its always-on service, and the engines `nocal ask` uses. Also `agent_run()`: the variables that mark an AI agent's run (`NOCAL_AGENT`, `CLAUDECODE` and others). Agents get no notice and may not run `update` or `setup --yes`. |
| `crates/nocal/src/commands/ask.rs` | `ask`: run nocal's agent through the user's own Claude Code, Codex or Gemini CLI (`--engine`, `--model`, `--continue`, `--conversation`). Refuses inside a nocal agent run (`agent_not_allowed`). |
| `crates/nocal/src/commands/conversations.rs` | `conversations list` and `conversations get`: ask runs (local and from the app) grouped by conversation. |
| `crates/nocal/src/agent/` | The companion: the HTTP server and its checks (`server.rs`, `origins.rs`), pairing (`pairing.rs`; account pairing in `account.rs`, the Allow prompt in `prompt.rs`), the ask flow (`ask.rs`: engine and model flags, start errors), the run reporter (`report.rs`: text, heartbeat and finish with the run token), and the always-on service per OS (`service.rs`): the macOS LaunchAgent (`launchagent.rs`), the systemd user unit (`systemd.rs`) and the Windows Scheduled Task (`schtasks.rs`). `xml.rs` escapes text for the plist and the task XML. |
| `crates/nocal-harness/` | The local agent harness, shared with the desktop app. `fixtures/` holds the golden file, the stream fixtures and the Windows npm shims. |
| `crates/nocal-contract/` | The black-box contract tests (dev only): a fake API server, the case runner, the recorder, the help walk and the case files. |
| `Cargo.toml` | The Cargo workspace and the size-tuned release profile. |
| `.cargo/config.toml` | Links the C runtime into Windows builds (`crt-static`), so `nocal.exe` needs no Visual C++ Redistributable. |
| `spec/commands.json` | The generated command specs, built into the binary. Do not edit by hand; run `node scripts/generate-commands.mjs`. |
| `schema/nocal-api.json` | The vendored API schema, pinned to an API release. Update with `node scripts/sync-schema.mjs vX.Y.Z`. |
| `manifest/` | Maps every API operation to a generated command, a curated command or an exclusion. `_surface.json` is the surface lock. |
| `skills/nocal/` | The Agent Skill for coding agents: `SKILL.md` (how to use the CLI), `reference.md` (JSON shapes) and `generated.md` (the generated commands, written by the generator). |
| `scripts/generate-commands.mjs` | Builds `spec/commands.json`, `skills/nocal/generated.md` and `manifest/_surface.json`; `--check` is the drift check and the surface lock. `scripts/generate-commands.test.mjs` tests it (`node --test`). |
| `scripts/reserved-flags.mjs` | The flags the CLI adds itself, which a schema field may not use. `reserved_flags_match_the_program` in `spec.rs` checks it against the real program. |
| `scripts/sync-schema.mjs` | Vendors a released API schema into `schema/`. |
| `.github/workflows/release.yml` | On a `v*` tag only: the tag must match `crates/nocal/Cargo.toml` and `npm/cli/package.json`; the five `nocal` binaries (Linux static musl), each smoke tested on its own OS; `SHA256SUMS`; the GitHub release; then, for a version without `-`, the npm packages: the same five programs (checked against the release's `SHA256SUMS`) in five platform packages, smoke tested through npm in `npm-pack` (no OIDC token), then published by `npm-publish` (the only job with the token): the platform packages first, then `@nocal/cli`, through npm trusted publishing (no token). A package npm already has at that version with the same bytes is skipped, so a failed run can be run again; other bytes fail the run. See "Release: npm packages". |
| `npm/cli/` | The `@nocal/cli` npm package: `bin/nocal.cjs`, a launcher with no dependencies that finds the platform package (`@nocal/cli-<os>-<cpu>`, an optional dependency at the same version) and runs its program, and `package.json`. Bump its version, and its five `optionalDependencies`, with `crates/nocal/Cargo.toml`: a unit test checks them. |
| `scripts/npm-packages.mjs` | Makes the five platform packages from the release programs, copies `npm/cli` with the README and LICENSE, and runs `npm pack` on each. `--allow-missing` packs only the programs that are there. |
| `scripts/npm-smoke.sh` | Installs the packed packages from a local registry (`scripts/npm-local-registry.mjs`, on 127.0.0.1) into a temp prefix, and runs `scripts/release-smoke.sh` through the npm bin shim, then checks the exit code, the install method npm and npx, and the launcher's error without its program. macOS and Linux. |
| `scripts/npm-publish.sh` | The release workflow's npm publish, in order. Skips a version npm has with the same integrity, fails on other bytes. `npm-smoke.sh` runs it against its local registry. Never run it by hand against npmjs.com. |
| `scripts/release-package.sh` | Fails on a missing binary or one over 8 MB, writes the `.gz` files and `SHA256SUMS` with the names the installers and `nocal update` use. Run it on local builds to check a release. |
| `scripts/release-smoke.sh` | Runs a built binary's `--version` (must print the bare version), `--help`, and `completion bash`. |

## Release: npm packages

npm gets six packages per release: `@nocal/cli` (the launcher in
`npm/cli/`) and the five platform packages `@nocal/cli-darwin-arm64`,
`@nocal/cli-darwin-x64`, `@nocal/cli-linux-arm64`, `@nocal/cli-linux-x64`
and `@nocal/cli-win32-x64`. Agents never publish, tag or release: the
maintainer does.

Each release bumps the same version in `crates/nocal/Cargo.toml`,
`Cargo.lock` and `npm/cli/package.json` (its `version` and its five
`optionalDependencies`). The release workflow's `check-version` job fails
when the tag does not match `Cargo.toml` or `npm/cli/package.json`, and a
unit test (`version_matches_npm_package` in `crates/nocal/src/lib.rs`)
checks `npm/cli/package.json`. The first release with the platform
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
review. The `rust` job runs the generator's `--check` and its tests,
`cargo fmt --check`, `cargo clippy`, and `cargo test` with the contract
tests on a debug build, then checks that the musl Linux build links. A
Windows job builds `nocal` and runs its unit tests, so Windows-only code
compiles. An npm job packs the npm packages from a debug build and runs
`scripts/npm-smoke.sh` on Linux (Node.js 18) and macOS (Node.js 24). Keep
PRs as drafts while you work, test locally, and mark them ready once.
