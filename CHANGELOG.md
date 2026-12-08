# Changelog

All notable changes to the nocal CLI go here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Local runs stream the coding agent's own steps, for the app's run view.
  New events: `textDelta` (text as it streams), `toolStart` and `toolEnd`
  (one tool call: title, detail, then ok, the output's last 4000
  characters and, for a file change, a unified diff of up to 20000
  characters), and `todos` (the agent's todo list). A subagent's calls
  carry its `parent`. nocal's own tools get no step events. Claude Code
  runs with `--include-partial-messages`.
- A `permission` event can offer a `rule` and its `ruleLabel`: "always
  allow" for this conversation (file edits inside a project folder, web
  access, a known command prefix such as `npm test`, `git status` or
  `npm run build` with plain relative names after it and no flags, one
  exact command without pipes, lists or redirects, or one tool of one MCP
  server). PowerShell gets no command rule.
- Edits to protected files (`.git`, `.claude`, `.ssh`, shell startup
  files, `CLAUDE.md` and others), edits with an unknown path, and Codex
  file changes with a `grantRoot` always ask, in every mode.
- The answer route takes `scope` (`once` or `conversation`) and a deny
  `message`; `{"allow": bool}` alone still works. `nocal-harness` adds
  `RunControl::answer_with(id, Answer)`; `answer(id, allow)` stays.
- Start requests take `mode` (`ask`, `acceptEdits`, `auto`),
  `allowRules`, `workDir` and `wallSeconds`. A bad `workDir` ends the run
  at once with `bad_work_dir`. The `done` event adds `allowRules`: the
  rules the user allowed in the run.
- `GET /v1/workdirs`: recent project folders from Claude Code and Codex
  sessions.
- `GET /v1/status` adds `features`.
- `nocal ask` takes `a` (always) for an ask that offers a rule.
- A local run can wait for the person with no time limit. Start requests
  take `pauseWallWhileWaiting`: when true, the wall cap also stops while
  any ask is open, as the budget does. `GET /v1/status` `features` adds
  `waitWithoutLimit`. `nocal-harness` adds `RunControl::is_waiting()`.
- `nocal ask` turns it on when the API's start answer has
  `waiting_extends_run`, and then its reports and heartbeats send
  `"waiting": true` when an ask was open at any time since the previous
  report, so the API keeps the run token alive.

### Changed

- The time budget stops while an ask waits for an answer. A wall cap
  (`wallSeconds`) still ends the run; without it the wall cap is the
  budget.
- Every `toolStart` gets one `toolEnd`: calls still open when the run
  ends get `Stopped`.
- Local runs no longer ask before a shell command that only reads, in
  any mode, for Claude Code and Gemini CLI: for example
  `tail -n 400 log.txt | grep error`, `git status` or `ls -la`. The command
  must use only known read-only programs (`cat`, `head`, `tail`, `ls`,
  `grep`, `rg`, `jq`, `find`, `git status` and others), joined by `|`,
  `&&`, `||` or `;`, with no flag or redirect that writes a file or runs a
  program. It still shows as a step. Anything the parser is not sure of
  asks, and so does every command on Windows. Codex already runs these in
  its read-only sandbox with no ask; a Codex request to run a command
  outside the sandbox still asks. See "Read-only commands" in
  `crates/nocal-harness/CONTRACT.md`.
- The companion reports version 0.7.2.

## [0.6.0] - 2026-12-07

### Changed

- Local runs (the companion, `nocal ask` and `nocal agent test`) now use
  your full setup for Claude Code, Codex and Gemini CLI: built-in tools,
  your MCP servers, instruction files, settings, plugins and extensions,
  with session history off for nocal's own runs (Claude Code
  `--no-session-persistence`, an ephemeral Codex thread). They work in your
  home folder. nocal's prompt is
  added after the CLI's own prompt instead of replacing it.
  - Claude Code runs with stream-json input, `--permission-mode default`
    and `--append-system-prompt-file`.
  - Codex runs as `codex app-server`.
  - Gemini CLI runs as `gemini --acp` with an admin policy, and no longer
    gets a private home.
- A guard is always on. Shell commands, file writes and edits, web fetch
  and search, and tools on MCP servers other than nocal's ask first, even
  when your own allow list permits them. Reads, todo and plan tools,
  subagents and nocal's tools run without asking; a Claude Code subagent
  with an `isolation` or a custom agent type asks, and skills can't run shell commands inline.
  Stop, the end of the time budget, or the stream going away denies every
  open ask. An ask's detail shows the full command or change; one over
  20000 characters is denied at once. The README and
  `crates/nocal-harness/CONTRACT.md` list the known limits.
