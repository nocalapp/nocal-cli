# nocal-harness contract

This crate runs nocal's agent through a coding-agent CLI on the user's
computer: Claude Code, Codex or Gemini CLI. Two programs use it: the nocal
desktop app (through its Tauri glue) and the `nocal` CLI (`nocal ask`,
`nocal agent test` and the companion, `nocal agent serve`). Keep this API
stable: add to it, do not rename or remove.

## How a run works

Each run uses the user's full setup for that CLI:

- all built-in tools, the user's MCP servers, instruction files
  (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`), settings, plugins and
  extensions;
- session history off for nocal's own runs (Claude Code
  `--no-session-persistence`, an ephemeral Codex thread); the run can
  still read the user's other sessions;
- the start request's `workDir` as the working folder, else
  `RunSetup::work_dir`, else the user's home folder;
- nocal's prompt added after the CLI's own prompt, not in place of it;
- nocal's MCP server added, with the run's token.

A guard is always on. For the tools below it overrides the user's own
allow lists and modes, with the exceptions in Known limits.

| Kind of tool | What happens |
| --- | --- |
| Shell commands | Ask, except read-only commands (see Read-only commands) |
| File writes and edits | Ask |
| Web fetch and web search | Ask |
| Tools on any MCP server other than `nocal` | Ask |
| Reads, todo and plan tools, subagents | Run |
| nocal's MCP tools | Run |

The start request's `mode` and `allowRules` loosen the guard for one run:

| `mode` | What runs without an ask |
| --- | --- |
| `ask` (default) | Only what the table above says, plus what `allowRules` cover. |
| `acceptEdits` | Also file writes and edits inside a project working folder, except protected files, dot files and hard links (see below). |
| `auto` | Everything, except the always-ask list below. The user's own deny rules still apply. |

`auto` (Run without asking in the app) lets the agent run any shell
command without an ask. A command can change any file the user can,
protected files included, so the always-ask list below guards only the
CLI's own edit tools in `auto`, not what its commands do.

`allowRules` are rules the user allowed earlier in the conversation (see
Permissions below); a call a rule covers runs without an ask.

The working folder for edits is the run's working folder (see above),
with every symlink resolved. An edit is inside it when the target path,
resolved the same way (for a new file, its nearest existing folder), is
under it. A `..` part that does not resolve, or a link that points
nowhere, makes the path unknown.

These always ask, in every mode, `auto` included:

- an edit whose path is unknown (the CLI gave none, or it can't be
  resolved);
- an edit to a protected file: any path with a part named `.git`,
  `.claude`, `.codex`, `.gemini`, `.ssh`, `.vscode`, `.idea`, `.husky`,
  `.config` or `Library`, or a file named `.mcp.json`, `.envrc`, `.npmrc`,
  `.gitconfig`, `.netrc`, `.zshrc`, `.zshenv`, `.zprofile`, `.zlogin`,
  `.bashrc`, `.bash_profile`, `.profile`, `.bash_login`, `CLAUDE.md`,
  `AGENTS.md` or `GEMINI.md`;
- a Codex file change with a `grantRoot` (Allow would also grant writes
  under that folder);
- a Claude Code `can_use_tool` that its own checks or the user's ask rules
  forced. nocal's mode and rules answer a `can_use_tool` only when its
  `decision_reason_type` is absent or `mode` and it has none of
  `classifier_approvable`, `matched_ask_rule`, `blocked_path`, or
  `suppress_always_allow_rule` or `requires_user_interaction` set to true.
  Any other or unknown reason goes to the person, and offers no rule.

In `auto`, edits outside the working folder run (only the list above
asks). `acceptEdits` and the `edits` rule cover less:

- Only a project folder. When the working folder is the home folder or
  a folder that holds it, they cover no edit, and no `edits` rule is
  offered (the app says Allow file edits works in a project folder).
- Inside it, an edit asks when any part of its path under the working
  folder starts with `.`, except a file named `.gitignore`,
  `.gitattributes`, `.editorconfig`, `.prettierignore`, `.eslintignore`,
  `.prettierrc`, `.prettierrc.json`, `.prettierrc.yaml`, `.prettierrc.yml`,
  `.prettierrc.toml`, `.eslintrc`, `.eslintrc.json`, `.eslintrc.yaml` or
  `.eslintrc.yml` (data formats only) at any depth outside other dot
  folders.
- An existing file with more than one hard link asks.

Protected names match without case. Trailing dots and spaces are dropped
first (Windows ignores them). A path part with `:` (a Windows stream) or a
`~<digit>` short name (`GIT~1`) counts as protected.

Residual risks the guard does not cover:

- `auto` runs any command, so it can change protected files too.
- Claude Code `-p` skips its folder trust dialog, so a picked working
  folder's own `.claude/settings.json` (its hooks and permissions) loads.
  Pick only folders you trust.
- Prefix rules run the project's own code: `npm run <script>` and
  `npm test` run scripts from `package.json`, `cargo test` and
  `cargo build` run `build.rs`, and test runners load the project's test
  config. `package.json` is not a dot file, so `acceptEdits` or the
  `edits` rule can let the agent change a script that a prefix rule then
  runs without an ask.

The user's own deny rules still apply. A subagent (Claude Code `Agent` or
`Task`) asks when it has an `isolation` or names an agent other than the
built-in `general-purpose`, `Explore` or `Plan` (a custom agent can set
its isolation in its own definition), since it can write or run where nocal
can't see. Claude Code skills can't run shell commands inline
(`disableSkillShellExecution`).

An ask becomes a `Permission` event. The run waits until the host answers
it. The host shows it to the user (the nocal app shows an Allow or Deny
card). The crate never denies a request by itself because nobody answers,
with one exception: when the run stops, every open request is denied. A
run stops on Stop (`RunControl::cancel`), at the end of its time budget,
at its wall cap, or when `on_event` returns false (the host's stream went
away).

The time budget (`budgetSeconds`) does not count the time an ask waits:
its clock stops while any request is open. The wall cap (`wallSeconds`,
never under the budget or over 7200 s) counts all the time, and ends the
run with `budget_exceeded` too. Without `wallSeconds` (an older API or
page) the wall cap is the budget itself: the pauses then give no extra
time, so a run never outlives the API's run token.

Since 0.7.1, `pauseWallWhileWaiting: true` stops the wall cap's clock too
while any request is open, so a run waits for the person with no time
limit. The budget and the wall cap then count only the time with no open
request. A host sets it only when the API's start answer has
`waiting_extends_run: true`: that API extends the run token while the
run's reports say `"waiting": true`. Without it (the default, false) the
wall cap counts all the time, as before. Stop still ends a waiting run.

## Rust API

```rust
pub fn run(
    req: &StartRequest,
    setup: &RunSetup,
    control: &RunControl,
    on_event: impl FnMut(LocalAgentEvent) -> bool,
);

pub struct RunSetup {
    pub program: program::Launch,
    pub path_env: OsString,
    pub base_dir: PathBuf,
    pub default_model: Option<String>,
    /// The folder the CLI works in. None: the user's home folder.
    pub work_dir: Option<PathBuf>,
}

#[derive(Clone, Default)]
pub struct RunControl;

impl RunControl {
    pub fn new() -> Self;
    /// Stops the run. Every open permission request is denied.
    pub fn cancel(&self);
    pub fn is_canceled(&self) -> bool;
    /// Answers a `Permission` event. False when the run has no such open
    /// request: unknown, answered already, taken back by the CLI, or the
    /// run ended.
    pub fn answer(&self, id: &str, allow: bool) -> bool;
    /// `answer` with a scope and a deny message.
    pub fn answer_with(&self, id: &str, answer: Answer) -> bool;
    /// True while the run has a request nobody answered yet (0.7.1).
    pub fn is_waiting(&self) -> bool;
}

pub struct Answer {
    pub allow: bool,
    /// `Once` (default) or `Conversation`: also allow what the event's
    /// `rule` covers for the rest of the run, and list the rule in `done`.
    pub scope: Scope,
    /// With a deny: what the agent should do instead.
    pub message: Option<String>,
}

// StartRequest gains, all optional in JSON:
pub mode: Mode,                 // "ask" | "acceptEdits" | "auto"
pub allow_rules: Vec<Rule>,     // "allowRules"; unknown rules are dropped
pub work_dir: Option<PathBuf>,  // "workDir"
pub wall_seconds: Option<u64>,  // "wallSeconds"
pub pause_wall_while_waiting: bool, // "pauseWallWhileWaiting" (0.7.1)

/// Recent project folders from Claude Code and Codex sessions.
pub fn recent_work_dirs() -> Vec<WorkDir>; // {path, lastUsed}
```

A `workDir` must be absolute, exist, be a folder and (Unix) belong to
the user running the host. Otherwise the run never starts: its only
event is `done` with `errorCode` `bad_work_dir`.

`run` blocks its thread. Call `cancel` and `answer` from other threads:
every clone of a `RunControl` is the same run. `on_event` gets each event,
and the last one is always exactly one `Done`. The run's folder is gone
when `run` returns.

## Events

`LocalAgentEvent` serializes as one JSON object with a `type` field, in
camelCase. The new event:

```json
{"type":"permission","id":"p1","tool":"Bash","title":"Run a command","detail":"rm -rf build"}
```

- `id`: unique in the run (`p1`, `p2`, ...).
- `tool`: the CLI's own tool name, such as `Bash`,
  `mcp__github__create_issue`, `shell`, `apply_patch` or
  `run_shell_command`.
- `title`: a short plain action: `Run a command`, `Edit a file`,
  `Open a web page`, `Search the web`, `Allow more access` or
  `Use <server>`.
- `detail`: the full command; for a file change, the path and the new
  text or each old and new string (Codex: the paths and the diff, and the
  folder an Allow also lets it write to); for a Codex MCP tool, its
  message, title and arguments; the URL; or the arguments. It
  is never cut. A request whose detail is over 20000 characters gets no permission
  event: the crate denies it at once. Claude Code's deny tells the model
  to split it into smaller steps. Codex and Gemini CLI answers have no
  message field, so they get a plain decline.

Since 0.7.0 a permission event may also carry a `rule`, the "always
allow in this conversation" the host may offer, and its `ruleLabel`:

```json
{"type":"permission","id":"p1","tool":"Bash","title":"Run a command","detail":"npm test","rule":{"kind":"command","prefix":"npm test"},"ruleLabel":"Allow `npm test` commands in this conversation"}
```

Rule kinds:

- `{"kind":"edits"}`: file writes and edits inside a project working
  folder, except the always-ask list, dot files and hard links. Offered
  only for such an edit.
- `{"kind":"command","prefix":"npm test"}`: shell commands that start with
  the prefix. Only these prefixes exist: `git status`, `git diff`,
  `git log`, `git show`, `git branch`, `git fetch`, `git blame`,
  `npm test`, `pnpm test`, `yarn test`, `cargo test`, `cargo build`,
  `cargo check`, `cargo clippy`, `cargo fmt`, `go test`, `go build`,
  `go vet`, `pytest`, `ruff check`, `eslint`, `tsc`, `swift build` and
  `swift test`, and `npm run <script>`, `pnpm run <script>` and
  `yarn run <script>` (keyed to one script, label `Always allow npm run
  build in this conversation`). The program must be that bare name (no
  path). Every word after the prefix must be a plain relative name: only
  letters, digits and `._/%+,-`; not starting with `-`, `/` or `~`; not
  `.`; and with no `..`, `@`, `:` or `=`. So any flag asks, and so do
  absolute paths, URLs and `user@host:path` (`git fetch origin` is
  covered; `git fetch https://...` is not). A command with `;`, `&`, `|`,
  `>`, `<`, `$(`, a backtick or a line break never matches. A stored rule
  with any other prefix is dropped.
- `{"kind":"command","exact":"git push origin main"}`: one command, this
  exact text, compared as a whole string. Offered for every other shell
  command on one line (up to 2000 characters) with no `|`, `$(`,
  backtick, `;`, `&`, `>` or `<` (so no `&&`, `||` or redirects either),
  with the label ``Always allow `<command>` in this conversation`` (the
  command cut to 80 characters with `…`). PowerShell commands get no
  command rule.
- `{"kind":"web"}`: web fetch and search.
- `{"kind":"tool","server":"github","tool":"create_issue"}`: one tool of
  one MCP server other than nocal (Claude Code `mcp__<server>__<tool>`,
  Codex MCP elicitations, Gemini CLI MCP tools). Built-in tools get no
  rule.

A request for more access (Codex `request_permissions`) gets no rule.

The coding agent's own steps (0.7.0):

```json
{"type":"textDelta","text":"Let me "}
{"type":"toolStart","id":"toolu_1","tool":"Bash","title":"Run a command","detail":"npm test","parent":null}
{"type":"toolEnd","id":"toolu_1","ok":true,"output":"...last lines...","diff":null}
{"type":"todos","items":[{"text":"Write tests","status":"inProgress"}]}
```

- `textDelta`: the main agent's text as it streams. The full `text` event
  still follows; a host shows deltas until it arrives.
- `toolStart`: a tool call starts (for one that asked, once it is
  allowed). `title` is a short plain action (`Run a command`,
  `Edit a file`, `Read a file`, `Search files`, `Find files`,
  `Open a web page`, `Search the web`, `Run a subagent`,
  `Update the todo list`, `Use <server>`), `detail` one short line (cut at
  2000 characters). `parent`: the subagent call it runs under, or null.
- `toolEnd`: the call ended. `output` is its last 4000 characters. `diff`
  is a unified diff of a file change (cut at 20000 characters), else null.
  A denied call ends with `ok` false and `output` `Denied`. Each call gets
  one `toolStart` then one `toolEnd`: when the run ends (Stop, budget,
  wall cap, a crash, the stream gone), every call that started and has
  not ended gets a `toolEnd` with `ok` false and `output` `Stopped`, just
  before `done`. When Claude Code's own ask rules ask for a call, the
  `permission` comes before its `toolStart`.
- `todos`: the main agent's whole todo list each time it changes.
  `status` is `pending`, `inProgress` or `completed`. Claude Code's
  `TodoWrite` and its task tools (`TaskCreate`, `TaskUpdate`, `TaskList`)
  both give it.
- nocal's own MCP tools get no step events: the API shows those.
- A subagent's text is never a `text` or `textDelta`. Codex subagent
  threads give no step events.
- `done` adds `allowRules`: the rules the user allowed with scope
  `conversation` in this run, for the host to keep for the conversation.

The other events (`started`, `text`, `stderr`) are unchanged.

## Read-only commands

Since 0.7.2, a shell command that only reads runs without an ask, in every
mode, as a file read does. It still gets its `toolStart` and `toolEnd` step
events; it gets no `permission` event. The check is
`tools::read_only_command`, inside the guard (`Guard::allows`). Claude
Code and Gemini CLI use it; Codex does not:

| CLI | Where the check runs |
| --- | --- |
| Claude Code | The `PreToolUse` hook gives no "ask", and a `can_use_tool` with a plain reason (`mode`) is allowed at once. A forced ask (the user's own ask rule, Claude Code's own checks) still goes to the person. |
| Codex | The read-only sandbox runs such a command with no approval request at all, as before. Codex asks only for a command that must leave its sandbox, and an Allow there lifts the sandbox, so that request still asks, whatever the command (`Guard::allows_outside_sandbox`). |
| Gemini CLI | `session/request_permission` is answered `allow_once` at once. |

A command is read-only when all of this holds:

- It is POSIX shell text. On Windows no command is read-only: the CLI's
  shell may be PowerShell or cmd.
- It is simple commands joined only by `|`, `&&`, `||`, `;` or new lines.
  A backslash before a new line joins the lines, as the shell does.
- Each simple command starts with one of these programs, by its bare
  name: `cat`, `head`, `tail`, `ls`, `pwd`, `echo`, `printf`, `wc`, `grep`,
  `egrep`, `fgrep`, `rg`, `sort`, `uniq`, `cut`, `tr`, `nl`, `jq`, `stat`,
  `file`, `du`, `df`, `which`, `whoami`, `date`, `basename`, `dirname`,
  `realpath`, `diff`, `cmp`, `comm`, `column`, `find`, `git`.
- Redirects: only input from a plain relative file name (`< file`; never
  an absolute path, `..` or `~`, so never bash's `/dev/tcp` or `/dev/udp`
  sockets) or `/dev/null`, stdout or
  stderr to `/dev/null` (`2>/dev/null`, `>/dev/null`), and stdout and
  stderr to each other (`2>&1`, `>&2`).
- No `$` (variables, `$(...)`), backticks, `<(` or `>(`, `(` or `)`, `{` or
  `}`, `!`, a comment, a background `&`, `|&`, here-docs or here-strings,
  `>>`, `>|`, `&>`, `<>`, an env assignment (`FOO=1 ls`), control
  characters, or an unclosed quote. Quotes and backslashes are read as the
  shell reads them.
- No argument names `/dev/tcp` or `/dev/udp`.
- These programs only read whatever their flags, and none takes an
  output file: `cat`, `head`, `ls`, `pwd`, `echo`, `printf`, `wc`, `grep`,
  `egrep`, `fgrep`, `cut`, `tr`, `nl`, `stat`, `du`, `df`, `which`,
  `whoami`, `basename`, `dirname`, `realpath`, `diff`, `cmp`, `comm`,
  `column`.
- The others ask on any unquoted glob (`*`, `?`, `[`, `]`, `^`, `#`), since
  a file name could expand to a flag, and on these flags:
  - `find`: `-exec`, `-execdir`, `-ok`, `-okdir`, `-delete`, `-fprint`,
    `-fprint0`, `-fprintf`, `-fls`.
  - `sort`: `-o` (also in a group such as `-uo`), `--output`,
    `--compress-program`.
  - `uniq`: a second operand (the output file). `-` and every word after
    `--` count as operands.
  - `tail`: `-f`, `-F` and `--follow` (it never ends).
  - `jq`: any argument with `env`, `ENV` or `__prog_args` (`env`, `$ENV`
    and `$__prog_args` read the run's environment, the run token
    included), and `-f`, `--from-file` and `-L` (also attached, as
    `-Lpath` or `--from-file=x`), which load jq code from a file.
  - `file`: `-C`, `--compile`.
  - `date`: `-s`, `--set`, or a bare time such as `0101120026`.
  - `rg`: `--pre`, `--pre-glob`, `--hostname-bin`.
  - `git`: only `status`, `log`, `show`, `diff`, `blame`, `rev-parse`,
    `ls-files`, `branch` (no arguments, or only `-a`, `-r`, `-v`, `-vv`,
    `--all`, `--remotes`, `--list`, `--verbose`) and `remote` (no
    arguments, or only `-v` or `--verbose`). No option before the
    subcommand but `--no-pager` (so `-c`, `-C`, `--git-dir`, `--work-tree`,
    `--exec-path` and `-p` ask). After it, `-o`, `--output`, `--ext-diff`,
    `--textconv` and `--exec-path` ask.
  - A long option asks also when it could be a short form of one of these
    (`--out` for `--output`): GNU tools and git take a unique prefix.

Anything else asks as before, `python3`, `node`, `bash -c`, `sh -c`,
`awk`, `sed`, `xargs`, `tee`, `env`, `eval`, `exec` and `sudo` included.
Reading a file needs no ask (Read is a safe tool), so a command that only
reads is no riskier. Its output goes to the model, as a file read does.

## How each CLI asks

| CLI | How it runs | How it asks |
| --- | --- | --- |
| Claude Code | `claude -p` with `--input-format stream-json`, `--include-partial-messages`, `--permission-prompt-tool stdio`, `--permission-mode default`, `--settings {"disableAllHooks":false,"disableSkillShellExecution":true}`, `--no-session-persistence`, `--append-system-prompt-file`, nocal's server in `--mcp-config`, `--allowedTools mcp__nocal` | A `PreToolUse` hook (registered at `initialize` on stdin) answers `ask` for every tool that is not safe, so the user's allow rules and modes cannot skip it. If Claude Code does not take the hook, the run fails before the first message. Every `can_use_tool` becomes the event (the user's own ask rules included), except the plan-mode tools. |
| Codex | `codex app-server` with `approval_policy="on-request"`, `sandbox_mode="read-only"`, web search off, and nocal's server set with `-c` and its tools approved | An ephemeral `thread/start` sets every other MCP server to `prompt`, as its default and for each tool it lists (plugin servers under `plugins.<id>`), and `developerInstructions` to nocal's prompt. Approval requests for commands, file changes, more access and MCP tools become the event. `serverRequest/resolved` takes a request back. |
| Gemini CLI | `gemini --acp --approval-mode default --admin-policy <run folder>/policy.toml` | The admin policy asks for every tool, then allows the safe tools and nocal's server. The admin tier wins over the user's policies. `session/request_permission` becomes the event. nocal's server is added in `session/new`. |

How the 0.7.0 answers reach each CLI:

| CLI | `mode` and rules | `scope: conversation` | Deny `message` | Steps from |
| --- | --- | --- | --- | --- |
| Claude Code | The hook gives no decision (so the user's deny rules still run) and `can_use_tool` allows at once | The rule is added to the run's own check | The deny reason | `assistant` tool_use blocks, `user` tool_result blocks, `stream_event` text deltas (`--include-partial-messages`), `TodoWrite` |
| Codex | The approval is accepted at once, with no event | `acceptForSession` (a command or a file change), and the rule | A plain `decline`, then the message as `turn/steer` input for the same turn (dropped if the turn ended) | `item/started` and `item/completed` for `commandExecution`, `fileChange`, `mcpToolCall`, `webSearch`; `item/commandExecution/outputDelta`; `item/agentMessage/delta`; `turn/plan/updated` |
| Gemini CLI | `allow_once` at once, with no event | Still `allow_once` on the wire; the rule is the run's own | Dropped: ACP takes no input during a turn | `tool_call`, `tool_call_update` (its `diff` content), `agent_message_chunk`, `plan` |

## Companion HTTP API

The companion (`nocal agent serve`) streams events as NDJSON on
`POST /v1/runs`, the `permission` event included.

`POST /v1/runs/<runId>/permissions/<id>` answers one request.

- Body: `{"allow": true}` or `{"allow": false}`, plus (0.7.0) optional
  `"scope": "once" | "conversation"` and `"message"` (at most 4000
  characters).
- 204: answered.
- 404 `{"error":{"code":"no_request","message":"..."}}`: the run has no
  open request with that id (unknown, answered already, or the run ended).
- 400 `bad_request`: the body has no boolean `allow`, or a bad `scope`
  or `message`.
- The route has the same Host, Origin and pairing checks as the other run
  routes, and only the origin that started the run can answer (404
  otherwise).
- A request the CLI took back gets 404, so the app can drop its card.

The companion reports version 0.6.0 or later in `GET /v1/status` when it
has this route. The app can require that version before it runs.

Since 0.7.0:

- `GET /v1/status` adds
  `features: ["toolEvents","permissionScopes","modes","workDir","workdirs"]`.
  A page checks a feature rather than the version.
- `POST /v1/runs` takes `mode`, `allowRules`, `workDir` and `wallSeconds`
  (400 `bad_request` for a bad value; a rule kind it does not know is
  dropped).
- `GET /v1/workdirs` answers
  `{"folders":[{"path":"/Users/x/Projects/a","lastUsed":"2026-12-08T10:00:00Z"}]}`:
  recent folders from Claude Code sessions (`$CLAUDE_CONFIG_DIR` or
  `~/.claude/projects/*`: the `cwd` of the newest line in each project's
  newest session file) and Codex sessions (`$CODEX_HOME` or
  `~/.codex/sessions/**`: each file's first line `cwd`), newest first, at
  most 20, only folders that still exist. Same Host, Origin and pairing
  checks as the run routes.

Since 0.7.1:

- `GET /v1/status` `features` adds `waitWithoutLimit`.
- `POST /v1/runs` takes `pauseWallWhileWaiting` (true or false; 400
  `bad_request` for another value).
- `nocal ask` sets `pauseWallWhileWaiting` from the API start answer's
  `waiting_extends_run`. Then a report or heartbeat to
  `POST /agent/runs/<id>/report/` carries `"waiting": true` when a request
  was open at any time since the previous report: one is open now, one
  was open at the previous report, or one opened since (even if it was
  answered before this report). The API counts the whole gap since the
  previous report as waiting, so this rule leaves no wait uncounted. The
  flag is sticky until a report the API takes; a report that fails keeps
  it for the next one. The finish never carries it, and nothing is sent
  when the API did not offer `waiting_extends_run`. The nocal app uses the
  same rule for its own reports.

## Known limits

The guard can't close these:

- Codex: an `allow` rule in your execpolicy (`rules/*.rules`) runs that
  command without an ask.
- Codex: a command the read-only sandbox can run (one that only reads)
  runs without an ask.
- Read-only commands: `git` reads the repository's own config
  (`.git/config`) and the user's, and some keys there run programs
  (`core.fsmonitor`, `diff.external`, a diff driver's `textconv`,
  `gpg.program`). A run's own edits to `.git` always ask, but a repository
  whose config was changed some other way can run code through
  `git status` or `git diff`.
- Claude Code: your own `PermissionRequest` hooks decide before nocal sees
  the ask. A hook that allows a tool skips the ask.
- Claude Code: managed settings with `allowManagedHooksOnly` can turn off
  nocal's guard hook. If Claude Code refuses the hook, the run fails before
  it starts; if it takes the hook but never calls it, your own allow rules
  decide.
- Codex: nocal sets `shell_environment_policy.exclude` to keep the run
  token out of shell commands. This replaces your own `exclude` list for
  the run.
- Codex: an MCP server or tool whose name has a `.`, or a plugin whose id
  has a `.`, can't be set to ask in the run's config, so a saved "Always
  allow" for it still holds.
- Codex: apps (connectors) are not listed by Codex, so only their default
  is set to ask, not each tool.
- Claude Code: a user agent that reuses a built-in name (`general-purpose`,
  `Explore`, `Plan`) runs as a subagent without an ask, even if its own
  definition sets an `isolation`.
- Gemini CLI: checked only against a fake CLI in tests, not a real one.
- Gemini CLI: nocal can't turn its session history off, so its runs may
  be saved as sessions.
