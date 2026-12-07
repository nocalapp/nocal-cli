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
- the user's home folder as the working folder;
- nocal's prompt added after the CLI's own prompt, not in place of it;
- nocal's MCP server added, with the run's token.

A guard is always on. For the tools below it overrides the user's own
allow lists and modes, with the exceptions in Known limits.

| Kind of tool | What happens |
| --- | --- |
| Shell commands | Ask |
| File writes and edits | Ask |
| Web fetch and web search | Ask |
| Tools on any MCP server other than `nocal` | Ask |
| Reads, todo and plan tools, subagents | Run |
| nocal's MCP tools | Run |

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
or when `on_event` returns false (the host's stream went away).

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
}
```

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
  is never cut. A request whose detail is over 20000 characters gets no
  event: the crate denies it at once. Claude Code's deny tells the model
  to split it into smaller steps. Codex and Gemini CLI answers have no
  message field, so they get a plain decline.

The other events (`started`, `text`, `stderr`, `done`) are unchanged.

## How each CLI asks

| CLI | How it runs | How it asks |
| --- | --- | --- |
| Claude Code | `claude -p` with `--input-format stream-json`, `--permission-prompt-tool stdio`, `--permission-mode default`, `--settings {"disableAllHooks":false,"disableSkillShellExecution":true}`, `--no-session-persistence`, `--append-system-prompt-file`, nocal's server in `--mcp-config`, `--allowedTools mcp__nocal` | A `PreToolUse` hook (registered at `initialize` on stdin) answers `ask` for every tool that is not safe, so the user's allow rules and modes cannot skip it. If Claude Code does not take the hook, the run fails before the first message. Every `can_use_tool` becomes the event (the user's own ask rules included), except the plan-mode tools. |
| Codex | `codex app-server` with `approval_policy="on-request"`, `sandbox_mode="read-only"`, web search off, and nocal's server set with `-c` and its tools approved | An ephemeral `thread/start` sets every other MCP server to `prompt`, as its default and for each tool it lists (plugin servers under `plugins.<id>`), and `developerInstructions` to nocal's prompt. Approval requests for commands, file changes, more access and MCP tools become the event. `serverRequest/resolved` takes a request back. |
| Gemini CLI | `gemini --acp --approval-mode default --admin-policy <run folder>/policy.toml` | The admin policy asks for every tool, then allows the safe tools and nocal's server. The admin tier wins over the user's policies. `session/request_permission` becomes the event. nocal's server is added in `session/new`. |

## Companion HTTP API

The companion (`nocal agent serve`) streams events as NDJSON on
`POST /v1/runs`, the `permission` event included.

`POST /v1/runs/<runId>/permissions/<id>` answers one request.

- Body: `{"allow": true}` or `{"allow": false}`.
- 204: answered.
- 404 `{"error":{"code":"no_request","message":"..."}}`: the run has no
  open request with that id (unknown, answered already, or the run ended).
- 400 `bad_request`: the body has no boolean `allow`.
- The route has the same Host, Origin and pairing checks as the other run
  routes, and only the origin that started the run can answer (404
  otherwise).
- A request the CLI took back gets 404, so the app can drop its card.

The companion reports version 0.6.0 or later in `GET /v1/status` when it
has this route. The app can require that version before it runs.

## Known limits

The guard can't close these:

- Codex: an `allow` rule in your execpolicy (`rules/*.rules`) runs that
  command without an ask.
- Codex: a command the read-only sandbox can run (one that only reads)
  runs without an ask.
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
