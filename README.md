# nocal CLI

[nocal](https://nocal.app) is a calendar and notes app.

`nocal` is a command-line client for the nocal REST API. It is for scripts and
coding agents such as Claude Code, Codex and Cursor.

- It calls the nocal REST API directly. It is not an MCP client and runs no model.
- Curated commands read and write notes as Markdown, start your weekly note,
  list, add and check off tasks, read events and calendars, report what you
  are working on, and read your team's Working on cards.
- They also read what needs you and agent proposals. The CLI never approves
  or rejects a proposal: the person does that in nocal.
- Its commands and `--json` output are a public contract (see below).
- `nocal api` sends any request to the API, like `gh api`.
- `nocal agent` runs a local companion so the nocal web app can use Claude
  Code, Codex or Gemini CLI on your computer (see "Local agent for the web
  app"). The CLI itself still runs no model.

The CLI is in early development (v0). Install and set it up with
`npx @nocal/cli setup` (any system with npm), or with
`curl -fsSL https://nocal.app/install.sh | sh` (see "Install"). It is on
npm as `@nocal/cli`.

It needs nocal API 4.0.0 or later. Generated commands need 4.2.0 or later.
See "API versions".

## Install

With npm, on macOS, Linux or Windows (x64, or arm64 on macOS and Linux):

```sh
npx @nocal/cli setup
```

Setup asks first: "Install nocal so you can run it by name?" Press Enter
and it runs `npm install -g @nocal/cli@<this version>`, checks that npm's
global bin folder is on your PATH, and shows the fix when it is not. The
same works with `pnpm dlx`, `yarn dlx` and `bunx`. Then it signs you in and adds tab completion and the Claude Code
skill. If you skip the install, or it fails (for example with `EACCES`),
setup prints the npm command and skips tab completion and the skill: they
need `nocal` on your PATH.

With the install script, on macOS and Linux:

```sh
curl -fsSL https://nocal.app/install.sh | sh
```

On Windows, in PowerShell:

```powershell
irm https://nocal.app/install.ps1 | iex
```

With npm alone:

```sh
npm install -g @nocal/cli
```

The npm package runs the same one-file `nocal` program as the install
script. npm installs it from a second package made for your system, such
as `@nocal/cli-darwin-arm64` or `@nocal/cli-linux-x64` (the Linux ones are
static, so they run on any distribution, Alpine too). `@nocal/cli` itself
is a small launcher, so npm only needs a Node.js it supports (18 or later);
nocal does not need Node.js 22. If npm skipped that second package (with
`--no-optional`, `--omit=optional` or `omit=optional` in `.npmrc`), `nocal`
says so: install again without that setting, or use the install script.

The install script puts one file, `nocal`, in `~/.local/bin`
(`%LOCALAPPDATA%\Programs\nocal` on Windows). It needs nothing else, not
even Node.js. At a terminal it then runs `nocal setup`.

To remove it:

1. If you set up the agent companion, remove it first, so nothing starts
   the old file at login:

   ```sh
   nocal agent uninstall
   ```

2. Delete the file:

   ```sh
   rm ~/.local/bin/nocal
   ```

For an npm install, run `nocal agent uninstall`, then
`npm uninstall -g @nocal/cli`.

| Variable | What it does |
| --- | --- |
| `NOCAL_BIN` | The folder the install script puts `nocal` in. Default: `~/.local/bin`. |
| `NOCAL_NO_SETUP` | Set it to stop the install script from running `nocal setup`. Setup also does not run in CI or without a terminal. |
| `NOCAL_NO_UPDATE_CHECK` | Set it to `1` to turn off the update notice. |
| `NOCAL_UPDATE_SITE` | Where `nocal update` and the notice get builds. Default: `https://nocal.app`. |

### Set up

```sh
nocal setup
```

At a terminal, setup asks up to six questions. Enter signs you in, turns
on the agent companion and gets the desktop app, and skips the other
questions.
Each answer is saved at once.

1. **Sign in.** It runs the browser login (`nocal login`), or says you are
   signed in already. With no browser (over SSH, or on Linux with no
   display), it shows how to sign in with a token:
   `nocal login --with-token < token.txt`.
2. **Tab completion.** It writes the completion script for your shell
   (`~/.zfunc/_nocal` for zsh,
   `~/.local/share/bash-completion/completions/nocal` for bash,
   `~/.config/fish/completions/nocal.fish` for fish). For zsh and bash it
   then asks before it adds one line to `~/.zshrc` or `~/.bashrc`
   (`~/.bash_profile` on macOS), and shows you the line first. That is a
   question of its own.
3. **Claude Code skill.** It copies the nocal agent skill to
   `~/.claude/skills/nocal` (or `$CLAUDE_CONFIG_DIR/skills/nocal`), with
   `.nocal-skill.json`: a SHA-256 of each file it wrote. When a file no
   longer matches its hash, you edited it: setup says your edits will be
   replaced before it asks. A linked folder is left as it is. Skills for
   Codex and Gemini CLI come later.
4. **The web app's agent.** When Claude Code, Codex or Gemini CLI is on
   your PATH, setup asks "Let the nocal web app use Claude Code on this
   computer?" (with the CLIs it found). Enter means yes: it runs the same
   steps as `nocal agent install`, so the agent companion starts at login
   (see "Local agent for the web app"). It does not open your browser: to
   use the companion from nocal in a browser, run `nocal agent pair`. It
   says the companion is on only when the companion answers; when it does
   not, setup prints the log file. With
   `--agent`, this question comes right after sign-in, and when no CLI is
   found, setup says to install Claude Code and then press Check again in
   nocal. Setup does not ask from npx.
5. **The desktop app.** On macOS and Windows, when the nocal desktop app
   is not installed, setup asks "Get the nocal desktop app?". Enter means
   yes: it runs the same steps as `nocal app install` (see "Desktop app").
   When the app is installed, setup says so, with its version. On Linux
   this step is skipped.

When the companion is set up already, setup does not ask. It checks that
the companion answers, and starts it again when it does not.

Without a terminal (a pipe, CI, `--json`, or an AI agent's run), setup asks
nothing. It prints the commands to run instead, and `--json` prints
`{"asked":false,"run":[...],"signed_in","completions","skill","installed","agent_companion"}`.
When a coding-agent CLI is installed, `run` lists `nocal agent install`
(not in an AI agent's run). On macOS and Windows, when the desktop app is
not installed, `run` lists `nocal app install --yes`. `agent_companion` is true when this run set up
the companion (or checked one that was on) and it answered.
From npx, `run` starts with `npm install -g @nocal/cli@<version>`, and
`--yes` runs that install too. `installed` is true when this run installed
nocal with npm.

| Flag | What it does |
| --- | --- |
| `--yes` | Do every step without asking. It never edits an rc file: it prints the line to add. It leaves a skill you edited, and with `CI` set it does not sign in. An AI agent may not use it (`agent_not_allowed`). |
| `--no-completions` | Skip tab completion. |
| `--no-skill` | Skip the Claude Code skill. |
| `--no-agent` | Skip the agent companion question. |
| `--agent` | Always include the agent companion step, even when no coding-agent CLI is found. With `--yes`, set it up without asking. An installer that opts in to the companion runs `nocal setup --agent`. |

`--yes` alone does not set up the agent companion, because it opens a
listener on `127.0.0.1`: it prints `nocal agent install` instead. Pass
`--yes --agent` to opt in. `--yes` does not download the desktop app
either: it prints `nocal app install --yes`.

### Desktop app

```sh
nocal app install
```

Installs the nocal desktop app on macOS and Windows. It gets the newest
version from the same feed the app's own updater reads, so after this the
app updates itself. When the same or a newer version is installed, it does
nothing and downloads nothing. When the app is open, it changes nothing
and asks you to quit the app first.

- **macOS.** It downloads the zip for this Mac (Apple Silicon, also under
  Rosetta, or Intel), and checks its size and SHA-512 against the feed. It
  unpacks it with `ditto`, then checks the app:
  - `codesign` checks for nocal's Developer ID signature: a certificate
    from Apple, team `2XLLK57AFU` and id `app.nocal`.
  - Gatekeeper (`spctl`) must accept it, so it must be notarized.
  - Its Info.plist must say `app.nocal` and the feed's version.

  Then it moves the app to `/Applications/nocal.app`, or to
  `~/Applications/nocal.app` when `/Applications` can't be written. An
  installed app stays where it is. An older copy is moved aside, the new
  one moved in, and only then is the old one deleted. If the new one can't
  move in, the old one goes back. If an install was stopped, the next one
  cleans up what it left.
- **Windows.** It downloads the installer, checks its SHA-512 and its
  Authenticode signature (`Get-AuthenticodeSignature` must say `Valid`, and
  the signer must be nocal's), and runs it silently (`/S`).
- **Linux.** There is no desktop app yet: it fails with `no_desktop_app`
  (exit 2) and points to https://nocal.app/downloads.

It asks first at a terminal. Without one, pass `--yes`, or it fails with
`confirmation_required`. An AI agent may run it with `--yes`, for example
to set up a teammate's computer.

| Flag | What it does |
| --- | --- |
| `--yes` | Install without asking. |

`--json` prints `{"version","was","installed","path"}`: the feed's
version, the version installed before (or `null`), whether this run
installed it, and where the app is (or `null`). Progress goes to stderr.

### Update

```sh
nocal update
```

- A nocal from the install script gets the newest build from
  `https://nocal.app/cli/`. It downloads the gzip-compressed build
  (`<build>.gz`) when the release has one, else the raw build. It checks
  the download against the release's `SHA256SUMS`, writes it next to itself as `nocal.new`, runs
  `nocal.new --version`, and only then puts it in place. Nothing changes
  when a step fails. It refuses a `nocal` that is a symlink or that it can't
  write. It uses a download only from https on `nocal.app`, `github.com`,
  `objects.githubusercontent.com`, `release-assets.githubusercontent.com`
  or the `NOCAL_UPDATE_SITE` host, after redirects.
- A nocal from npm never replaces npm's files. It prints
  `npm install -g @nocal/cli@latest`, and at a terminal offers to run it.
  After npm, it runs its own file again: if that is not the new version,
  npm updated another install (another `npm prefix -g`), and it fails with
  `update_failed`. When npm does not have the new version yet (the GitHub
  release comes out a few minutes before npm), it says so: try again
  later. On Windows it only prints the command: npm can't replace a
  `nocal.exe` that is running.
- A nocal from pnpm prints `pnpm add -g @nocal/cli@latest` (in a pnpm
  project, `pnpm add @nocal/cli@latest`, to run there) and does not
  run it.
- A nocal run by npx has nothing to update. It fails with `update_failed`
  and says to run `npx @nocal/cli@latest`, or to install with npm.
- After an update, it restarts the agent companion when one is set up
  (`nocal agent install`), so the companion runs the new nocal. On Windows
  it stops the companion just before it swaps the file, and starts it
  again after. A failed restart is a caution, not an error.
- It prints `nocal X is the newest.` or `Updated nocal from X to Y.`
  `--json` prints `{"version","was","updated","method"}`.
- An AI agent may not run it (`agent_not_allowed`). The error names the
  variable that marked the run. `NOCAL_AGENT=0` says a person runs it, and
  wins over the other variables.

### The update notice

At a terminal, every 4 hours, nocal asks
`https://nocal.app/cli/version?for=notice` whether a newer nocal is out. It
asks in the background, for 2 seconds at most, and waits at most 300 ms
after a command. When no version comes back by then, because the site is
slow, down, or names no version, it asks again after 10 minutes. When one
is out, it prints
one line to stderr after the command:

```text
! nocal 0.3.0 is out (you have 0.2.0). Run: nocal update
```

For an npm install it names `npm install -g @nocal/cli@latest`, for pnpm
`pnpm add -g @nocal/cli@latest` (in a project, `pnpm add @nocal/cli@latest`), and for npx `npx @nocal/cli@latest`. On Windows an npm install gets
`nocal update`, which prints the npm command and what to stop first.

It sends only the nocal version (the `x-nocal-cli` header). It saves the
answer in `update-check.json` in the config folder. It is off with
`NOCAL_NO_UPDATE_CHECK=1`, in CI, with `--json` or JSON output, when stderr
is not a terminal, in an AI agent's run, and for `nocal update` itself.

An AI agent's run is one with `NOCAL_AGENT` (any value but `0`),
`CLAUDECODE`, `NOCAL_RUN_TOKEN`, `GEMINI_CLI` or `CODEX_SANDBOX` set.

## Install from source

You need Rust 1.88 or later (CI and releases use 1.96).

```sh
git clone https://github.com/nocalapp/nocal-cli.git
cd nocal-cli
cargo build --release -p nocal
```

Then copy the program to a folder on your PATH, for example:

```sh
cp target/release/nocal ~/.local/bin/nocal
```

On Windows the program is `target\release\nocal.exe`. A `nocal` that
runs from `target/` counts as a source checkout: `nocal update` does not
replace it (update with `git pull` and build again), and it shows no
update notice. The copy in `~/.local/bin` is a normal install.

To remove it, run `nocal agent uninstall` (if you set up the agent
companion), then delete the file you copied.

## Log in

```sh
nocal login
```

1. The CLI opens your browser at the nocal sign-in page.
2. You sign in and approve access.
3. The browser goes back to a one-time server the CLI runs on
   `http://127.0.0.1:<port>/callback`, and the CLI saves your login.

The browser must run on the same machine as the CLI, because step 3 goes to
`127.0.0.1`. The CLI waits 5 minutes for you to finish, then stops with
`login_timeout`.

`nocal login --no-browser` prints the URL instead of opening it. You still
open it in a browser on the same machine.

Over SSH, or on a machine with no browser, save a token instead (see
"Log in with a token" below), or set `NOCAL_TOKEN`. A browser login flow for
remote machines is a planned follow-up.

The login asks for no scopes. The auth server gives the CLI its standard set
of scopes, and the CLI saves the scopes it was granted.

Check who you are logged in as:

```sh
nocal whoami
```

Log out (this revokes the token and deletes the saved login):

```sh
nocal logout
```

### Log in with a token

```sh
nocal login --with-token < token.txt
```

The CLI reads one token from stdin, like `gh auth login --with-token`. It
checks the token with the API (`GET /me/`) and saves it only if the API
accepts it. If the API rejects it, the CLI saves nothing and exits 3
(`auth_failed`).

- nocal does not refresh a saved token. An OAuth access token lasts about 30
  minutes; then run the command again, or use `nocal login`.
- A token from the nocal app is not limited by OAuth scopes: it can do
  anything your account can. The CLI still never approves or rejects agent
  proposals.
- `nocal logout` deletes a token saved this way, but does not revoke it.
  Revoke it where you made it.
- nocal 0.1.0 does not know a pasted token: its `nocal logout` revokes it,
  so the token stops working everywhere. Log out with a later CLI.
- When the API is not the default one, the CLI says which API checks the
  token.

The output is the same as `nocal login`.

### CI, SSH and headless use

Set `NOCAL_TOKEN` to an OAuth access token. The CLI then uses it instead of a
saved login and never tries to refresh it.

```sh
NOCAL_TOKEN=... nocal whoami
```

`NOCAL_TOKEN` belongs to one API: the default API, or the one in
`NOCAL_API_URL`. The CLI ignores it when you pass `--api-url`, or when the
profile's `api_url` names another API, so the token never goes to an API it
was not meant for. Set `NOCAL_API_URL` with the token
to use another API.

`NOCAL_TOKEN` should be an OAuth access token issued to the CLI (for example,
the `access_token` from a `nocal login` on another machine). The CLI sends
any token as a Bearer token, so a session token copied from the nocal app may
also work. The CLI treats it like any other token: it still never approves or
rejects agent proposals. OAuth access tokens last 30 minutes,
so this suits short jobs. When the API rejects the token, the CLI exits 3 and
says so.

### Where the login is saved

The CLI saves tokens in `~/.config/nocal/credentials.json` (or
`$XDG_CONFIG_HOME/nocal/`, or `%APPDATA%\nocal\` on Windows). Only your user
can read the file (mode 0600). Set `NOCAL_CONFIG_DIR` to use another
directory.

Access tokens last 30 minutes. The CLI refreshes them for you. Refresh tokens
last 90 days and change on each refresh.

Each saved login remembers the auth server that issued it. The CLI refreshes
and revokes the login only at that server. Changing `NOCAL_AUTH_URL` later
affects new logins only.

The file has a `version`. A CLI that finds a newer version than it knows
refuses to change the file and asks you to upgrade. The CLI keeps fields it
does not know when it saves the file.

Each profile has its own logins (see "Profiles and settings"). The `default`
profile uses the file's top-level `hosts`, as every earlier CLI did, so an
existing file needs no change. Other profiles sit under `profiles`. The
format version stays 1, so an older CLI can still use and refresh the
default login.

## Profiles and settings

A profile is a named set of logins and settings. Use one to keep two
accounts, or two APIs, apart.

```sh
nocal login --profile work
nocal config set org 12 --profile work
NOCAL_PROFILE=work nocal team list
```

The profile is `--profile <name>`, else `NOCAL_PROFILE`, else `default`. A
name has letters, digits, `-` and `_`.

`nocal config` reads and changes the profile's settings in `config.json`,
next to `credentials.json` (mode 0600):

| Command | Does |
| --- | --- |
| `nocal config list` | Print every setting of the profile. |
| `nocal config get <key>` | Print one setting. |
| `nocal config set <key> <value>` | Save one setting. |
| `nocal config unset <key>` | Remove one setting. |

| Key | Does |
| --- | --- |
| `api_url` | API base URL. `--api-url` and `NOCAL_API_URL` win over it. |
| `output` | `json`, `text` or `auto` (the default: text on a terminal, JSON otherwise). `--json` wins over it. |
| `org` | Organization id for commands with `--org` (today `nocal team list`), when you leave out `--org`. |
| `timeout` | Seconds to wait for each HTTP request, from 0.001 to 2147483.647. `NOCAL_TIMEOUT` wins over it. |

An unknown key exits 2 (`usage`).

## Shell completion

`nocal completion <shell>` prints a completion script for `bash`, `zsh` or
`fish`. It covers every command (hand-written and generated), flag, and
fixed flag value. It does not complete ids.

```sh
# bash: add to ~/.bashrc
source <(nocal completion bash)
# zsh: add to ~/.zshrc, after compinit
source <(nocal completion zsh)
# fish
nocal completion fish > ~/.config/fish/completions/nocal.fish
```

`nocal setup` writes the completion file for your shell for you.

Run it again after you update nocal. The script prints as plain text, even
with `--json` or in a pipe.

## Notes

Notes are read and written as Markdown.

```sh
nocal notes list                          # your notes, one page
nocal notes list --folder <folder-id>     # notes in one folder
nocal notes list --unfiled                # notes in no folder
nocal notes list --query standup          # search titles and bodies
nocal notes list --include-trash          # also notes in the trash
nocal notes list --limit 20               # one page of 20
nocal notes list --cursor <next>          # the next page (pass the last page's "next")

nocal notes get <id>                      # Markdown on a terminal
nocal notes get <id> --json               # the note with content_markdown
nocal notes get d:2026-10-09              # the daily note for a day
nocal notes get w:2026-10-05              # the weekly note for a week

nocal notes create --title "Plan" --file plan.md
echo "# Plan" | nocal notes create --title "Plan" --folder <folder-id> --file -

nocal notes edit <id> --file plan.md --expected-last-modified <last_modified_date>
                                          # replace the body (see "Safe edits")
nocal notes edit <id> --title "New title" # rename
nocal notes edit d:2026-12-02 --create --file today.md
                                          # create the daily note if missing, then write it

nocal notes pin <id> [<id>...]            # pin, after the pins you have
nocal notes unpin <id> [<id>...]          # unpin; the rest keep their order
nocal notes delete <id> --yes             # move a note to the trash
nocal notes trash list                    # notes in the trash
nocal notes trash restore <id> [<id>...]  # move notes out of the trash
nocal notes trash empty --yes             # delete the trash for good

nocal notes export --output notes.zip     # all notes as Markdown in a zip
nocal notes import --file notes.zip       # import a zip from notes export
nocal notes import --file my.enex --format enex --folder <folder-id>
                                          # import an Evernote export into a folder
```

Note ids:

- A note id: 32 hex characters, such as `a1b2c3d4e5f60718293a4b5c6d7e8f90`.
- `d:YYYY-MM-DD`: the daily note for that day.
- `w:YYYY-MM-DD`: the weekly note for the week that starts that day (a
  Monday, Sunday or Saturday, as your week starts).
- `e:<event-ref>`: the meeting note for an event. The ref is the
  `associated_event` value of a meeting note. `nocal events list` cannot give
  you this ref yet. Event output will gain a `note_ref` field when the API
  exposes it.

The CLI looks up a `d:`, `w:` or `e:` id first, then uses the real note id.
It does not create a missing daily, weekly or meeting note, except with
`notes edit --create`. That creates the missing note, then writes to it. A
new note needs no `--expected-last-modified`; an existing one still does
(see "Safe edits"). A meeting note can be created only for an event on your
primary calendar. To start the week's note from a template, run
`nocal week start` (see "Weekly note").

`notes pin` and `notes unpin` read your pins, change them and send the whole
list back. A pin made somewhere else in that moment can be lost. They need
the `folders:read` scope too, to read the pins. The API keeps up to 10 pins.

`notes trash empty` and `notes delete` ask first on a terminal. In a script,
pass `--yes`, or they exit 2 with error code `confirmation_required`.

## Folders

```sh
nocal folders tree                        # your folders, indented, with ids
nocal folders tree --notes                # and the notes in each folder
nocal folders list                        # a flat, paged list with parent_id
nocal folders create --name "Projects" --parent <folder-id>
nocal folders update <id> --name "New name"
nocal folders update <id> --parent <folder-id>   # move it into another folder
nocal folders update <id> --parent null          # move it to the root
nocal folders notes list <id>             # the notes in a folder
nocal folders delete <id> --yes           # move a folder and its contents to the trash
nocal folders delete <id> --contents-action unassign --yes   # keep its notes
nocal folders trash list
nocal folders restore <id>
```

All folder commands but `folders tree` come from the API schema (see
"Generated commands"). `folders tree` reads the nested tree;
`folders list` always reads the flat list, one page at a time.
`--parent null` sends JSON null, which puts the folder at the root.

`--file -` reads the body from stdin. The CLI never reads stdin unless you
pass `--file -`. `notes create` without `--file` makes an empty note.

`notes get` needs an API with Markdown support. If the API does not send
`content_markdown`, the CLI exits 4 and says so. It never shows a missing
body as an empty note.

### Safe edits

`nocal notes edit --file` replaces the whole body. With
`--expected-last-modified`, it never overwrites a change you have not seen:

1. Read the note with `nocal notes get <id> --json` and keep its
   `last_modified_date`.
2. Pass that value with `--expected-last-modified`. The CLI sends it with the
   new body as `expected_last_modified`.
3. The API refuses the write if the note changed since then. The CLI then
   exits 6 with error code `conflict`. The error has `current_last_modified`.
   The CLI does not retry.

`--file` needs `--expected-last-modified` or `--force`. Without either, the
CLI exits 2 and sends nothing.

`--force` writes without that check. The CLI reads the note just before the
write and uses its current `last_modified_date`. **`--force` can overwrite
changes made since you read the note.** Use it only when you do not care
about those changes. `--force` and `--expected-last-modified` do not combine.

A read, change and write back:

```sh
note=$(nocal notes get <id> --json)
echo "$note" | jq -r .content_markdown > note.md
# ... change note.md ...
nocal notes edit <id> --file note.md \
  --expected-last-modified "$(echo "$note" | jq -r .last_modified_date)"
```

Pass `last_modified_date` back exactly as the CLI printed it. The API
compares it to the microsecond, so do not parse it and format it again.

## Weekly note

`nocal week start` creates your weekly note for a week. It does what the
nocal app offers on an empty weekly note: start blank or copy last week.

```sh
nocal week start                          # this week's note, blank
nocal week start --copy-previous          # copy your last weekly note
nocal week start --week 2026-10-14        # the week that has that day
```

- The week follows your week start setting. Without `--week`, it is the week
  of today in your nocal time zone. `--week` takes any day of the week as
  `YYYY-MM-DD`, from 1900-01-01 to 9998-12-31. Other values exit 2 and send
  nothing.
- `--copy-previous` copies your nearest earlier weekly note that has text.
  Every copied task, done or not, gets a new id and keeps its link to the
  task it came from (the same `lineage_id`).
- There is no "generate" option. The CLI never runs a model.
- If the week's note exists but is empty (for example, `nocal tasks add`
  made it), the command uses it and prints `"created":false`. A blank start
  leaves it as it is; `--copy-previous` fills it.
- **The command never overwrites text.** If the week's note already has
  text, it exits 6 with error code `weekly_note_exists`. The error has the
  note's id as `note_id`; read it with `nocal notes get <note_id>`. For the
  same reason, a retry after a timeout is safe. After a timeout (exit 5) and
  a retry, exit 6 `weekly_note_exists` can mean the first call worked. Read
  the note with `nocal notes get <note_id>` before you decide that nothing
  was copied.
- For these errors, nothing was stored. Each exits 4:
  - No earlier weekly note with text to copy (`status` 404, `details` code
    `no_previous_week`). Run it without `--copy-previous` for a blank note.
  - The week's empty note was deleted during the call (`status` 404,
    `details` code `note_not_found`). Run it again.
  - nocal cannot copy the previous note: it cannot be converted, or the copy
    is too large (`status` 400, `details` code `ydoc_sync_failed` or
    `note_too_large`). Running it again will not help.
  - nocal could not reach its note service (`status` 503, `details` code
    `ydoc_sync_failed`). Try again later.
- An API without the weekly note endpoint answers 405. The command exits 4
  and says it needs nocal API 4.0.0 or later.

## Tasks

A task is a checkbox item inside a note. The API reads tasks from note
content.

```sh
nocal tasks list                             # your open tasks, newest change first
nocal tasks list --limit 10                  # at most 10
nocal tasks list --folder <folder-id>        # tasks in one folder (space) and its subfolders
nocal tasks add Call the dentist             # add to this week's weekly note
nocal tasks add --note <note-id> "Send the deck"
nocal tasks done <uuid>                      # check it off
nocal tasks undo <uuid>                      # mark it not done
```

- `tasks list` lists only open (not completed) tasks. The API lists at most
  50 and has no next page, so `next` is always `null`. The CLI asks for 50
  unless you pass `--limit` (1 to 50). `truncated` is `true` when the API
  sent as many tasks as asked for, so there may be more.
- `tasks add` joins its words with spaces. Line breaks and runs of spaces
  become one space, and the text can be up to 2000 characters after that.
  Blank or longer text exits 2 and sends nothing. Put `--` before text that
  starts with `-`.
- Without `--note`, the task goes to the end of your weekly note for this
  week. The API creates that note if it is missing. `--note` takes a note id
  or a `d:`, `w:` or `e:` id (see "Notes"). That note must already exist:
  only the default weekly note is created.
- When this week's note does not exist, `tasks add` creates a blank one. To
  start from last week's note instead, run `nocal week start --copy-previous`
  first.
- **`tasks add` is not idempotent.** Each call adds a task, and the CLI never
  retries. After a timeout or a network error, run `nocal tasks list` before
  you add the task again.
- If the note keeps changing while the task is added, `tasks add` exits 6
  with error code `conflict`. Nothing was stored. List the tasks, then add it
  again. A 503 with error code `ydoc_sync_failed` means the API could not
  reach its note service. Nothing was stored; try again later. Any other 5xx
  exits 4 and the task may have been added: list the tasks first.
- `tasks done` takes the task's `uuid` from `tasks list` or `tasks add`.
  `tasks undo` takes it from `tasks done` or `tasks add` output, because
  `tasks list` shows open tasks only. An unknown task exits 4 with `status`
  404.
- `tasks add`, `done` and `undo` push the new note content to open editors.
  Text typed in that note in the last few seconds can be lost.
- `tasks done` and `tasks undo` change the task in its note. If the task
  already has the new state, the note does not change and open editors get
  no push, so a retry is safe.
- For these `tasks done` and `tasks undo` errors, nothing was stored:
  - The note changed during the call: exit 6, error code `conflict`. Run the
    command again.
  - The task is no longer in its note (`status` 409, `details` code
    `task_not_in_note`): exit 4. Run `nocal tasks list` again.
  - nocal could not update the note (`status` 503, `details` code
    `ydoc_sync_failed`): exit 4. Try again later.
  - nocal cannot update this note: it cannot be converted or is too large
    (`status` 400, `details` code `ydoc_sync_failed` or `note_too_large`):
    exit 4. Running it again will not help.
  - The task or its note was removed during the call (`status` 404,
    `details` code `task_not_found` or `note_not_found`): exit 4.
- For other `tasks done` and `tasks undo` errors, the task may or may not
  have changed. The toggle sets a value, so running it again is safe.
- `tasks done` and `tasks undo` need nocal API 4.0.0 or later. Older
  versions can report success while the note was not updated.

## Events and calendars

Events and calendars are read only.

```sh
nocal events list --from 2026-10-09 --to 2026-10-09          # one day
nocal events list --from 2026-10-05 --to 2026-10-11 --calendar <calendar-id>
nocal events list --from 2026-10-09T13:00:00Z --to 2026-10-09T18:00:00Z
nocal events list --from 2026-10-05 --to 2026-10-11 --view external
nocal events list --view unanswered         # invites you have not answered
nocal events get <event-id>                 # events on your primary calendar only
nocal events get --many <event-id> <event-id>   # several at once, from any calendar
nocal calendars list
nocal calendars get [<calendar-id>]         # default: your primary calendar
```

- `events list` reads one calendar: your primary calendar unless you pass
  `--calendar` with an id from `nocal calendars list`.
- To get fewer events, narrow `--from` and `--to` instead of paging with a
  small `--limit`.
- `events get` reads events on your primary calendar. Ids from
  `events list --calendar <other>` are not supported yet.
- A recurring event is listed once per occurrence, sorted by start time.
  Each occurrence has its own `id`.
- Events you declined are not listed. Cancelled events are listed only with
  `--include-cancelled`.
- `--view` lists one kind of event: `one-on-ones`, `recurring`, `internal`,
  `external`, `notable` or `unanswered`. Each event then has a
  `view_details` object with what that view adds, such as the `reasons` a
  meeting is notable. `--from` and `--to` are optional with
  `--view unanswered` (default: from now on), and not allowed with
  `--view recurring`.
- `--no-expand` lists events as nocal stores them: a recurring series is one
  row.
  `--view one-on-ones`, `recurring` and `external` also list a series once.
- `events get --many` reads one id or more in one request, from any of your
  calendars, and prints `{"items":[{"id","found","event"}],"next":null}`,
  even for one id. An unknown id has `"found": false`; the command still
  exits 0. Without `--many`, more than one id is a usage error (exit 2), so
  the output shape depends on the flag, never on how many ids you pass.

## Agent brief and runs

```sh
nocal brief today            # today's morning brief and evening close
nocal runs list              # your agent runs, newest first
nocal runs get <run-id>
nocal runs cancel <run-id>   # ask a running run to stop
nocal agent-context get      # the agent's standing instructions and your working hours
```

The CLI never runs nocal's cloud AI. `nocal ask` (below) runs nocal's
agent through your own Claude Code, Codex or Gemini CLI instead. `runs
list`, `get` and `cancel` and `agent-context get` are generated commands
(see below).

Time zones for `--from` and `--to`:

- A date (`2026-10-09`) is that whole day in your local time zone: the `TZ`
  environment variable, else the system's. `--to` with a date includes that
  day.
- A date and time with an offset (`2026-10-09T09:00:00Z`,
  `2026-10-09T09:00-04:00`) is that exact time.
- A date and time without an offset is local time.

Event times in the output are the API's ISO 8601 strings, unchanged.

## Ask nocal's agent with your own AI

```sh
nocal ask "What's on my calendar tomorrow?"
nocal ask --continue "And on Friday?"                   # follow up the last conversation
nocal ask --conversation <conversation-id> "Who is Sam?" # follow up one conversation
nocal agent engines                                      # which engines are ready, and their models
nocal agent test                                         # check an engine runs headless
nocal conversations list                                 # your recent conversations
nocal conversations get <conversation-id>                # one conversation, question and answer
```

`nocal ask` runs nocal's agent through an engine on this computer: Claude
Code, Codex or Gemini CLI, run headless with your own login and setup for
it. The model runs in that engine. nocal's tools come through nocal's MCP
server, with a token that works for this one run. Your nocal login is not
passed to it. The nocal CLI never calls nocal's cloud AI.

The engine has your own tools, MCP servers and instruction files, and works
in your home folder. Shell commands, file edits, web requests and other MCP
servers' tools ask first: at a terminal, `nocal ask` shows the request on
stderr and waits for `y`. When the request offers a rule, `a` (always)
allows it and the same kind of request for the rest of the run. Without a
terminal, it denies the request and prints a note.

1. The CLI picks a ready engine: `--engine claude`, `codex` or `gemini`,
   or by default the first ready one in that order. Pick the model with
   `--model <name>`, such as `sonnet`; `nocal agent engines` lists each
   engine's model names. Leave it out for the engine's own default.
2. It asks the API to start the run (`POST /agent/runs/local/`). It checks
   the answer as the companion checks a start request: the MCP URL must be
   the API's own `/mcp`, the run token must look like one, and the time
   budget must be from 1 to 1800 seconds. If a check fails, nothing runs,
   the run is reported failed, and it exits 4.
3. It runs the engine with the prompts the API sends. The answer goes to
   stdout as it arrives. At a terminal, a progress line goes to stderr. At
   the end, the conversation id goes to stderr.
4. The answer is saved to your run history, as for the app's runs. A text
   that can't be saved at once goes with the next report; if some are still
   not saved at the end, the CLI warns that the saved answer may be
   incomplete.

Follow-ups: `--continue` follows up your newest ask; `--conversation <id>`
follows up a conversation from `nocal conversations list`. The API puts the
earlier turns into the prompt, so any engine can continue any
conversation, including one you started in the nocal app. The follow-up
runs on this computer. If the API does not take the follow-up (an older
API), the CLI warns on stderr that the earlier turns were not included.

`--json` prints one object when the run ends:
`{"run_id","conversation_id","previous_run_id","executor","model","status","answer"}`.
`executor` is `claude_code`, `codex` or `gemini_cli`. A failed run prints an
error instead (see the error codes); the error has `run_id` and
`conversation_id`.

`nocal agent test` runs an engine exactly as an ask does, with one tiny
prompt and no nocal server (its MCP URL points to a closed local port). It
costs one small model call. With `--json` it prints
`{"executor","name","ok","seconds","answer","error","error_code"}`, also
when the test fails; a failed test exits 1.

`nocal conversations list` groups your recent asks by conversation: the
asks from `nocal ask` and the ones you made in the nocal app (`executor`
is `cloud`). Each page reads up to 200 runs. A conversation shows once,
on the page of its newest turn. `nocal conversations get` reads up to 200
turns.

Notes:

- Ctrl-C, closing the terminal, or closing stdout's reader (such as
  `| head -1`) stops the engine and marks the run cancelled. A second
  Ctrl-C while the last report goes out stops waiting for it. The CLI waits
  at most 12 seconds for the last reports.
- `nocal ask` needs the `agent:run` scope. A login saved before the API
  added it gets `insufficient_scope`: run `nocal login` once.
- A person or a coding agent, such as Claude Code, may run `nocal ask`. A
  nocal agent run may not: inside one (`NOCAL_AGENT_RUN` or
  `NOCAL_RUN_TOKEN` is set), it exits 2 with `agent_not_allowed`.
- Each run gets its own private folder in `ask-runs` under the config
  folder, deleted when the run ends. If nocal was killed, the next
  `nocal ask` or `nocal agent test` removes the folders of runs whose
  nocal process is gone. It leaves runs from other terminals alone.

## Working on and your team

In nocal, each person has a Working on card: a short summary and a few
threads of work. Teammates can see it when its owner shares it.

```sh
nocal working-on get                      # your own card
nocal working-on update "Ship the CLI team command" --summary "Tests pass, PR in review"
nocal working-on update "Ship the CLI team command" --status waiting --link https://github.com/nocalapp/nocal-cli/pull/14
nocal working-on update --thread <thread-id> --status done
nocal team list                           # teammates' shared cards
nocal team list --org <organization-id>   # another organization than your active one
```

`working-on update` reports work on one thread:

1. With `--thread` and one of your thread ids (an `id` from
   `working-on get`, or the `thread_id` an earlier update printed), it
   updates that thread. A title then renames the thread, unless you renamed
   it yourself in the nocal app.
2. Else it updates your thread with the same title that is not done (case
   and spaces do not matter). This also happens when `--thread` is not one
   of your ids and you pass a title.
3. Else it creates a new thread. With `--thread`, no title and an id that is
   not yours, the API refuses the update with `thread_not_found` (exit 4).

`--status` is `active`, `waiting` or `done`. `--summary` is one line, at most
280 characters. The title is at most 120 characters.

`--link` takes an `https://` link; repeat it for at most 5. The CLI refuses
(exit 2, nothing sent) a link that is not a URL, is not HTTPS, has a user
name or password, has spaces or characters that are not ASCII, or is longer
than 2048 characters. Send punycode hosts and percent-encoded paths. These
are the API's rules: the API would drop such a link without saying so.

An update that succeeds may change less than you sent:

- Fields you edited yourself in the nocal app win. The API skips them.
- A thread you removed from the card stays removed, even when a title
  matches it.

To confirm a change, such as `--status done`, check `nocal working-on get`.

The API shows the update as coming from "nocal CLI" (the name of the CLI's
OAuth app); the CLI sends no source field.

`nocal working-on update` never changes your card's summary text
(`narrative`) or whether your team can see it (`team_visible`). Set those in
the nocal app. A later `nocal working-on set` command will set them, but only
when you run it on purpose.

`team list` shows only teammates who share their card, you included. A
teammate's card shows active and waiting threads and threads done in the last
3 days, never a thread they hid from the team. If your own card is not
listed, it is not shared (`team_visible` is false); share it in the nocal
app.

Without `--org`, `team list` reads your active organization. If you have no
active organization and are in more than one, the command exits 4 with error
code `organization_required`. `error.details.choices` lists the
organizations; pass one `id` with `--org`.

## Examples

```sh
# Who am I? (JSON when piped)
nocal whoami | jq .user.login_email

# Raw API requests
nocal api GET /me/
nocal api GET /notes/search/ -F q=standup -F per_page=5
nocal api POST /notes/ -f title="Plan" -f content="# Plan"
echo '{"title":"Plan"}' | nocal api POST /notes/ --input -

# Follow a pagination link from a response
nocal api GET "https://api.nocal.app/notes/?page=2"

# Every page, one JSON line each
nocal api GET /notes/ --paginate -F per_page=100 | jq -c '.results[]'

# A file download, and the response status and headers
nocal api GET /notes/export/ --output notes.zip
nocal api GET /me/ -i -H "Accept-Language: de"
```

### `nocal api` fields

- `-F key=value` sends a typed value: `true`, `false`, `null` and integers
  become JSON values. Anything else is a string.
- `-f key=value` always sends a string.
- `key[]=value` builds an array. Repeat it for more items.
- For `GET`, fields go to the query string. For other methods, they become a
  JSON body.
- `--input file` (or `--input -` for stdin) sends the file as the body. Fields
  then go to the query string.
- `-H "Name: value"` adds a request header. Repeat it for more. It cannot set
  `Authorization` or `Host` (exit 2).
- `--paginate` (GET only) follows the `next` URL in each page body and
  prints each page body on its own line (NDJSON), like `gh api --paginate`.
  It takes only the query from `next`, so the token stays on your API URL.
- `-i, --include` prints the HTTP status and the response headers to stderr.
- `--output <file>` writes a successful body to the file and prints
  `{"path","bytes"}`. `--output -` writes the body to stdout as is.

The response body goes to stdout, even for an error status.

`nocal api` never approves or rejects agent proposals. It refuses any
request to `/agent/proposals/{id}/approve-all/`,
`/agent/proposals/{id}/items/{item_id}/approve/`,
`/agent/proposals/{id}/items/{item_id}/reject/` or the MCP endpoint `/mcp`
(its `proposal_decide` tool can approve; the CLI is not an MCP client). It
refuses them for any method and sends nothing. It also refuses other
spellings of these paths: percent-encoded, mixed case, with extra slashes,
`.` or `..` segments, a query string, or a full URL. It exits 2 with error
code `approve_requires_nocal`. Approve or reject proposals in nocal.

## Needs you and proposals

"Needs you" is the list of things that wait for the person: invites to
answer, overlapping events, agent proposals to review, tasks that rolled
over, notes with new AI content, and organization invites.

```sh
nocal needs-you list                         # everything, most urgent first
nocal needs-you list --kind rsvp --kind conflict
nocal needs-you dismiss <key>                # hide it until its source changes
nocal needs-you dismiss <key> --until 2026-10-12

nocal proposals list                         # proposals that wait for review
nocal proposals list --status all            # also resolved ones
nocal proposals get <id>                     # one proposal and its changes
```

- `--kind` takes `rsvp`, `held`, `conflict`, `proposal`, `task`, `ai` or
  `org_invite`. Repeat it for more kinds.
- `counts` is the server's count, passed through. It covers the whole feed,
  even with `--kind` or when the CLI drops items (see below).
- `dismiss` only hides an item. It does not answer an invite or decide a
  proposal. Without `--until`, the item comes back when its source changes.
  `--until` takes a date (the start of that local day) or an ISO 8601 date
  and time. It must be in the future: a past time exits 2 and sends nothing.
  To hide an item through today, pass tomorrow's date.
- `proposals list` shows the 50 newest proposals. The API has no next page.
  `truncated` is `true` when the API returned all 50, so older ones may be
  missing.
- Each proposal has `review_url`, the link that opens it in nocal. **Only the
  person approves or rejects a proposal, in nocal.** The CLI has no command
  to approve or reject, and `nocal api` refuses those routes (see above).
- An organization invite is accepted in the nocal app only. The CLI never
  shows the accept token.
- With `nocal login` (OAuth), the API sends the agent view of the feed and
  filters it. With an app token, or a nocal API older than 4.0.0,
  the API sends the full first-party feed. The CLI then drops rsvp and held
  invites flagged as high-risk spam and removes inviter emails (from
  `invited_by` and the subtitle). It cannot check the events inside
  `conflicts` or a conflict pair. Use `nocal login` to get the filtered
  agent feed.

## Use with coding agents

This repo ships an [Agent Skill](https://agentskills.io) in
[`skills/nocal`](skills/nocal/SKILL.md). It tells a coding agent how to use
`nocal`: check the login, read and edit notes safely, page through lists,
read events, and handle exit codes.

`nocal setup` installs it for Claude Code in `~/.claude/skills/nocal`. It is
built into nocal, so it matches the version you run. Run `nocal setup` again
after an update to refresh it.

To use the repo's copy instead, symlink the folder into your skills folder
(setup leaves a linked folder alone):

```sh
mkdir -p ~/.claude/skills
ln -s "$PWD/skills/nocal" ~/.claude/skills/nocal   # run from the repo root
```

For another agent that reads Agent Skills, put `skills/nocal` in that agent's
skills folder. The agent also needs `nocal` on its `PATH` and a login (run
`nocal login` yourself first).

## Generated commands

Most of the API has commands too. They come from the API schema, one
command per operation, and join the commands above: for example
`nocal folders list`, `nocal notes trash list` and `nocal runs get <id>`.
[skills/nocal/generated.md](skills/nocal/generated.md) lists them all.

- `--help` shows each command's flags, the API call it makes and the scope
  it needs.
- Path ids are arguments. Query parameters and body fields are flags. Send
  lists and objects with `-F key[]=value`, or a JSON body with
  `--input <file>` (`-` for stdin). Flags go on top of `--input`.
- An optional yes/no field is a switch: `--is-space` sends `true`,
  `--no-is-space` sends `false`, and leaving both out sends nothing, so an
  update keeps the value. A required yes/no field takes `true` or `false`.
- A field that takes JSON null takes the value `null`, such as
  `--parent null`.
- An id field's flag drops the `_id`: `parent_id` is `--parent`,
  `calendar_id` is `--calendar`, `template_id` is `--template`.
- `--json` prints the API's object as is. A paged list prints
  `{"items":[...],"next":<cursor or null>,"count":<total>}`; a list without
  pages prints `{"items":[...],"next":null}`. An empty response prints
  `{"ok":true}` plus the ids from the path. Any other value prints
  `{"value":...}`.
- A command that downloads a file needs `--output <file>` (`-` for stdout)
  and prints `{"path","bytes"}`. It writes to a temp file next to it and
  renames it when the download is complete. A command that uploads one takes
  the file's path. Uploads and downloads wait up to 10 minutes, or
  `NOCAL_TIMEOUT` seconds when that is longer.
- Some names are reserved for commands the API does not open to the CLI
  yet, such as `nocal templates list`. They exit 2 with error code
  `not_available_yet`; the message says why, and what to use instead.
- A command that deletes data asks first on a terminal. In a script, pass
  `--yes`, or it exits 2 with error code `confirmation_required`. Answering
  no exits 1 with `cancelled`.

The output of a generated command follows the API. When the API adds a
field, the command prints it too.

## Local agent for the web app

The nocal web app can run nocal's agent through Claude Code, Codex or Gemini
CLI on your own computer. The model runs in that tool, with your own account
for it; nocal's cloud AI is not used. A browser cannot start programs, so
`nocal agent` runs a small companion server on `127.0.0.1` that the web app
talks to. It needs nocal API 4.2.0 or later.

Set it up once (`nocal setup` offers it too):

```sh
nocal agent install
```

This makes the companion start at login and keeps it running (see "Always
on" below). Then it opens nocal in your browser to pair it. In nocal,
Settings, Agent engine shows "Connected". Check it any time:

```sh
nocal agent status
```

`install` passes `--profile` and `--api-url` on to the service, so the
companion uses the same profile's settings (such as its `api_url`). There is
one service: a second `install` replaces the first. `install` refuses to run
from npx, pnpm dlx, yarn dlx or bunx, because that cache can be deleted.

### Always on

| System | What `install` sets up | Log |
| --- | --- | --- |
| macOS | A LaunchAgent, `~/Library/LaunchAgents/app.nocal.agent.plist`. It starts at login (`RunAtLoad`), and launchd starts it again if it fails (`KeepAlive` with `SuccessfulExit` false). | `~/Library/Logs/nocal-agent.log` |
| Linux | A systemd user service, `~/.config/systemd/user/nocal-agent.service` (`$XDG_CONFIG_HOME` if set). It starts when you log in (`WantedBy=default.target`), and systemd starts it again if it fails (`Restart=on-failure`), at most 5 times in 5 minutes (`StartLimitBurst`, `StartLimitIntervalSec`). `install` runs `systemctl --user daemon-reload` and `systemctl --user enable --now nocal-agent.service`. | `~/.local/state/nocal/nocal-agent.log` (`$XDG_STATE_HOME` if set) |
| Windows | A Scheduled Task for your account only, named `nocal agent`, with your normal rights (no admin). It starts at logon and runs `%LOCALAPPDATA%\nocal\nocal-agent.vbs` with `wscript.exe`, so no window shows. The script starts the companion again 10 seconds after it fails. `install` creates the task with `schtasks /Create /XML` and starts it at once. | `%LOCALAPPDATA%\nocal\nocal-agent.log` |

Notes:

- Before `install` registers anything, it checks the port. When another
  program holds it, or `nocal agent serve` runs in a terminal, it fails with
  `port_in_use` and registers nothing. When the service fails to start, or
  something else takes the port as it starts, `install` removes what it
  registered. After it starts the service, `install` waits up to 10
  seconds for the companion to answer. `running` is false when it does not;
  then check the log.
- The service runs `nocal agent serve --service`. That hidden flag means: when
  a nocal companion already answers on the port, exit with success, so the
  service manager does not start it again and again.
- On a system with no service (not macOS, Linux or Windows), `install` fails
  with `install_failed`. Run `nocal agent serve` instead.
- Linux needs a systemd user session. In a container or WSL1 there is none:
  `install` fails with `install_failed`. Run `nocal agent serve` instead and
  keep that terminal open.
- On Linux the service runs while you are logged in. To keep it on when you
  are logged out (a server, say), run `loginctl enable-linger` once
  yourself. `install` does not.
- The service runs the `nocal` it was installed from. The one-file binary
  from the install script stays at the same path. For an npm install, the
  service runs the program in npm's platform package
  (`.../node_modules/@nocal/cli/node_modules/@nocal/cli-<os>-<cpu>/bin/nocal`),
  not Node.js: `npm install -g @nocal/cli@latest` puts the new program at
  the same path, and `nocal update` restarts the service. When that folder
  is in a Node.js version manager's folder (nvm, fnm, Volta, asdf or
  mise), `install` warns you and gives the install script's command (the
  PowerShell one on Windows): removing that Node version can stop the
  service from starting. Install the binary, or run `nocal agent install`
  again after you switch.
- A companion that an earlier npm install of nocal set up (the TypeScript
  build, 0.3.0 and before) runs `node .../@nocal/cli/dist/index.js`. That
  file is still in the package and starts the new program, so the
  companion keeps working after an npm update, and `nocal update` restarts
  it. Run `nocal agent install` once to have it run the program directly.
- A nocal from pnpm (`pnpm add -g @nocal/cli`) can't set up the
  companion: pnpm keeps the program at a path with the version in it, so
  the path changes with each update. `install` fails with
  `install_failed` and says to install nocal with npm or the install
  script.
- On Windows, the companion never starts a CLI through a shell
  (`cmd.exe` or PowerShell), because a shell would read the prompts as
  commands. It prefers a real `.exe` on your Path (such as the one the
  native Claude Code installer puts in `~\.local\bin`). For an npm install
  it reads the `.cmd` or `.ps1` shim to find the JavaScript file it
  launches, and starts `node` with that file directly: the `node.exe` next
  to the shim, the Node.js the companion runs on, or `node.exe` on your
  Path. If it can't find that file, or no `node.exe`, the CLI shows as
  installed but not runnable, with the reason.
- `nocal agent uninstall` stops the service and removes its files. Run it
  before you remove nocal.

| Command | What it does |
| --- | --- |
| `nocal agent install` | Keep the companion always on (a LaunchAgent on macOS, a systemd user service on Linux, a Scheduled Task on Windows) and pair the web app. On other systems it fails with `install_failed`: use `serve`. An AI agent may not run it. |
| `nocal agent uninstall` | Stop the companion, remove its service and unpair every browser. `--keep-pairing` keeps the pairings. An AI agent may not run it. |
| `nocal agent status` | Show whether the companion starts at login, whether it answers on its port, and how many browsers are paired. When it is registered but does not answer, it prints the log file. `--port` checks another port; by default it reads the installed port. |
| `nocal agent serve` | Run the companion in this terminal until Ctrl-C. On the first start it opens the pair link. |
| `nocal agent pair` | Make a new one-time pair link, for example for another browser. It opens the link only when this nocal's companion answers on the port. When another program has the port, it fails with `port_in_use`; when nothing answers, it prints the link and says to start the companion. |
| `nocal agent unpair` | Unpair every browser and drop any open pair code. |
| `nocal agent engines` | List the engines `nocal ask` can use (Claude Code, Codex, Gemini CLI): installed, logged in, ready, and their models. `--engine` lists one. |
| `nocal agent test` | Check that an engine runs headless with one tiny prompt. It never calls nocal. `--engine` and `--model` pick the engine and model. |

Flags for `install`, `serve` and `pair`:

| Flag | What it does |
| --- | --- |
| `--port <port>` | The companion's port. Default: 47821. |
| `--app-url <url>` | The web app to pair with, and allow. Default: `https://go.nocal.app`. For a web app on your own machine, pass its URL. |
| `--allow-origin <origin>` | Another web origin that may use the companion (`install` and `serve`; repeatable). |
| `--no-open` | Print the pair link instead of opening the browser. |

How it stays safe:

- The server listens on `127.0.0.1` only, and checks the `Host` header.
- It answers only pages from the nocal web app (`https://go.nocal.app`,
  plus `--app-url` and `--allow-origin`). The local dev server is not
  allowed unless you pass it. Other sites get a 403 with no CORS headers.
- A page must also be paired. The pair link carries a one-time code in the
  URL fragment, which no server sees:
  `#nocal-agent-pair=<A>.<B>&nocal-agent-port=<port>`. A and B are each 16
  random bytes in base64url (22 characters). The code expires after 10
  minutes and dies after 5 wrong guesses. Only SHA-256 hashes of A, B and
  tokens are saved, in `agent-companion.json` in the config directory
  (mode 0600). `nocal agent unpair` unpairs every browser.
- The page checks the companion before it sends the code. It sends a random
  nonce to `GET /v1/status?pairNonce=`. The companion answers with
  `pairProofs`: for each open code, an HMAC-SHA256 of the nonce keyed by the
  SHA-256 hex of B. The page sends `POST /v1/pair {"code": A}` only when its
  own HMAC is in that list. So a program that took the port first never
  sees A, and B never leaves the page. The companion trades A for a token
  tied to the page's origin. `nocal agent install`, `pair` and `setup` make
  the same check before they open the link or say the companion runs.
- Two more ways to pair skip the link (`GET /v1/status` lists the ways in
  `pair_methods`: `link`, `account`, and `prompt` where this computer can
  show one):
  - Account pairing (`POST /v1/pair/account {"code"}`): a page signed in
    to nocal gets a one-time code from the nocal API. The companion makes a
    new token and redeems the code at the API with the CLI's own login
    (`nocal login` or `NOCAL_TOKEN`), sending only the token's SHA-256. The
    API answers with the origin of the page that made the code. The
    companion pairs only when that is the page's own origin, and only when
    the same nocal user made the code. The page then checks with the API
    that the token's SHA-256 matches, so a program that took the port gets
    no trust. The API call gets 15 seconds in all, so the page always gets
    an answer. Errors: `not_logged_in` (409), `account_mismatch` (403),
    `invalid_pair_code` (400), `api_unreachable` (502).
  - The Allow prompt (`POST /v1/pair/prompt {}`): the companion shows a
    native prompt on this computer, "Allow <origin> to run Claude Code,
    Codex and Gemini CLI on this computer through nocal?", with Don't Allow
    as the default. macOS uses `osascript`, Linux `zenity` or `kdialog`,
    and Windows a PowerShell message box (Yes and No). The page's origin is
    passed as an argument, never put into script text. No answer in 60
    seconds counts as Don't Allow. One prompt at a time (`prompt_busy`,
    409). After Don't Allow, that page can't ask again for 30 seconds
    (`prompt_cooldown`, 429). Don't Allow is `prompt_denied` (403). With no
    way to show a prompt, it answers `prompt_unavailable` (501).
  - The log says how each page paired: `paired <origin> (link)`,
    `(account)` or `(prompt)`. It never shows a code or a token.
- The code is also on the command line of the browser that `install` or
  `pair` opens. On a Linux host that other people use, they can read it in
  `/proc`, and that includes B. Use `--no-open` and paste the link
  yourself on such a host.
- Before the web app sends its token or a run, it checks that the program
  on the port is the companion it paired with: it sends a random nonce to
  `GET /v1/status?nonce=`, and the companion answers with an HMAC keyed by
  the token's hash. A program that took the port while the companion was
  down cannot answer.
- The web app sends only the run's token, nocal's MCP URL, the prompts and
  a model name. The companion fixes every CLI flag itself. The MCP URL must
  be the `/mcp` of nocal's API or of `--api-url`; a local MCP URL works only
  when the API URL is local.
- Each run uses your own setup for that CLI: its built-in tools, your MCP
  servers, instruction files (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`),
  settings, plugins and extensions. Its own session is not saved (your
  other sessions can still be read). It works in your home folder. nocal's prompt is added after the CLI's own prompt, and
  nocal's MCP server is added with the run's token. The run's own files go
  in a private folder (`agent-runs` in the config directory, mode 0700),
  deleted when the run ends.
- A guard is always on, and for these tools it overrides your own allow
  lists, with the exceptions in Known limits below. Shell commands,
  file writes and edits, web fetch and search, and tools on any MCP server
  other than nocal's ask first. Reads, todo and plan tools, subagents and
  nocal's tools run without asking. So does a shell command that only
  reads (for example `tail -n 400 log.txt | grep error`, `git status` or
  `ls -la`): only known read-only programs, joined by `|`, `&&`, `||` or
  `;`, with no flag or redirect that writes a file or runs a program. See
  "Read-only commands" in `crates/nocal-harness/CONTRACT.md`. Each ask streams to the page as a
  `permission` event, and the app shows Allow and Deny. The run waits for
  the answer. Stop, the end of the time budget, or the page going away
  denies every open ask.
  - Claude Code: `--permission-mode default`, a `PreToolUse` hook that
    answers "ask" for every tool that is not safe, and the asks over stdin
    (`--permission-prompt-tool stdio`). nocal's prompt goes in
    `--append-system-prompt-file`.
  - Codex: `codex app-server` with `approval_policy="on-request"`, a
    read-only sandbox, and every MCP server but nocal's set to ask. Web
    search is off. nocal's prompt goes in `developerInstructions`. The run
    token goes in the `NOCAL_RUN_TOKEN` env var, not the command line, and
    shell commands do not get it.
  - Gemini CLI: `gemini --acp` with an admin policy for the run that asks
    for every tool but the safe ones and nocal's. The admin policy wins
    over your own policies.
- Each run sets `NOCAL_AGENT=1`, so a `nocal` command inside the run counts
  as an AI agent's: it gets no update notice and cannot run `nocal update`
  or `nocal setup --yes`. It also sets `NOCAL_AGENT_RUN=1`, so `nocal ask`
  inside the run refuses to start a run inside a run. The run does not get
  `NOCAL_TOKEN`.
- To answer an ask, the page sends
  `POST /v1/runs/<runId>/permissions/<id>` with `{"allow": true}` or
  `{"allow": false}`. The companion answers 204, or 404 `no_request` when
  the run has no open ask with that id. The event is
  `{"type":"permission","id","tool","title","detail"}`. See
  `crates/nocal-harness/CONTRACT.md`.
- The answer can carry more (0.7.0): `"scope": "conversation"` also
  allows what the event's `rule` names for the rest of the run, and
  `"message"` with a deny tells the agent what to do instead. Claude Code
  gets the message as the deny reason. Codex gets a plain decline, then
  the message as the turn's next input. Gemini CLI can't take input
  during a turn, so its message is dropped. `nocal ask` takes `a` for an
  ask that has a rule.
- A start request can set `mode` (`ask`, `acceptEdits` or `auto`),
  `allowRules` (the rules the user allowed earlier in the conversation),
  `workDir` (the folder to work in, absolute, a folder you own) and
  `wallSeconds`. In `auto` (Run without asking) almost nothing asks:
  the agent can run any command, so it can also change protected files.
  Only its edit tools still ask for protected files (such as `.git`,
  `.claude`, shell startup files and `CLAUDE.md`) and unknown paths, and
  your own deny rules still apply. `acceptEdits` and the edits rule cover
  only edits inside a project folder (not your home folder), and never
  dot files (other than `.gitignore`-style data files) or hard links. Command rules cover a short list of known commands with plain relative names and no flags, or one exact command. Residual risks: `npm run` and other prefix
  rules run the project's own scripts, and a picked folder's
  `.claude/settings.json` hooks load. The run's `done` event lists the
  rules the user allowed in it.
- The run streams the coding agent's own steps: `textDelta`, `toolStart`,
  `toolEnd` (with the output's tail and, for edits, a unified diff) and
  `todos`. nocal's own tools get no step events.
- `GET /v1/workdirs` lists recent project folders from your Claude Code
  and Codex sessions, for the app's folder picker. It only reads them.
- One run at a time. A run stops at its time budget, on Stop, or when the
  page goes away. The budget clock stops while an ask waits for you; a
  wall cap (`wallSeconds`; without it, the budget itself) still ends the
  run. With `pauseWallWhileWaiting: true` (feature `waitWithoutLimit`)
  the wall cap stops too while an ask waits, so a run waits for you with
  no time limit; `nocal ask` turns it on when the API says it keeps the
  run token alive while the run waits (`waiting_extends_run`). A run that
  does not exit is ended a second after it stops plus the kill grace.

### Known limits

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

The companion's HTTP API is `/v1`, and it only grows: new fields and routes
may be added, but none are renamed or removed, and no meaning changes. The
web app reads `version` from `GET /v1/status` to see what a companion
supports. A change that would break a page goes to `/v2`.

The companion never sees your nocal login. Each run gets a short-lived run
token from the API, which works only for that run's tools and only while it
runs.

## Global flags and environment

| Flag or variable | What it does |
| --- | --- |
| `--version` | Print the version alone, such as `0.1.0`. Scripts may parse it. |
| `--json` | Print JSON. This is the default when stdout is not a terminal. |
| `--api-url <url>` | Use another API, for example `http://localhost:8000`. |
| `--profile <name>` | Use this profile's logins and settings. Default: `default`. |
| `NOCAL_PROFILE` | Same as `--profile`. The flag wins. |
| `NOCAL_API_URL` | Same as `--api-url`. The flag wins. |
| `NOCAL_AUTH_URL` | OAuth server URL for new logins. Default: `https://auth.nocal.app`, or the API URL when you override it. |
| `NOCAL_TOKEN` | OAuth access token for CI, SSH and headless use. Applies to the default API or `NOCAL_API_URL`, not to `--api-url` or a profile `api_url` for another API. |
| `NOCAL_CONFIG_DIR` | Directory for `config.json` and the saved logins. |
| `NOCAL_TIMEOUT` | Seconds to wait for each HTTP request, from 0.001 to 2147483.647. Default: 30. File uploads and downloads wait at least 10 minutes. |
| `NOCAL_NO_UPDATE_CHECK` | Set to `1` to turn off the update notice (`0` keeps it on). |
| `NOCAL_UPDATE_SITE` | Where `nocal update` and the notice get builds. Default: `https://nocal.app`. Plain `http` works only for loopback hosts. |
| `NOCAL_AGENT` | Set it when an AI agent runs nocal. The agent then gets no update notice, and may not run `nocal update` or `nocal setup --yes`. |
| `NOCAL_AGENT_RUN` | nocal sets it in its own agent runs (the companion's and `nocal ask`'s). Do not set it yourself: `nocal ask` and `nocal agent test` refuse to run while it is set. |

A flag wins over its environment variable, the variable wins over the
profile's setting in `config.json`, and that wins over the default. Each
profile and API URL has its own saved login.

When `NOCAL_API_URL` and `NOCAL_TOKEN` are both set, a `config.json` that
cannot be read does not stop a command: its settings fall back to the
defaults.

Two nocal processes can save logins at the same time: each one locks
`credentials.json.lock` while it changes `credentials.json`. A lock older
than 10 seconds is left over from a crash and is taken over.

API and auth URLs must use `https`. Plain `http` works only for `localhost`,
`127.0.0.1` and `[::1]`.

## The JSON contract

Scripts and agents can rely on this:

1. **Output mode.** When stdout is a terminal, commands print text for people.
   Otherwise they print JSON. `--json` forces JSON. A profile's `output`
   setting (`json` or `text`) changes the default; `--json` still wins.
   Scripts that need JSON should pass `--json`.
2. **Results go to stdout. Errors go to stderr.** Notes such as "Opened your
   browser to log in." also go to stderr.
3. **One object per command.** Every curated command prints one top-level
   JSON object, never a bare array or a bare value. That leaves room to add
   fields. The exceptions are `nocal api`, which prints the API's body as
   is, and `nocal completion`, which prints a shell script.
4. **Lists** use `{"items":[...],"next":<cursor or null>}`. Pass `next` back
   with `--cursor` to get the next page. `null` means there are no more
   pages. The cursor is an opaque string: do not build, read or change one.
   Use `--limit` (1 to 100) to set the page size. A cursor keeps the page
   size of its list; a different `--limit` with `--cursor` is a usage error.
5. **Missing values are `null`,** as in the API. For example, `whoami` prints
   `"first_name":null` for an account with no first name.
6. **Errors in JSON mode** are one line on stderr:

   ```json
   {"error":{"code":"auth_required","message":"Not logged in to https://api.nocal.app. Run `nocal login`, or set NOCAL_TOKEN."}}
   ```

   `code` and `message` are always there. `status` is there only when the
   error came from an HTTP response. `details` is there only when the API sent
   an error body; it holds that body as is:

   ```json
   {"error":{"code":"api_error","message":"HTTP 400: title: This field is required.","status":400,"details":{"title":["This field is required."]}}}
   ```

   The error object may gain fields. More error codes may be added.

   | Code | Exit | Meaning |
   | --- | --- | --- |
   | `usage` | 2 | Bad arguments or flags. |
   | `approve_requires_nocal` | 2 | The request targets an agent approve or reject route, or `/mcp`. The CLI never approves or rejects agent proposals; give the user the review link and ask them to decide in nocal. Nothing is sent. The nocal API's MCP server uses the same code for this rule. |
   | `auth_required` | 3 | Not logged in, or the API answered 401. |
   | `auth_failed` | 3 | The login failed. |
   | `auth_expired` | 3 | The saved login expired and could not be refreshed. |
   | `login_timeout` | 3 | The browser login did not finish in time. |
   | `api_error` | 4 | The API answered with another error status. |
   | `insufficient_scope` | 4 | HTTP 403 "Missing required scope", or the agent body `{"error_code":"insufficient_scope","missing_scopes":[...]}`. Run `nocal login` once to pick up newer permissions. If the error comes back after a new login, the CLI cannot do this; use the nocal app. |
   | `not_available_to_apps` | 4 | HTTP 403: the endpoint takes no OAuth tokens at all. Use the nocal app for it. |
   | `organization_required` | 4 | You have no active organization and are in more than one. `details.choices` lists `{"id","name"}`. Pass one id with `--org <id>` (`nocal team list`) or `-f organization_id=<id>` (`nocal api`). |
   | `network_error` | 5 | The CLI could not reach the API or the auth server, or (`nocal update`, `nocal app install`) the download site. |
   | `conflict` | 6 | A write was refused because the data changed since it was read. |
   | `weekly_note_exists` | 6 | `nocal week start`: the week's note already has text, so it was not changed. The error has the note's id as `note_id`. |
   | `confirmation_required` | 2 | A command that deletes or discards data ran without a terminal and without `--yes`. Nothing was sent. |
   | `cancelled` | 1 | You answered no when the command asked. Nothing was sent. |
   | `not_available_yet` | 2 | A reserved command the CLI cannot run yet: the API or the CLI's login does not allow it. `reason` is `no_oauth_scope`, `not_in_cli_cap` or `knox_only`. The message names what to use instead (`nocal api` with a first-party token, or the nocal app). Nothing was sent. |
   | `command_removed` | 2 | A command that was removed. The message names what to use instead. Nothing was sent. |
   | `agent_not_allowed` | 2 | An AI agent ran `nocal update`, `nocal setup --yes`, `nocal agent install` or `nocal agent uninstall`. Only the user runs those. Nothing was changed. Also `nocal ask` or `nocal agent test` inside a nocal agent run (`NOCAL_AGENT_RUN` or `NOCAL_RUN_TOKEN` is set). |
   | `update_failed` | 1 | `nocal update` could not check or put the new nocal in place: no build for this computer, a checksum that does not match, a new build that did not run, a source checkout, or a `nocal` that is a symlink or can't be written. Nothing was changed. |
   | `no_desktop_app` | 2 | `nocal app install` on Linux or another system with no nocal desktop app. Nothing was changed. |
   | `app_install_failed` | 1 | `nocal app install` could not install the desktop app: the feed can't be parsed or names a file outside its folder, the download does not match the feed's size or SHA-512, the app is not nocal's signed build of the feed's version, the app is open, the installer failed, or the folder can't be written. The message says whether anything was changed. When the feed or the download can't be reached or times out, the error is `network_error` (5) instead. |
   | `port_in_use` | 1 | `nocal agent serve`, `install`, `pair` or `setup`: another program has the companion's port, or `nocal agent serve` runs in a terminal. Close it, or pass `--port`. Nothing was registered. |
   | `install_failed` | 1 | `nocal agent install` could not set up the service: launchctl, systemctl or schtasks failed, Linux has no systemd user session, the system has no service nocal knows, or nocal runs from the npx cache. What it registered was removed. The message says what to do. |
   | `harness_missing` | 1 | `nocal ask`: the coding-agent CLI is not installed, or nocal can't start it. The message names the fix. |
   | `harness_not_logged_in` | 1 | `nocal ask`: the coding-agent CLI is not logged in. The message names the fix, such as `claude auth login`. |
   | `harness_failed` | 1 | `nocal ask`: the coding-agent CLI failed or ended without an answer. |
   | `budget_exceeded` | 1 | `nocal ask`: the run passed its time limit. |
   | `run_cancelled` | 1 | `nocal ask`: the run was stopped, by Ctrl-C or from another device. |
   | `agent_runs_not_entitled` | 4 | `nocal ask`: agent runs need Full Access or a paid team seat (HTTP 402). |
   | `run_in_progress` | 4 | `nocal ask`: another agent run is still running (HTTP 409). The error has its `run_id`; stop it with `nocal runs cancel <run_id>`. |
   | `rate_limited` | 4 | Too many requests (HTTP 429), from any command. Try again later. Before this release, a 429 was `api_error`. |
   | `invalid_previous_run_id` | 4 | `nocal ask --continue` or `--conversation`: the conversation can't be continued. Ask again without them to start a new one. |
   | `conversation_not_found` | 4 | `nocal ask --conversation` or `nocal conversations get`: no conversation has that id. |
   | `error` | 1 | An unexpected error. |

   The `message` comes from the API's error body. The CLI reads both of the
   API's error shapes: `{"type","errors":[{"code","detail","attr"}]}` and the
   flat agent shape `{"error_code","message",...}`. `details` holds the body
   as the API sent it.

   A `conflict` error (from `notes edit`) also has `current_last_modified`:
   the note's `last_modified_date` now, or `null` if the API did not send it.
   A `conflict` from `tasks add`, `tasks done` or `tasks undo` has
   `current_last_modified` too, always `null` today: these commands take no
   precondition.

   A `weekly_note_exists` error (from `week start`) has `note_id`: the id of
   the week's note, or `null` if the API did not send it.

   ```json
   {"error":{"code":"conflict","message":"Note a1b2c3d4e5f60718293a4b5c6d7e8f90 changed since 2026-10-09T14:03:27.123456Z. Its last_modified_date is now 2026-10-09T14:04:00.000009Z. Read it again, merge your change, and edit again.","status":409,"details":{"type":"client_error","errors":[{"code":"content_conflict","detail":"...","attr":null,"details":{"current_last_modified":"2026-10-09T14:04:00.000009Z"}}]},"current_last_modified":"2026-10-09T14:04:00.000009Z"}}
   ```
7. **Changes only add.** A new version can add commands, flags, JSON fields
   and error codes. It never renames or removes them, and never changes what a
   field means.
8. **`nocal api` output** is the API's own response body, so it follows the
   API, not this contract.

### Command output

| Command | JSON output |
| --- | --- |
| `nocal whoami` | `{"user":{"id","login_email","email","first_name","last_name"},"api_url"}` (names may be `null`) |
| `nocal login` | `{"logged_in":true,"api_url","user"}` (`user` is the same shape as above, or `null`) |
| `nocal logout` | `{"logged_out","revoked","api_url"}` |
| `nocal config list` | `{"profile","values":{"api_url","output","org","timeout"}}` (a key that is not set is `null`) |
| `nocal config get`, `set`, `unset` | `{"profile","key","value"}` (`value` is `null` when not set, and always after `unset`) |
| `nocal completion` | A shell script, not JSON. |
| `nocal setup` | `{"asked","run":[...],"signed_in","completions","skill","installed","agent_companion"}` (`completions` and `skill` are the paths this run wrote, or `null`; `installed` is true when this run installed nocal with npm, from npx; `agent_companion` is true when this run set up or checked the agent companion and it answered) |
| `nocal update` | `{"version","was","updated","method"}` (`method` is `binary`, `npm` or `pnpm`) |
| `nocal app install` | `{"version","was","installed","path"}` (`was` and `path` may be `null`) |
| `nocal notes list` | `{"items":[note],"next"}` |
| `nocal notes get` | `note` plus `"content_markdown"` |
| `nocal notes create` | `note` |
| `nocal notes edit` | `note` (with the new `last_modified_date`) |
| `nocal notes pin` | `{"items":[note],"next":null}` (every pinned note, in pin order) |
| `nocal notes unpin` | `{"items":[note],"next":null}` (the notes still pinned, in pin order) |
| `nocal notes trash restore` | `{"ok":true,"note_ids":[...]}` |
| `nocal notes trash empty` | `{"ok":true}` |
| `nocal folders tree` | `{"items":[folder],"next":null,"unfiled_notes":[note] or null}` |
| `nocal week start` | `note` plus `"week_start","template","copied_from","created"` |
| `nocal tasks list` | `{"items":[task],"next":null,"truncated"}` (`truncated` is `true` when the API sent as many tasks as `--limit` asked for, 50 by default) |
| `nocal tasks add` | `task` (the new task) |
| `nocal tasks done` | `{"uuid","is_completed":true}` |
| `nocal tasks undo` | `{"uuid","is_completed":false}` |
| `nocal events list` | `{"items":[event],"next"}` |
| `nocal events get` | `event` plus `"description"` |
| `nocal events get --many <id>...` | `{"items":[{"id","found","event"}],"next":null}` (`event` is `event` plus `"description"`, or `null`) |
| `nocal calendars list` | `{"items":[calendar],"next"}` |
| `nocal calendars get` | `calendar` |
| `nocal brief today` | `{"date","brief","close"}` (`brief` and `close` are each `brief` or `null`) |
| `nocal working-on get` | `{"narrative","team_visible","updated_at","updated_by","threads":[thread],"reporters":[reporter]}` |
| `nocal working-on update` | `{"updated","created","thread_ids","thread_id"}` |
| `nocal team list` | `{"organization":{"id","name"},"items":[member],"next"}` (`next` is always `null` today: the API sends the whole team at once) |
| `nocal needs-you list` | `{"items":[needs_you_item],"counts":{"total",...},"next":null}` |
| `nocal needs-you dismiss` | `{"key","until"}` (`until` may be `null`) |
| `nocal proposals list` | `{"items":[proposal],"next":null,"truncated"}` (`truncated` is `true` when the API returned its cap of 50) |
| `nocal proposals get` | `proposal` |
| `nocal agent serve` | `{"url","port","allowed_origins","pair_url"}`, printed once when it listens (`pair_url` may be `null`) |
| `nocal agent install` | `{"registered","service","service_name","service_file","log_file","port","running","pair_url","node_version_manager"}`. `service` is `launch_agent`, `systemd` or `scheduled_task`; `running` is true when the companion answered and proved it holds the pair code; `node_version_manager` is `nvm`, `fnm`, `volta`, `asdf`, `mise` or `null`. |
| `nocal agent uninstall` | `{"was_registered","service","service_name","service_file","pairings_removed"}` |
| `nocal agent status` | `{"registered","service","service_name","service_file","log_file","running","url","port","version","paired","pairings"}` (`service`, `service_name`, `service_file`, `log_file` and `version` may be `null`) |
| `nocal agent unpair` | `{"pairings_removed"}` |
| `nocal agent pair` | `{"pair_url","expires_at"}` |
| `nocal ask` | `{"run_id","conversation_id","previous_run_id","executor","model","status","answer"}` (`previous_run_id` and `model` may be `null`; `status` is `completed`) |
| `nocal agent engines` | `{"items":[{"executor","flag","name","installed","logged_in","ready","path","version","models":[...],"problems":[{"text","fix"}]}],"next":null}` (`logged_in`, `path` and `version` may be `null`) |
| `nocal agent test` | `{"executor","name","ok","seconds","answer","error","error_code"}` (also on a failed test, which exits 1) |
| `nocal conversations list` | `{"items":[{"conversation_id","title","executor","model","last_run_id","last_started_at"}],"next"}` (`executor` is `claude_code`, `codex`, `gemini_cli` or `cloud`; `executor` and `model` are `null` on an older API) |
| `nocal conversations get` | `{"conversation_id","turns":[{"run_id","question","answer","status","error_code","executor","model","started_at","finished_at"}]}` (oldest first) |

The objects in that table:

- `folder` (in `folders tree`): `{"id","name","parent_id","is_space","icon","color","children":[folder],"notes":[note] or null}`.
  `parent_id` is `null` at the root. `children` and `notes` are in the
  app's order. `notes` is `null` without `--notes`.
- `note`: `{"id","title","type","folder_id","creation_date","last_modified_date","associated_date","associated_week","associated_event","is_pinned"}`.
  `type` is `ADHOC`, `DAILY`, `WEEKLY`, `EVENT` or `SPACE`, and more values
  may be added. `folder_id`,
  `associated_date`, `associated_week` and `associated_event` may be `null`.
- In `week start`, `week_start` is the first day of the week
  (`YYYY-MM-DD`), from your week start setting. It can differ from
  `associated_week`, which the API keys on a Monday. `template` is `blank`
  or `copy_previous`, and more values may be added. `copied_from` is the id
  of the copied note, or `null` for a blank note. `created` is `false` when
  the week's empty note was used.
- `task`: `{"uuid","lineage_id","text","is_completed","reset_period","modified_at","created_at","note_id","note_title","cascade_to"}`.
  `uuid` is the id for `tasks done` and `tasks undo`. `lineage_id` is the
  same for every copy of a task, such as a task that rolled over to a new
  week. `reset_period` is how often the task resets, such as `never`.
  `cascade_to` is the task that this one also toggles, or `null`. `text`,
  `is_completed`, `reset_period`, `note_id` and `note_title` may be `null`.
- `event`: `{"id","uid","title","start_time","end_time","start_time_zone","end_time_zone","is_all_day","status","location","join_url","organizer","calendar_id","series_id","recurrence_id","attendees"}`.
  `id` is the occurrence id for `events get`. `uid` is the iCalendar UID,
  shared by all occurrences of a recurring event. `status` is `TENTATIVE`,
  `CONFIRMED` or `CANCELLED`, and more values may be added. `title`, the time
  zones, `location`, `join_url`, `organizer`, `series_id`, `recurrence_id`
  and `description` may be `null`.
- An attendee: `{"email","name","rsvp_status","is_organizer","is_self","is_optional"}`.
  `rsvp_status` is `UNKNOWN`, `ACCEPTED`, `DECLINED`, `TENTATIVE` or
  `NEEDS_ACTION`, and more values may be added. `name` may be `null`.
- With `events list --view`, an `event` also has `view_details`:
  `one-on-ones` adds `{"participants":[attendee],"recurrence_frequency"}`,
  `recurring` adds `{"cancellation_rate","acceptance_rate","user_acceptance_rate"}`
  (each 0 to 1), `notable` adds `{"reasons":[...],"score"}` and `unanswered`
  adds `{"next_occurrence","conflicts":[event]}`. `internal` and `external`
  add none.
- `calendar`: `{"id","name","is_primary","time_zone","color","writeable","is_owned","calendar_account","remote_id"}`.
  `name` and `color` may be `null`.
- `brief`: `{"id","date","kind","summary","sections":[{"heading","items":[...]}],"run_id","updated_at"}`.
  `kind` is `brief` or `close`, and more values may be added. `run_id` may
  be `null`.
- `thread` (your own card): `{"id","title","status","summary","last_activity_at","links","pinned","hidden_from_team","sources"}`.
  `status` is `active`, `waiting`, `done` or `dropped`, and more values may
  be added. `sources` lists `nocal` and each assistant's client name, such as
  `nocal CLI`.
- `reporter`: `{"source_client","occurred_at"}`: an assistant that reported
  work in the last 7 days, and when it last did.
- In `working-on get`, `updated_at` may be `null`. `narrative` and
  `updated_by` may be `""`. `updated_by` is `user`, `agent` or an
  assistant's client name.
- In `working-on update`, `updated` and `created` count the threads matched
  and created (one or the other is 1). `thread_id` is the thread the update
  went to, or `null` if the API sent none.
- `member`: `{"user":{"id","name","email","avatar_url"},"is_self","narrative","updated_at","updated_by","reporters":[reporter],"threads":[team_thread]}`.
  `avatar_url` and `updated_at` may be `null`. `name` is the full name, else
  the email. `updated_by` is `user`, `agent`, an assistant in `reporters`, or
  `""`.
- `team_thread`: `{"id","title","status","summary","last_activity_at","pinned"}`.
  `status` is `active`, `waiting` or `done`, and more values may be added.
- `needs_you_item`: `{"kind","key","title","subtitle","due_at","created_at","data"}`.
  `kind` is `rsvp`, `held`, `conflict`, `proposal`, `task`, `ai` or
  `org_invite`, and more values may be added. `due_at` may be `null`.
  `data` has one shape per kind, and is `null` for a kind the CLI does not
  know yet:
  - `rsvp` and `held`: `{"event","next_occurrence","conflicts"}`. `event` is
    an `event`; `conflicts` is a list of `event`.
  - `conflict`: `{"events","overlap_start","overlap_end"}`. `events` is a
    list of two `event`.
  - `proposal`: `{"proposal_id","item_count","source_client","expires_at","review_url"}`.
    `review_url` is `null` on an older API.
  - `task`: `{"lineage_id","task_uuid","text","note_id","week_start","rolled_over_count"}`.
  - `ai`: `{"note_id","note_title","sources"}`.
  - `org_invite`: `{"invite_id","org_id","org_name","role","invited_by","expires_at"}`.
    `invited_by` may be `null`.
- `proposal`: `{"id","title","rationale","status","source_client","run_id","created_at","expires_at","review_url","items"}`.
  `status` is `pending` or `resolved`, and more values may be added.
  `source_client` is `""` for nocal's own agent. `run_id` and `review_url`
  may be `null`.
- A proposal item: `{"id","kind","status","reason","preview","error_code","applied_ref","decided_at"}`.
  `kind` is `focus_block`, `event_move`, `decline` or
  `weekly_note_section`. `status` is `pending`, `approved`, `rejected`,
  `applied`, `failed` or `expired`. More values may be added to both.
  `error_code` and `applied_ref` are `""` when not set. `decided_at` may be
  `null`. `preview` has one shape per kind, and is `null` for a kind the
  CLI does not know yet. Every preview value except `notifies_attendees` may
  be `null`:
  - `focus_block`: `{"title","start","end","calendar_id","calendar_name"}`.
  - `event_move`: `{"event_id","title","old_start","old_end","new_start","new_end","attendee_count","notifies_attendees"}`.
  - `decline`: `{"event_id","title","start","end","comment","organizer"}`.
    `organizer` is `{"email","name"}` or `null`.
  - `weekly_note_section`: `{"week_start","heading","markdown","note_id"}`.

## API versions

The CLI needs nocal API 4.0.0 or later. Generated commands (see
"Generated commands") need nocal API 4.2.0 or later.

The notes commands need nocal API 4.0.0 or later (Markdown notes). An older
API ignores a Markdown body, so `notes create --file` and `notes edit --file`
would report success and save no body. `notes get` fails with exit code 4 on
an older API.

`nocal tasks add` needs nocal API 4.0.0 or later (`POST /tasks/`). An older
API answers 405 and the command exits 4.

`nocal week start` needs nocal API 4.0.0 or later
(`POST /notes/weekly/`). An older API answers 405, and the command exits 4
with a message that says so.

`nocal agent` needs nocal API 4.2.0 or later, which lets the web app start
a local agent run.

`nocal ask` and `nocal conversations` need the nocal API release after
4.2.0: it lets the CLI start a local run with its OAuth login
(`agent:run`) and adds follow-ups and conversations. On 4.2.0, `nocal ask`
exits 4 with a message that the API needs a newer release (the API takes
only the app's login there), and `nocal conversations get` exits 4. A `NOCAL_TOKEN`
that is a nocal app token works with `nocal ask` on 4.2.0, without
follow-ups.

`nocal needs-you list` and the proposal `review_url` need nocal API 4.0.0 or
later. That version gives OAuth callers the agent view of the feed and adds
`review_url`. An older API sends `null` for `review_url` and sends OAuth
callers the full first-party feed. The CLI then applies part of the agent
rules itself (see "Needs you and proposals"). `review_url` opens in nocal 5.0
or later.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | The command worked. |
| 1 | An unexpected error. |
| 2 | Bad arguments or flags, or a request that could approve or reject an agent proposal (error code `approve_requires_nocal`). |
| 3 | Not logged in, the login failed or expired, or the API answered 401. |
| 4 | The API answered with another error status (4xx or 5xx), sent a body that is not JSON, or the auth server is down. |
| 5 | The CLI could not reach the API or the auth server, or a request timed out. |
| 6 | A write was refused because the data changed since it was read (error code `conflict`), or because it would overwrite a weekly note that has text (error code `weekly_note_exists`). |

A 404 (not found) and a 503 (the API could not convert Markdown, or could
not reach its note service; retry later) exit 4, with `status` in the error. So does a `notes get` from an API with no
Markdown support (no `status`), and a next-page link the CLI cannot read.

## Development

The CLI is Rust: the `nocal` binary is `crates/nocal`. You need Rust 1.88
or later, and Node.js 22 or later for the scripts in `scripts/`.

```sh
cargo build -p nocal
target/debug/nocal --help
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
NOCAL_BIN=target/debug/nocal cargo test -p nocal-contract
```

The last command runs the contract suite: it runs the binary against a
fake API on 127.0.0.1 and checks commands, flags, help, `--json` output
and exit codes. See `crates/nocal-contract/README.md`.

The generated commands come from the vendored nocal API schema in
`schema/nocal-api.json` and the mapping in `manifest/`. The vendored
schema is pinned to an API release:

```sh
node scripts/sync-schema.mjs v4.3.0       # vendor the released schema
node scripts/generate-commands.mjs        # rebuild the generated files
node scripts/generate-commands.mjs --check
node --test scripts/generate-commands.test.mjs
```

The generator fails when the API added an operation that `manifest/` does
not map yet. See `manifest/README.md`. Commit the schema, the manifest and
the generated files (`spec/commands.json`, `skills/nocal/generated.md` and
`manifest/_surface.json`) together.

## License

MIT. See [LICENSE](LICENSE).