- `nocal ask` asks on the terminal (stderr, `y` to allow). Without a
  terminal it denies and prints a note. `nocal agent test` denies every
  ask.
- The companion reports version 0.6.0.

### Added

- The companion streams a `permission` event on `POST /v1/runs`:
  `{"type":"permission","id","tool","title","detail"}`.
- `POST /v1/runs/<runId>/permissions/<id>` with `{"allow": bool}` answers
  it: 204, or 404 `no_request` when the run has no open request with that
  id, or the CLI took the request back, or another origin started the run.
  Same pairing and checks as the other run routes.
- `nocal-harness`: `RunControl` (`cancel`, `answer(id, allow)`) replaces
  the cancel flag `run` took, and `RunSetup` gains `work_dir`. See
  `crates/nocal-harness/CONTRACT.md`.

## [0.5.1] - 2026-12-07

### Added

- The companion's `GET /v1/harnesses` adds `defaultModel` to each CLI: the
  default model the user set in that CLI's own config, or `null`. Sources:
  - Claude Code: `ANTHROPIC_MODEL`, else `model` in
    `$CLAUDE_CONFIG_DIR/settings.json` or `~/.claude/settings.json`.
  - Codex: the top-level `model` in `$CODEX_HOME/config.toml` or
    `~/.codex/config.toml`.
  - Gemini CLI: `GEMINI_MODEL`, else `model.name` (or an older top-level
    `model`) in `~/.gemini/settings.json`.

  The files are only read. A value that is not a plain model name counts
  as no default. So does a default the run may not be able to use, because
  runs skip the CLI's provider settings: a Claude Code settings `model`
  whose file's `env` sets `ANTHROPIC_BASE_URL`, `CLAUDE_CODE_USE_BEDROCK`,
  `CLAUDE_CODE_USE_VERTEX` or `ANTHROPIC_MODEL`, and a Codex config with a
  top-level `model_provider` other than `openai`, a `profile`, `oss = true`
  or a multi-line string. `CLAUDE_CONFIG_DIR` and `CODEX_HOME` are read
  from the companion's own env, not the login shell's.

### Changed

- A run with no model (`nocal ask`, `nocal agent test` and companion runs)
  now uses that default model. Runs skip each CLI's own settings, so before
  this they used the CLI's built-in default, not the user's choice.

## [0.5.0] - 2026-12-05

### Added

