# Command manifest

The manifest maps every operation in `schema/nocal-api.json` to one CLI
outcome. `scripts/generate-commands.mjs` reads it and writes
`spec/commands.json` (the specs the CLI embeds), `skills/nocal/generated.md`
and `_surface.json` (see "Surface lock").

Each `<tag>.json` file holds the operations of one schema tag, keyed by
`operationId`. Every operation appears in exactly one entry, so a new API
operation fails `node scripts/generate-commands.mjs --check` (and CI) until
someone maps it.

## Entry keys

Each entry has exactly one of these:

| Key | Meaning |
| --- | --- |
| `command` | Generate this command, such as `"notes trash list"`. The name is pinned here: never rename a shipped command, even when the `operationId` changes. See "Naming rules". |
| `curated` | A hand-written command in `crates/nocal/src/commands/` covers it. The value names that command. No generated command. |
| `exclude` | The CLI does not expose it. The value is the reason (below). |

Optional keys:

| Key | Meaning |
| --- | --- |
| `blocked` | With `command`: the name is reserved, but no command is generated yet. The value is the reason (below). |
| `note` | Free text for the next person. |
| `destructive` | `true` or `false`. Default: `true` for `DELETE`. A destructive command asks first and needs `--yes` in a script. |
| `maxLimit` | The API's page size cap for a paged list, when below 100. `--limit` then allows 1 to this number. |
| `columns` | Text-mode columns for a list. |
| `flags` | Rename map from API field name to flag: for a field whose flag clashes with a reserved one, and for id fields (see "Naming rules"). |
| `query` | The query parameters to keep. Some schema operations copy the list filters onto every method; list only the ones that apply. |
| `fixedQuery` | Query parameters the command always sends, such as `{"flat":"true"}` on `folders list`. Needs `query` without them, so they are not flags too. |
| `summary` | One line for the command list. Wins over the schema's first sentence. |
| `description` | The help text. Wins over the schema's description. Write it for a person at a terminal: flag names, not API field names, and no API internals. |
| `confirm` | The question a destructive command asks. `<name>` becomes that path argument, as in `"Move folder <id> ... to the trash?"`. |
| `previewFlag` | An optional boolean field that makes the command a preview, such as `dry_run`. When it is true, a destructive command does not ask. |
| `body` | `"input"`: send the body only with `--input`. `"none"`: send no body (the schema shows one by mistake). |

`$nouns` at the top of a file gives the help text of a command group.

The generator also cleans schema text: it decodes HTML entities (`&lt;`)
and drops a leading route such as "`GET /agent/runs/`: ". When the schema
text still leaks internals (model names, settings, view names), add a
`summary` and `description`.

## Naming rules

1. **Verbs.**
   - `create` and `delete` make and remove a resource that exists on its
     own: a folder, an event, a template, an org invite.
   - `add` and `remove` put a thing into a list, group or set, or take it
     out. The thing exists apart from the list: a calendar in a calendar
     group, a member in an org, a label on an event, an event pinned to a
     space, a sender on the allow or block list.
   - `update` is the one verb for a PATCH: it changes only the fields you
     pass. A PUT that merges the fields it gets is an `update` too
     (`agent-context update`). A PATCH that does one named action may use
     that action's verb (`orgs use`). `working-on set` stays `set` because
     the curated `working-on update` has that name.
   - `get` reads one thing, `list` reads a list.
2. **PUT twins.** A PUT whose path also has a PATCH is excluded with
   `put_twin`: the PATCH (`update`) covers it, and a full replace drops the
   fields a script did not send. Add a PUT command only when a script needs
   a full replace.
3. **Id flags** drop the `_id`, to match the curated flags: `parent_id` is
   `--parent`, `calendar_id` is `--calendar`, `template_id` is
   `--template`, `folder_id` is `--folder`. Rename them with `flags`.
4. **Agent commands.** Reads of the nocal agent's cloud work are top-level
   nouns: `runs` (like `gh run`), `agent-context`, `brief`, `needs-you`,
   `proposals`, `working-on`. The `agent` group belongs to the local
   companion (`agent serve`, `install`, `pair`). Do not put an API
   command under `agent`.
5. **Shape comes from the command, not the input.** A command prints one
   shape. When it can read one thing or many, a flag picks the list shape
   (`events get --many`), never the number of arguments.
6. **One command per thing.** An API alias (such as
   `GET /folders/space-state/` for `GET /folders/workspace-state/`) is
   excluded with `alias` and a `note` naming the command to use.

## Reasons

`exclude`: `internal`, `auth_plumbing`, `payment`, `device`,
`desktop_only`, `app_only`, `alias`, `growth`, `decides_proposal` (the CLI
must never approve, reject or undo a proposal; `crates/nocal/src/guard.rs` refuses these
routes too), `credential_mint`, `put_twin` (a PUT whose path has a PATCH;
see "Naming rules").

`blocked`: `no_oauth_scope` (the API has no OAuth scope for it yet),
`not_in_cli_cap` (the scope exists, but the nocal-cli OAuth client may not
ask for it; see `_config.json`), `knox_only` (first-party login only).

Use `exclude` only for what the CLI should never do. A user-facing
operation that the CLI cannot reach today is `blocked`, with the name it
will get. Each blocked name is a hidden command that exits 2 with error
code `not_available_yet`. Its message names the reason and the fallback:
the nocal app, or `nocal api <METHOD> <path>` with a first-party token.

## Scope check

`_config.json` lists `cliScopes`, the scopes the nocal-cli OAuth client may
ask for. The generator reads each operation's `x-oauth-scopes`:

- A `command` that needs a scope outside `cliScopes` fails the check.
- A `blocked` entry that the CLI can now reach fails the check, so someone
  unblocks it. `knox_only` is exempt: those operations may carry OAuth
  scopes in the schema and still refuse OAuth tokens in the API.

## Surface lock

`_surface.json` records each generated command's public surface: its
arguments, its flags with their types (`switch` for an optional boolean),
whether a flag is required or takes `null`, its enum values, its response
kind and the keys of its empty output. The generator writes it; commit
it with the manifest.

Once a command is in `_surface.json`, a schema or manifest change may only
add to it. The generator, its `--check` and
`scripts/generate-commands.test.mjs` fail
when a command:

- disappears, or loses a flag;
- changes a flag's type, makes it required, drops `null`, drops an enum
  value, or gives a free-text flag a fixed list of values;
- changes its response kind or its number of arguments, or loses a key
  from its empty output.

To retire a command, replace its entry with
`{"removed": "<what to use instead>"}`. Keep that tombstone for good. The
CLI keeps a hidden stub that exits 2 with error code `command_removed` and
that message. A removed name may not come back as a new command.

## Workflow

1. `node scripts/sync-schema.mjs vX.Y.Z` to vendor a released API schema.
2. `node scripts/generate-commands.mjs`. It fails and names each unmapped
   operation.
3. Map each one here. `node scripts/generate-commands.mjs --init` adds
   default entries you then edit.
4. `node scripts/generate-commands.mjs` again, then `cargo test` and the
   contract suite (`crates/nocal-contract/README.md`).
5. Commit the manifest, the generated files and `_surface.json` together.
