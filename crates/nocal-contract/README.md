# nocal-contract

Black-box contract tests for the `nocal` CLI. Dev only, never shipped.

The suite runs any `nocal` binary against a fake API server on 127.0.0.1 and
checks what scripts and coding agents rely on: commands, flags, `--json`
output, error codes, exit codes and the HTTP requests the CLI sends. The
TypeScript build is the reference. The Rust CLI must pass the same cases.

## Run it

Build the TypeScript CLI first (`npm run build`), then:

```sh
NOCAL_BIN="node dist/index.js" cargo test -p nocal-contract
```

- `NOCAL_BIN` is a path or a command. A relative path in it is resolved
  from the repo root. Without `NOCAL_BIN` the contract tests skip.
- `CASE=<text>` runs only the cases whose id (`<file>/<name>`) contains the
  text.
- `RECORD=1` runs the cases and writes the binary's output into each case's
  `expect`. Record only from the TypeScript build. Read the diff before you
  commit it.
- `GENERATE_SWEEP=1` rewrites `cases/generated-sweep.json` and
  `cases/blocked-stubs.json` from `manifest/`. Record them after.

## How a case runs

Each case gets its own temp folder with three folders: `work` (the working
directory), `config` (`NOCAL_CONFIG_DIR`) and `home` (`HOME`). The runner
clears the environment, then sets:

| Variable | Value |
| --- | --- |
| `NOCAL_API_URL` | The fake API, `http://127.0.0.1:<port>` |
| `NOCAL_TOKEN` | `test` |
| `NOCAL_CONFIG_DIR` | The case's `config` folder |
| `NOCAL_NO_UPDATE_CHECK` | `1` |
| `TZ` | `UTC` |
| `NO_COLOR` | `1` |
| `PATH`, `TMPDIR` | Copied from the runner |

stdout is a pipe, so the CLI prints JSON unless the case's config asks for
text (`"config": {"config.json": {"profiles": {"default": {"output": "text"}}}}`).

## Case files

`cases/*.json`, each `{"cases": [ ... ]}`. One case:

```json
{
  "name": "success",
  "argv": ["whoami"],
  "env": {"NOCAL_TOKEN": null, "NOCAL_PROFILE": "work"},
  "stdin": "text for --input -",
  "config": {"config.json": {"profiles": {"default": {"output": "text"}}}},
  "files": {"body.md": "# Title"},
  "routes": [
    {"method": "GET", "path": "/me/", "query": {"page": "2"}, "status": 200, "json": {"id": 7}}
  ],
  "expect": {
    "exit": 0,
    "stdout": {"user": {"id": 7}},
    "stderr": null,
    "requests": [{"method": "GET", "path": "/me/"}]
  }
}
```

| Key | Meaning |
| --- | --- |
| `name` | Unique in its file. The case id is `<file stem>/<name>`. |
| `argv` | The arguments after `nocal`. |
| `env` | Changes to the environment: a string sets a variable, `null` removes it. |
| `stdin` | Text for stdin. Without it, stdin is empty (not a terminal). |
| `config` | Files to write in the config folder: a string is written as is, anything else as JSON. |
| `files` | Files to write in the work folder, the same way. |
| `routes` | The fake API's answers. |
| `requests_unordered` | `true` when the command sends some requests at the same time: the request log is sorted before the compare. |
| `check_files` | Paths (relative to the work folder, or `{{CONFIG_DIR}}/...`) whose content goes into `expect.files`, such as a download or `config.json`. |
| `expect` | What must happen. `RECORD=1` writes it. |

A route matches a request when each of `method`, `path` and `query` that
it gives matches. Leave one out to match any value. `query` is an object
and must equal the whole query; a key sent more than once is an array. The
first route that matches answers. `"once": true` answers only once, so a
later route can answer the same request.

The answer: `status` (default 200), then `json` (sent as
`application/json`), or `text` (`text/plain`), or neither for an empty
body. `content_type` and `headers` override or add headers. A request no
route matches gets a 404 `{"detail": "fake API: no route for ..."}`.

`expect` has:

| Key | Meaning |
| --- | --- |
| `exit` | The exit code. |
| `stdout`, `stderr` | The stream parsed as one JSON value, or `null` when it is empty. Compared as JSON, not bytes. |
| `stdout_text`, `stderr_text` | Used instead when the stream is not one JSON value (text mode, help). Compared as text. |
| `requests` | Every request the fake API got, in order: `method`, `path` (as sent, not decoded), `query` (decoded, when there is one), `headers` (only `X-...` headers, such as `nocal api -H`) and `body` (parsed JSON, the parts of a multipart form, or text). |
| `files` | With `check_files`: each file's content, as `{"json": ...}` when it is JSON, else as text, or `null` when there is no file. |

An expected string may hold `{{ANY}}`, which matches any text. Use it only
for text the runtime writes, such as an OS error message
(`"Could not read --file file missing.md: {{ANY}}"`) or the version. A new
recording keeps an `expect` that still passes, so the wildcards stay.

## Placeholders

The runner writes machine-specific text as placeholders in `expect`, and
fills the same placeholders in `argv`, `env`, `stdin`, `config`, `files`
and `routes`:

| Placeholder | Value |
| --- | --- |
| `{{WORK}}` | The work folder |
| `{{CONFIG_DIR}}` | The config folder |
| `{{API}}` | The fake API's base URL |
| `{{DAY+n}}`, `{{DAY-n}}` | Today plus or minus n days in UTC (`YYYY-MM-DD`), n from 0 to 14 |
| `{{NOW}}` | Output only: a date and time on yesterday, today or tomorrow, such as a `modified_at` the CLI sets from the clock |

Dates in `routes` should be in 2025 or earlier, or use a `{{DAY...}}`
placeholder. A literal date near today would turn into a placeholder in
the output and break the case later.

## The help walk

`tests/help.rs` runs `nocal --help` and the help of every command it lists,
all the way down. It checks that every generated command in
`manifest/_surface.json` exists with its arguments and flags, and that
every command and flag in `help-tree.json` still exists. A binary may add
commands and flags, never drop one. It also compares each command's help
text, byte for byte, with `help-text.json`. `RECORD=1` writes both files.
The Rust build skips the help text of a pending command, and of a command
whose subcommand is pending (its command list differs until then).

## Pending cases

The Rust CLI (`crates/nocal`) does not have every command yet.
`pending.json` lists what it does not pass:

- `cases`: case ids, or a file prefix such as `notes/`.
- `help`: command paths for the help walk, such as `notes list`.

Every binary except the TypeScript build (`node ...`) skips these. CI runs
the suite on both builds. A pending case that passes, a pending command
that exists, or an entry that matches no case fails the run, so the list
only gets shorter. A skipped case must also run a command listed in
`help` (its first argv words, flags left out). So a prefix such as
`notes/` cannot hide a new case for a ported command such as
`notes trash list`. When you port a command, remove its entries.

```sh
cargo build -p nocal
NOCAL_BIN=target/debug/nocal cargo test -p nocal-contract
```

## Not covered yet

- The agent companion (`agent serve` and its `/v1/*` routes, Origin and
  Host checks, pairing, NDJSON runs), `agent install` and the other
  `agent` commands, and `ask` runs against a fake engine.
- `login`, `logout`, a saved login and its refresh on 401, `setup`,
  `update` and the update notice.
- `completion` scripts, and help text itself (the walk checks names only).
- Prompts at a terminal (the y/N confirm): stdin is never a terminal here.
- Removed-command stubs: `_surface.json` has no `removed` entry yet. The
  sweep adds a case for each one when there is.