- Two new ways for the nocal web app to pair with the agent companion,
  with no terminal step. The pair link still works as before.
  - `POST /v1/pair/account {"code"}`: account pairing. The companion
    redeems the page's one-time code at the nocal API
    (`POST /agent/companion/pair-codes/redeem/`) with the CLI's own login,
    and pairs the page only when the same nocal user made the code on the
    same origin. Errors: `not_logged_in` (409), `account_mismatch` (403),
    `invalid_pair_code` (400), `api_unreachable` (502).
  - `POST /v1/pair/prompt {}`: a native Allow prompt on this computer
    (`osascript` on macOS, `zenity` or `kdialog` on Linux, a PowerShell
    message box on Windows). No answer in 60 seconds counts as Don't
    Allow. Errors: `prompt_denied` (403), `prompt_busy` (409),
    `prompt_cooldown` (429, for 30 seconds after Don't Allow),
    `prompt_unavailable` (501).
- `GET /v1/status` adds `pair_methods`: `["link","account","prompt"]`,
  with `prompt` only where this computer can show the prompt.

### Changed

- The companion's log line for a new pairing names the method:
  `paired <origin> (link)`, `(account)` or `(prompt)`.

## [0.4.0] - 2026-12-05

### Added

- `nocal app install` installs the nocal desktop app on macOS and Windows.
  It reads the same feed as the app's own updater, and checks the
  download's size and SHA-512. On macOS it checks nocal's Developer ID
  signature, notarization, the bundle id and the version, then moves the
  app to `/Applications` (or `~/Applications`) with renames only, and puts
  an older copy back if the move fails. On Windows it checks that nocal
  signed the installer, then runs it silently. When the same or a newer
  version is installed, it does nothing. When the app is open, it changes
  nothing. `--json` prints `{"version","was","installed","path"}`. On
  Linux it fails with `no_desktop_app` (exit 2). When the feed or the
  download can't be reached or times out, it fails with `network_error`
  (exit 5), as `nocal update` does. Other failures are
  `app_install_failed` (exit 1). When another install is already
  running, it stops and changes nothing.
- `nocal setup` offers the desktop app on macOS and Windows when it is not
  installed ("Get the nocal desktop app?", Enter means yes), and says its
  version when it is. Without a terminal, `run` lists
  `nocal app install --yes`. `--yes` does not download the app: it prints
  that command.

### Changed

- The TypeScript source is gone; no change for users. The CLI has been the
  Rust program since 0.3.0 (GitHub releases and the install script) and
  0.3.2 (npm), with the same commands, flags, help, `--json` output and
  exit codes.

## [0.3.2] - 2026-12-04

### Fixed

- The npm packages publish. 0.3.1 reached GitHub and the install script,
  but its npm publish failed, so npm still had the TypeScript 0.3.0. 0.3.2
  is the first release on npm with the Rust program, and has the 0.3.1
  changes below.

## [0.3.1] - 2026-12-04

### Changed

- The npm package `@nocal/cli` now installs the same one-file `nocal`
  program as the install script. npm gets it from a package made for your
  system, like `@nocal/cli-darwin-arm64` or `@nocal/cli-linux-x64`, and
  `@nocal/cli` only starts it. So `npx @nocal/cli` and
  `npm install -g @nocal/cli` no longer need Node.js 22: any Node.js that
  npm runs on (18 or later) works.
- An agent companion set up from an npm install runs that program
  directly, not through Node.js.
- If npm skipped the program (with `--omit=optional` or `--no-optional`,
  or a `package-lock.json` made on another kind of computer), `nocal` says
  so and how to fix it.
- An agent companion that the npm TypeScript build set up keeps working
  after an npm update: the package still has `dist/index.js`, which now
  starts the program, and `nocal update` still restarts that companion.
- On Windows, the update notice for an npm install says to run
  `nocal update`, which prints the npm command and what to stop first.
- If npm does not have the new version yet when `nocal update` runs npm
  (the GitHub release comes out a few minutes first), `nocal update` says
  so and to try again later, instead of blaming another install.
- A nocal installed with pnpm (`pnpm add -g`) is now its own install
  method, `pnpm`: the update notice and `nocal update` name
  `pnpm add -g @nocal/cli@latest` (or, in a pnpm project,
  `pnpm add @nocal/cli@latest`), and `nocal update` does not run npm.
  `nocal agent install` from pnpm fails with `install_failed`, because
  pnpm's path changes with each version. `nocal update --json` can print
  `"method":"pnpm"`.
- A nocal run by `yarn dlx` with Plug'n'Play counts as a one-off run, like
  npx.
- The update notice asks `https://nocal.app/cli/version?for=notice`, and
  `nocal update` adds `?version=<new version>` to its SHA256SUMS and build
  downloads, so nocal.app can count notice checks and updates per version.
  The site serves the same files.
- `nocal update` from an npm install checks, after npm, that this nocal is
  now the new version. If npm updated another install, it fails with
  `update_failed` and says to check `npm prefix -g`. On Windows it prints
  the npm command and does not run it, because npm can't replace a
  `nocal.exe` that is running.

### Upgrade note

- If you set up the agent companion from an npm install of nocal 0.3.0 or
  earlier, it keeps working, but run `nocal agent install` again after
  you update, so the companion runs the nocal program directly instead of
  through Node.js.

### Fixed

- `nocal agent install` run by npx fails with `install_failed`, as the
  TypeScript build did, instead of setting up a service that runs from
  npx's cache, which npm can delete.
- The notice that a newer nocal is out now shows more often. Before, when
  the nocal site answered after the command ended (plus 0.3 seconds), nocal
  gave up and did not ask again for 4 hours, so many people never saw the
  notice. Now it asks again after 10 minutes. It also asks again after 10
  minutes when the site fails or its answer names no version.

## [0.3.0] - 2026-12-04

### Changed

- The `nocal` program is now written in Rust. The download is about 1.3 MB
  (2 to 3 MB unpacked), down from 85 to 110 MB. Commands, flags, `--json`
  output, error codes and exit codes are the same, and `nocal update` moves
  an older install to it.
- On Windows, `nocal.exe` no longer needs the Visual C++ runtime.

### Fixed

- `nocal update` restarts the agent companion only when it runs the nocal
  being updated. A companion that runs another nocal is left alone.
- `nocal setup` puts the bash completion path in single quotes when it has
  `"`, `$`, a backtick, `\` or a control character, so a new shell never
  runs part of the path.

## [0.2.5] - 2026-12-03

### Changed

- `nocal setup` says "Up to three questions" when a question depends on an
  earlier answer, such as the shell line that loads tab completion.
- `nocal setup` suggests `nocal tasks list` in place of `nocal week start`,
  which fails when this week's note already has text.

## [0.2.4] - 2026-12-03

### Changed

- `nocal setup` no longer opens nocal in your browser after it turns on the
  agent companion. The nocal desktop app does not need pairing. To use the
  companion from nocal in a browser, run `nocal agent pair`.

## [0.2.3] - 2026-12-03

### Changed

- `nocal update` downloads the gzip-compressed build (`<build>.gz`), about
  half the size, checks it against `SHA256SUMS`, and unpacks it. When the
  release has no `.gz` (releases before 0.2.3), or the `.gz` does not
  unpack to a program, it downloads the raw build as before.
- Each release now attaches every build twice: raw and as `<build>.gz`.
  `SHA256SUMS` lists both. The raw builds stay for older installers and
  older `nocal update`.

## [0.2.2] - 2026-12-03

### Changed

- `nocal login` and `nocal setup`: the browser page at the end of sign-in
  is now a styled nocal page, in light and dark mode. It sends a strict
  Content-Security-Policy and loads nothing from the network.

## [0.2.1] - 2026-12-03

### Changed

- `nocal setup`: Enter at the sign-in question now signs you in, as it
  turns on the agent companion. Type `n` to skip. A skipped sign-in says to
  run `nocal login` later.

## [0.2.0] - 2026-12-03

The CLI needs nocal API 4.0.0 or later. That version adds Markdown notes,
the agent view of `nocal needs-you list` with `review_url`, `POST /tasks/`,
`POST /notes/weekly/` and a task toggle that fails when the note was not
updated. `review_url` opens in nocal 5.0 or later.

The generated commands need nocal API 4.2.0 or later. `nocal ask` and
`nocal conversations` need nocal API 4.3.0 or later.

### Added

- `nocal ask "<question>"` asks nocal's agent and runs it through your own
  Claude Code, Codex or Gemini CLI, headless (`--engine`, `--model`). The
  answer streams to stdout; `--json` prints
  `{"run_id","conversation_id","previous_run_id","executor","model","status","answer"}`.
  `--continue` and `--conversation <conversation_id>` follow up a
  conversation, also one started in the nocal app. `nocal agent engines`
  lists the engines and their models; `nocal agent test` checks that an
  engine runs headless without calling nocal. `nocal conversations list`
  and `nocal conversations get <conversation_id>` show your conversations.
  New error codes: `harness_missing`, `harness_not_logged_in`,
  `harness_failed`, `budget_exceeded`, `run_cancelled` (exit 1),
  `agent_runs_not_entitled`, `run_in_progress`, `invalid_previous_run_id`,
  `conversation_not_found` (exit 4). `insufficient_scope` now also reads
  the agent API's flat error body. It needs the nocal API release after
  4.2.0 and the `agent:run` scope: run `nocal login` once. It refuses to
  run inside a nocal agent run (`agent_not_allowed`), which nocal now marks
  with `NOCAL_AGENT_RUN=1`.
- `rate_limited` (exit 4): any HTTP 429. It was `api_error` before.

- Install with one command: `curl -fsSL https://nocal.app/install.sh | sh`,
  or `irm https://nocal.app/install.ps1 | iex` on Windows. It installs one
  file, `nocal`, with no Node.js needed. `npm install -g @nocal/cli` still
  works.
- `npx @nocal/cli setup` installs and sets up nocal in one line. From npx,
  setup first asks "Install nocal so you can run it by name?" (Enter means
  yes) and runs `npm install -g @nocal/cli@<this version>`. It then checks
  that npm's global bin folder is on PATH and shows the fix when it is not
  (on Windows, a PowerShell line and the Settings steps). If the install
  is skipped or fails, it prints the command and skips tab completion and
  the skill. `--yes` installs too; without a terminal, `run` lists the npm
  command first. `--json` gains `installed`. `nocal update` from npx says
  to run `npx @nocal/cli@latest` or install with npm.
- `nocal setup`: at a terminal, up to five questions, each skipped with
  Enter: sign in with the browser, write the tab completion file for your
  shell, add the line that loads it to your rc file (`~/.bash_profile` for
  bash on macOS), and install the nocal agent skill for Claude Code in
  `~/.claude/skills/nocal`. Setup records a hash of the skill in
  `.nocal-skill.json`, so it never replaces your edits without asking:
  `--yes` leaves an edited skill. `--yes` does not sign in when `CI` is set. Without a
  terminal it prints the commands to run, and `--json` prints
  `{"asked":false,"run":[...],"signed_in","completions","skill","installed"}`. Flags:
  `--yes`, `--no-completions`, `--no-skill`.
- `nocal update`: get the newest nocal. A one-file install downloads the
  build, checks its SHA-256 against the release's `SHA256SUMS`, runs it with
  `--version`, and only then puts it in place. An npm install prints (or, at
  a terminal, runs) `npm install -g @nocal/cli@latest`. `--json` prints
  `{"version","was","updated","method"}`.
- The update notice: at a terminal, every 4 hours, nocal asks
  `https://nocal.app/cli/version` in the background and prints
  `! nocal Y is out (you have X). Run: nocal update` on stderr after a
  command. It sends only the version. Turn it off with
  `NOCAL_NO_UPDATE_CHECK=1`. It is off in CI, with JSON output, without a
  terminal, and in an AI agent's run.
- Error codes `agent_not_allowed` (exit 2): an AI agent ran `nocal update`
  or `nocal setup --yes`; and `update_failed` (exit 1).
- Environment variables `NOCAL_NO_UPDATE_CHECK`, `NOCAL_UPDATE_SITE` and
  `NOCAL_AGENT`. An AI agent's run is one with `NOCAL_AGENT`, `CLAUDECODE`,
  `NOCAL_RUN_TOKEN`, `GEMINI_CLI` or `CODEX_SANDBOX` set, unless
  `NOCAL_AGENT=0`.
- A release workflow: a `v*` tag builds `nocal-macos-arm64`,
  `nocal-macos-x64`, `nocal-linux-x64`, `nocal-linux-arm64` and
  `nocal-windows-x64.exe` with `bun build --compile`, writes `SHA256SUMS`,
  creates the GitHub release, and publishes to npm when the `NPM_TOKEN`
  secret is set.

- `nocal events list --view <name>`: only one kind of event:
  `one-on-ones`, `recurring`, `internal`, `external`, `notable` or
  `unanswered`. Each event gets a `view_details` object with what the view
  adds. `nocal events list --no-expand` lists events as stored (a recurring
  series once).
- `nocal events get --many <id>...`: read one event or more in one request,
  from any of your calendars. Prints
  `{"items":[{"id","found","event"}],"next":null}`, even for one id. Without
  `--many`, one id prints the event, as before, and more than one id exits 2.
- `nocal calendars get [<id>]`: one calendar, in the same shape as
  `calendars list`. Default: your primary calendar.
- `nocal brief today`: today's morning brief and evening close from the
  nocal agent, with a readable text view.
- `nocal notes pin <id>...` and `nocal notes unpin <id>...`: pin or unpin
  notes (`d:`, `w:` and `e:` ids work too). New pins go after the ones you
  have; the others keep their order. Both print every pinned note in order
  as `{"items":[note],"next":null}`. They need `folders:read` to read the
  pins.
- `nocal notes trash restore <id>...` (prints `{"ok":true,"note_ids"}`) and
  `nocal notes trash empty --yes` (prints `{"ok":true}`; it deletes the
  trash for good, so it asks first, and needs `--yes` in a script).
- `nocal notes edit <d:|w:|e:> --create`: create a missing daily, weekly or
  meeting note, then write to it. A new note needs no
  `--expected-last-modified`. It never replaces an existing note.
- `nocal folders tree [--notes]`: your folders as an indented tree, with
  ids, and with `--notes` the notes in each folder. Prints
  `{"items":[folder],"next":null,"unfiled_notes"}`.
- Generated `nocal notes import` takes `--folder <folder-id>` (the API's
  `folder_id`) and `--folder-name <name>` (the API's legacy ENEX `folder`),
  so `--folder` means a folder id, as in `notes create`. Generated
  `nocal notes clean` takes `--keep <id>` (the API's `ignore_note_ids`).
- Profiles: `--profile <name>` and `NOCAL_PROFILE` pick a set of logins and
  settings. Each profile has its own logins, so you can keep two accounts on
  one API. An existing `credentials.json` is the `default` profile as it is;
  its format version stays 1, so older CLIs keep working with it.
- `nocal config list`, `get <key>`, `set <key> <value>` and `unset <key>`:
  per-profile settings in `config.json` for `api_url`, `output`
  (`json`, `text`, `auto`), `org` (the default `--org`) and `timeout`. An
  unknown key exits 2.
- `nocal login --with-token`: read a token from stdin, check it with the API
  and save it. `nocal logout` deletes such a token but does not revoke it.
- `nocal completion bash|zsh|fish`: a completion script for every command,
  flag and fixed value, generated commands included.
- `nocal api` flags: `--paginate` (follow `next`, one JSON line per page),
  `-i, --include` (status and headers on stderr), `-H, --header` (not
  `Authorization` or `Host`) and `--output <file>` (write the body to a
  file).
- Generated commands: new commands built from the API schema, such as
  `nocal folders list`, `nocal folders create`, `nocal folders notes list`,
  `nocal notes trash list`, `nocal notes export --output <file>`,
  `nocal notes import --file <zip>`, `nocal runs list`,
  `nocal runs cancel <id>`, `nocal agent-context get` and
  `nocal labels list`. See "Generated commands" in the README and
  `skills/nocal/generated.md`. These need nocal API 4.2.0 or later.
  - An optional yes/no field is a switch with a `--no-` pair, such as
    `--is-space` and `--no-is-space`. A field that takes JSON null takes the
    value `null`, such as `folders update <id> --parent null`.
  - Id flags drop the `_id`: `--parent`, `--calendar` and `--template`.
  - `folders list` is always the flat, paged list; `folders tree` is the
    tree.
  - `folders delete` says what it moves to the trash before it asks.
    `notes clean --dry-run` does not ask.
  - `notes export` and `notes import` wait up to 10 minutes (or a longer
    `NOCAL_TIMEOUT`). A download goes to a temp file and is renamed when it
    is complete.
  - Reserved names for commands the API does not open to the CLI yet (such
    as `nocal templates list`) exit 2 with the new error code
    `not_available_yet`, which says why and what to use instead.
  - `manifest/_surface.json` locks each generated command's arguments,
    flags and output. A later change may add to it, never take away. A
    removed command keeps a stub that exits 2 with the new error code
    `command_removed`.
- New error codes `confirmation_required` (exit 2: a command that deletes
  data ran without `--yes` and without a terminal) and `cancelled` (exit 1:
  you answered no).
- `nocal api` also refuses the proposal undo route
  (`/agent/proposals/{id}/items/{item_id}/undo/`) with
  `approve_requires_nocal`, since it reverses a decision.
- `nocal agent`: a local companion that lets the nocal web app run nocal's
  agent through Claude Code, Codex or Gemini CLI on your computer. The model
  runs in that CLI, with your own login; nocal's MCP server is its only tool
  source. Each run is an AI agent's run (`NOCAL_AGENT=1`). Needs nocal API
  4.2.0 or later.
  - `serve` runs it in a terminal on `127.0.0.1:47821`. It answers only the
    nocal web app's origin, and only a paired page. Its HTTP API is `/v1`,
    which only grows; a breaking change goes to `/v2`.
  - Pairing: the pair link carries a one-time code `<A>.<B>` in its URL
    fragment. The page sends A only after the companion proves, through
    `GET /v1/status?pairNonce=` and `pairProofs`, that it made the code. B
    never leaves the page.
  - `install` keeps it always on, and then opens the pair link: a
    LaunchAgent on macOS, a systemd user service on Linux, a per-user
    Scheduled Task on Windows (no admin). It passes on `--profile` and
    `--api-url`. It checks the port first, and fails with `port_in_use`
    when another program holds it. It removes what it registered when the
    service fails. It reports `running` only when the companion answered.
    It warns when the Node.js it stores lives in an nvm, fnm, Volta, asdf
    or mise folder. On other systems it fails with `install_failed` and
    says to run `serve`.
  - `uninstall` removes the service and unpairs every browser unless you
    pass `--keep-pairing`. `pair` makes a new pair link, and `unpair`
    unpairs every browser.
  - `status [--port]`: whether the companion starts at login, answers on
    its port, and how many browsers are paired.
  - JSON: `install` prints
    `{"registered","service","service_name","service_file","log_file","port","running","pair_url","node_version_manager"}`,
    `uninstall` prints
    `{"was_registered","service","service_name","service_file","pairings_removed"}`,
    and `status` prints
    `{"registered","service","service_name","service_file","log_file","running","url","port","version","paired","pairings"}`.
    `service` is `launch_agent`, `systemd` or `scheduled_task`.
  - On Windows, the companion finds each CLI through Path and PATHEXT and
    starts it with no shell: a real `.exe` first, else `node` with the
    JavaScript file an npm `.cmd` or `.ps1` shim launches.
  - An AI agent may not run `install` or `uninstall` (`agent_not_allowed`).
    New error codes `port_in_use` and `install_failed` exit 1.
- `nocal setup` offers the companion when Claude Code, Codex or Gemini CLI
  is on PATH: "Let the nocal web app use Claude Code on this computer?"
  Enter means yes. When the companion is on already, setup does not ask: it
  checks it, starts it again if it does not answer, and opens a new pair
  link. `--agent` always includes the step, right after sign-in, and says
  how to install Claude Code when no CLI is found. `--yes` prints `nocal
  agent install` and does not set it up; `--yes --agent` sets it up.
  `--no-agent` skips it. Without a terminal, `run` lists `nocal agent
  install`. The setup JSON gains `agent_companion`.
- `nocal update` restarts the agent companion when one is set up, so it runs
  the new nocal.
- `nocal week start [--copy-previous] [--week <date>]`: create your weekly
  note for a week, blank (the default) or copied from your nearest earlier
  weekly note with text. Prints the note plus `week_start`, `template`,
  `copied_from` and `created`. A bad `--week` exits 2 with no request. It
  never overwrites text: when the week's note has text, it exits 6 with the
  new error code `weekly_note_exists` and the note's id as `note_id`. A 404
  `no_previous_week` or `note_not_found`, a 400 `ydoc_sync_failed` or
  `note_too_large`, and a 503 `ydoc_sync_failed` exit 4 with a message that
  says what to do next; for these, nothing was stored. A 405 from an older
  API exits 4 and says the command needs nocal API 4.0.0 or later.
- `nocal tasks add` help says to run `nocal week start --copy-previous`
  first to start the week from last week's note.
- `nocal tasks list [--limit N] [--folder <id>]`: list open tasks as
  `{"items","next":null,"truncated"}`. The CLI asks for 50 (the API's cap)
  unless you pass `--limit` (1 to 50). `truncated` is true when the API sent
  as many tasks as asked for.
- `nocal tasks add <text...> [--note <id>]`: add an open task to a note,
  by default this week's weekly note. Prints the new task. Blank text, or
  text over 2000 characters after whitespace is collapsed, exits 2 with no
  request. A 409 `content_conflict` exits 6 with code `conflict`. The CLI
  never retries: the API's add is not idempotent. On a network error or a
  5xx other than a 503 `ydoc_sync_failed`, the message says the task may
  have been added and to list the tasks first. A `d:`, `w:` or `e:` note
  that is not found gets advice that it must already exist.
- `nocal tasks done <uuid>` and `nocal tasks undo <uuid>`: check a task off
  or mark it not done. Print `{"uuid","is_completed"}`. A uuid that is not
  1 to 32 letters and digits exits 2 with no request. A 409
  `content_conflict` exits 6 with code `conflict`. A 409 `task_not_in_note`,
  a 503 `ydoc_sync_failed`, a 400 `ydoc_sync_failed` or `note_too_large`,
  and a 404 `task_not_found` or `note_not_found` exit 4 with a message that
  says what to do next. For these errors, nothing was stored. For other
  errors, the task may or may not have changed. The toggle sets a value, so
  running it again is safe.
- `nocal working-on get`: show your own Working on card (narrative, threads
  and the assistants that reported work).
- `nocal working-on update [title] [--summary] [--status] [--thread] [--link]`:
  report work on one thread through `POST /agent/working-on/updates/`. The
  API shows it as coming from "nocal CLI". The CLI never sets the card's
  narrative or `team_visible`. It refuses (exit 2) a `--link` the API would
  drop: not HTTPS, a user name or password, not ASCII, spaces, over 2048
  characters, or more than 5 links.
- `nocal team list [--org <id>]`: list your teammates' shared Working on
  cards. On `organization_required`, the message says to pass `--org`.
- `nocal needs-you list [--kind <kind>]...`: list what needs the person, as
  `{"items","counts","next":null}`. Each item has `kind`, `key`, `title`,
  `subtitle`, `due_at`, `created_at` and a curated `data` per kind. A
  proposal item's `data` has `review_url`. On a terminal, a proposal shows
  "Review in nocal: <review_url>".
- `nocal needs-you dismiss <key> [--until <when>]`: hide one item until its
  source changes, or until a time. Prints `{"key","until"}`.
- `nocal proposals list [--status pending|resolved|all]` and
  `nocal proposals get <id>`: read agent proposals and their changes, with
  `review_url`. `proposals list` has `truncated` (true when the API returned
  its cap of 50). Read only: there is no command to approve or reject a
  proposal. The person does that in nocal.
- On a first-party feed (an app token, or an older API), `needs-you list`
  drops high-risk rsvp and held invites and removes inviter emails. It cannot
  check the events inside `conflicts`; use `nocal login` (OAuth) to get the
  agent feed, which the API filters.
- The API client also refuses the reject route
  (`/agent/proposals/{id}/items/{item_id}/reject/`), in any spelling, with
  `approve_requires_nocal`.

- An Agent Skill in `skills/nocal` that teaches coding agents (Claude Code,
  Codex, Cursor and others) to use the CLI. See "Use with coding agents" in
  the README.
- `nocal notes list`: list notes, with `--folder`, `--unfiled`, `--query`,
  `--include-trash`, `--limit` and `--cursor`.
- `nocal notes get <id>`: print a note as Markdown, or as JSON with
  `content_markdown` and `last_modified_date`. Takes `d:YYYY-MM-DD`,
  `w:YYYY-MM-DD` and `e:<event-ref>` ids for daily, weekly and meeting notes.
- `nocal notes create --title [--folder] [--file]`: create a note from
  Markdown.
- `nocal notes edit <id> [--file] [--title] [--expected-last-modified | --force]`:
  replace a note's body or title. `--file` needs `--expected-last-modified`
  (the `last_modified_date` you read), so the write never overwrites a change
  you have not seen. `--force` writes without that check and can overwrite
  changes made since you read the note.
- Exit code 6 and error code `conflict` for a refused write (HTTP 409
  `content_conflict`). The error has `current_last_modified`.
- `nocal events list --from --to [--calendar] [--include-cancelled]` and
  `nocal events get <id>`: read events. Dates are local days. `events get`
  reads events on your primary calendar only. Event output has `id`, `uid`,
  `calendar_id` and `series_id`.
- `nocal calendars list`: list calendars.
- `--limit` and `--cursor` paging for every list command. The cursor is a
  versioned opaque token.
- Typed API calls: curated commands call the API through a helper keyed on
  the generated schema types (#6).
- `nocal api` refuses requests that could approve an agent proposal: the
  agent approve routes (`/agent/proposals/{id}/approve-all/` and
  `/agent/proposals/{id}/items/{item_id}/approve/`) and the MCP endpoint
  `/mcp`, in any spelling and for any method. It exits 2 with the new error
  code `approve_requires_nocal`. The API client refuses them for every
  command.
- Error code `insufficient_scope` (exit 4) for an HTTP 403 "Missing required
  scope". The message says to run `nocal login` once to pick up newer
  permissions. If the saved login lacks the scope, it adds that a repeat of
  the error after a new login means the CLI cannot do this.
- Error code `not_available_to_apps` (exit 4) for an HTTP 403 from an
  endpoint that takes no OAuth tokens.
- Error code `organization_required` (exit 4) for an agent HTTP 400 when you
  are in more than one organization. `details.choices` lists them; pass one
  with `-f organization_id=<id>`.
- Errors from agent endpoints (`{"error_code","message"}`) use the API's
  `message` as the error message.
- In human mode, error messages have control characters removed.
- `nocal login`: browser login with OAuth 2 authorization code and PKCE, with
  a loopback redirect on `127.0.0.1`.
- `nocal logout`: revokes the token and deletes the saved login.
- `nocal whoami`: shows the logged-in account.
- `nocal api <METHOD> <path>`: sends a raw request to the REST API, with
  `--field`, `--raw-field` and `--input`.
- `--json` and `--api-url` global flags, and the `NOCAL_TOKEN`,
  `NOCAL_API_URL`, `NOCAL_AUTH_URL` and `NOCAL_CONFIG_DIR` environment variables.
- JSON output by default when stdout is not a terminal, JSON errors on stderr,
  and stable exit codes.
- REST types generated from the nocal API OpenAPI schema.
- `NOCAL_TIMEOUT`: seconds to wait for each HTTP request (default 30). A
  timeout exits 5.
- JSON errors carry `details` (the API's error body) when there is one.
- The JSON contract rules: one top-level object per command, lists as
  `{"items":[...],"next":...}`, missing values as `null`.
- Requires Node.js 22 or later.
- `NOCAL_TOKEN` applies to the default API or `NOCAL_API_URL`, never to
  `--api-url`.

### Changed

- A browser login clears the `--with-token` mark of an earlier login on the
  same API, so `nocal logout` revokes the new login.
- Saving a login locks `credentials.json.lock`, so two nocal processes that
  save at once (for example on two profiles) do not lose a login.
- `config set timeout` and `NOCAL_TIMEOUT` refuse values below 0.001 or
  above 2147483.647 seconds, which a Node.js timer cannot hold.
- `nocal login --with-token` prints the API URL it checks the token with,
  when it is not the default.
- With `NOCAL_API_URL` and `NOCAL_TOKEN` set, a broken `config.json` no
  longer stops commands.
- `nocal login --help` says that nocal 0.1.0's logout revokes a pasted
  token.
- `NOCAL_TOKEN` is also ignored when the profile's `api_url` names another
  API than the default or `NOCAL_API_URL`, as it is with `--api-url`.
