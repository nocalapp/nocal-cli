# nocal CLI JSON shapes

The `--json` output of each curated command. The source of truth is the
README section
[The JSON contract](https://github.com/nocalapp/nocal-cli#the-json-contract).

New versions only add: new fields, commands, flags and error codes can
appear. Ignore fields you do not know. A missing value is `null`.

## Commands

| Command | JSON output |
| --- | --- |
| `nocal whoami` | `{"user":{"id","login_email","email","first_name","last_name"},"api_url"}` |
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
| `nocal tasks list` | `{"items":[task],"next":null,"truncated"}` |
| `nocal tasks add` | `task` |
| `nocal tasks done` | `{"uuid","is_completed":true}` |
| `nocal tasks undo` | `{"uuid","is_completed":false}` |
| `nocal events list` | `{"items":[event],"next"}` |
| `nocal events get` | `event` plus `"description"` |
| `nocal events get --many <id>...` | `{"items":[{"id","found","event"}],"next":null}` (`event` is `event` plus `"description"`, or `null`) |
| `nocal calendars list` | `{"items":[calendar],"next"}` |
| `nocal calendars get` | `calendar` |
| `nocal brief today` | `{"date","brief","close"}` (each of `brief` and `close` is a `brief` or `null`) |
| `nocal working-on get` | `card` |
| `nocal working-on update` | `{"updated","created","thread_ids","thread_id"}` |
| `nocal team list` | `{"organization":{"id","name"},"items":[member],"next"}` |
| `nocal needs-you list` | `{"items":[needs_you_item],"counts":{"total",...},"next":null}` |
| `nocal needs-you dismiss` | `{"key","until"}` |
| `nocal proposals list` | `{"items":[proposal],"next":null,"truncated"}` |
| `nocal proposals get` | `proposal` |
| `nocal app install` | `{"version","was","installed","path"}` (`was` and `path` may be `null`) |
| `nocal login` | `{"logged_in":true,"api_url","user"}` (`user` may be `null`) |
| `nocal config list` | `{"profile","values":{"api_url","output","org","timeout"}}` (unset keys are `null`) |
| `nocal config get` | `{"profile","key","value"}` (`value` is `null` when not set) |
| `nocal ask` | `{"run_id","conversation_id","previous_run_id","executor","model","status","answer"}` (`previous_run_id` and `model` may be `null`) |
| `nocal agent engines` | `{"items":[{"executor","flag","name","installed","logged_in","ready","path","version","models":[...],"problems":[{"text","fix"}]}],"next":null}` |
| `nocal agent test` | `{"executor","name","ok","seconds","answer","error","error_code"}` (also on a failed test, which exits 1) |
| `nocal conversations list` | `{"items":[{"conversation_id","title","executor","model","last_run_id","last_started_at"}],"next"}` |
| `nocal conversations get` | `{"conversation_id","turns":[{"run_id","question","answer","status","error_code","executor","model","started_at","finished_at"}]}` (oldest first) |

`executor` is where a run ran, as the API names it: `claude_code`, `codex`,
`gemini_cli`, or `cloud` for an ask made in the nocal app. It may be `null`
on an older API.

`nocal api` prints the API's own response body. It does not follow these
shapes. With `--paginate` it prints one body per line; with `--output
<file>` it prints `{"path","bytes"}`.

## folder

In `folders tree`. `children` holds the folders inside it and `notes` the
notes in it, both in the app's order. `notes` is `null` without `--notes`.

```json
{
  "id": "f1",
  "name": "Work",
  "parent_id": null,
  "is_space": false,
  "icon": null,
  "color": null,
  "children": [],
  "notes": null
}
```

## note

```json
{
  "id": "a1b2c3d4e5f60718293a4b5c6d7e8f90",
  "title": "Plan",
  "type": "ADHOC",
  "folder_id": null,
  "creation_date": "2026-10-09T14:00:00.000000Z",
  "last_modified_date": "2026-10-09T14:03:27.123456Z",
  "associated_date": null,
  "associated_week": null,
  "associated_event": null,
  "is_pinned": false
}
```

- `type`: `ADHOC`, `DAILY`, `WEEKLY`, `EVENT` or `SPACE` (more may be added).
- `associated_date`: the day of a daily note (`YYYY-MM-DD`).
- `associated_week`: the first day of a weekly note's week.
- `associated_event`: the event ref of a meeting note. Use it as
  `e:<associated_event>`.
- `last_modified_date`: pass it back to `--expected-last-modified` exactly
  as printed. The API compares it to the microsecond.

## week start

```json
{
  "id": "a1b2c3d4e5f60718293a4b5c6d7e8f90",
  "title": "Week of Oct 4",
  "type": "WEEKLY",
  "folder_id": null,
  "creation_date": "2026-10-09T14:00:00.000000Z",
  "last_modified_date": "2026-10-09T14:00:00.000000Z",
  "associated_date": null,
  "associated_week": "2026-10-05",
  "associated_event": null,
  "is_pinned": false,
  "week_start": "2026-10-04",
  "template": "copy_previous",
  "copied_from": "0f1e2d3c4b5a69788796a5b4c3d2e1f0",
  "created": true
}
```

- The fields of a `note`, plus how the note was started.
- `week_start`: the first day of the week (`YYYY-MM-DD`), from the user's
  week start setting. It can differ from `associated_week`, which the API
  keys on a Monday.
- `template`: `blank` or `copy_previous` (more may be added).
- `copied_from`: the id of the weekly note that was copied, or `null` for a
  blank note.
- `created`: `false` when the week's empty note was used instead of a new
  one.

## task

```json
{
  "uuid": "0123456789abcdef0123456789abcdef",
  "lineage_id": "0123456789abcdef0123456789abcdef",
  "text": "Send the deck to Sam",
  "is_completed": false,
  "reset_period": "never",
  "modified_at": "2026-10-09T14:03:27.123456Z",
  "created_at": "2026-10-09T14:03:27.123456Z",
  "note_id": "a1b2c3d4e5f60718293a4b5c6d7e8f90",
  "note_title": "Week of Oct 5",
  "cascade_to": null
}
```

- `uuid`: pass it to `nocal tasks done` or `nocal tasks undo`.
- `lineage_id`: the same for every copy of a task, such as a task that
  rolled over to a new week.
- `reset_period`: how often the task resets, such as `never`.
- `cascade_to`: the task this one also toggles, or `null`.
- `text`, `is_completed`, `reset_period`, `note_id` and `note_title` may be
  `null`.
- In `tasks list`, `next` is always `null` and `truncated` is `true` when
  the API sent as many tasks as asked for (at most 50). Only open tasks are
  listed.

## event

```
{"id","uid","title","start_time","end_time","start_time_zone","end_time_zone",
 "is_all_day","status","location","join_url","organizer","calendar_id",
 "series_id","recurrence_id","attendees"}
```

- `id`: the occurrence id. Pass it to `nocal events get`.
- `uid`: the iCalendar UID, the same for every occurrence of a recurring
  event.
- `status`: `TENTATIVE`, `CONFIRMED` or `CANCELLED` (more may be added).
- `start_time` and `end_time`: ISO 8601 strings from the API.
- May be `null`: `title`, the time zones, `location`, `join_url`,
  `organizer`, `series_id`, `recurrence_id`, and `description` (in
  `events get`).

An attendee:

```
{"email","name","rsvp_status","is_organizer","is_self","is_optional"}
```

`rsvp_status` is `UNKNOWN`, `ACCEPTED`, `DECLINED`, `TENTATIVE` or
`NEEDS_ACTION` (more may be added). `name` may be `null`.

With `events list --view`, an event also has `view_details`:

| View | `view_details` |
| --- | --- |
| `one-on-ones` | `{"participants":[attendee],"recurrence_frequency"}` |
| `recurring` | `{"cancellation_rate","acceptance_rate","user_acceptance_rate"}`, each 0 to 1 |
| `notable` | `{"reasons":[...],"score"}` |
| `unanswered` | `{"next_occurrence","conflicts":[event]}` |
| `internal`, `external` | none |

## calendar

```
{"id","name","is_primary","time_zone","color","writeable","is_owned",
 "calendar_account","remote_id"}
```

`name` and `color` may be `null`. Pass `id` to
`nocal events list --calendar <id>`.

## brief

```
{"id","date","kind","summary","sections":[{"heading","items":[...]}],
 "run_id","updated_at"}
```

`kind` is `brief` (morning) or `close` (evening); more may be added.
`run_id` is the agent run that wrote it (see `nocal runs get`), or `null`.

## card

```
{"narrative","team_visible","updated_at","updated_by","threads":[thread],
 "reporters":[reporter]}
```

- `narrative` and `updated_by` may be `""`. `updated_at` may be `null`.
- `team_visible`: when false, teammates cannot see the card, and the user's
  own card is missing from `nocal team list`. The user can share it in the
  nocal app. Never try to change it.
- `updated_by`: `user`, `agent`, or an assistant's client name.

A thread:

```
{"id","title","status","summary","last_activity_at","links","pinned",
 "hidden_from_team","sources"}
```

- `id`: pass it to `nocal working-on update --thread`.
- `status`: `active`, `waiting`, `done` or `dropped` (more may be added).
- `sources`: `nocal` and each assistant's client name, such as `nocal CLI`.

A reporter: `{"source_client","occurred_at"}`, an assistant that reported
work in the last 7 days.

## working-on update

- `updated` and `created`: one of them is 1. `updated` means the report
  matched a thread the user had; `created` means it made a new one.
- `thread_id`: the thread the report went to, or `null`. `thread_ids` is the
  same id as a list.

## member

```
{"user":{"id","name","email","avatar_url"},"is_self","narrative","updated_at",
 "updated_by","reporters":[reporter],"threads":[team_thread]}
```

- `is_self`: true for the user's own card.
- `avatar_url` and `updated_at` may be `null`.
- A team_thread is `{"id","title","status","summary","last_activity_at","pinned"}`.
  `status` is `active`, `waiting` or `done` (more may be added).
- `next` is always `null` today: the API sends the whole team at once.

## needs_you_item

```
{"kind","key","title","subtitle","due_at","created_at","data"}
```

- `kind`: `rsvp`, `held`, `conflict`, `proposal`, `task`, `ai` or
  `org_invite` (more may be added).
- `key`: pass it to `nocal needs-you dismiss <key>`. `--until` must be in
  the future; a past time exits 2 and sends nothing.
- `due_at`: when it needs an answer, or `null`.
- `data`: one shape per kind, or `null` for a kind the CLI does not know:

| Kind | `data` |
| --- | --- |
| `rsvp` (an invite to answer), `held` (you said maybe) | `{"event","next_occurrence","conflicts"}`: `event` is an `event`, `conflicts` a list of `event` |
| `conflict` | `{"events","overlap_start","overlap_end"}`: `events` is two `event` |
| `proposal` | `{"proposal_id","item_count","source_client","expires_at","review_url"}` |
| `task` | `{"lineage_id","task_uuid","text","note_id","week_start","rolled_over_count"}` |
| `ai` | `{"note_id","note_title","sources"}` |
| `org_invite` | `{"invite_id","org_id","org_name","role","invited_by","expires_at"}` |

`counts` is the server's `{"total":N}` plus one entry per kind that has
items, passed through. It covers the whole feed, even with `--kind` or when
the CLI drops high-risk items from a first-party feed.

## proposal

```
{"id","title","rationale","status","source_client","run_id","created_at",
 "expires_at","review_url","items"}
```

- `status`: `pending` or `resolved` (more may be added).
- `review_url`: the link that opens the proposal in nocal. Give it to the
  user. It is `null` on an older API.
- In `proposals list`, `truncated` is `true` when the API returned its cap
  of 50, so older proposals may be missing.
- `source_client`: `""` for nocal's own agent. `run_id` may be `null`.

A proposal item:

```
{"id","kind","status","reason","preview","error_code","applied_ref","decided_at"}
```

- `kind`: `focus_block`, `event_move`, `decline` or `weekly_note_section`
  (more may be added).
- `status`: `pending`, `approved`, `rejected`, `applied`, `failed` or
  `expired` (more may be added).
- `reason`: one sentence of model text, or `""`.
- `error_code` and `applied_ref`: `""` when not set.
- `preview`: one shape per kind. Every value except `notifies_attendees`
  may be `null`:

| Kind | `preview` |
| --- | --- |
| `focus_block` | `{"title","start","end","calendar_id","calendar_name"}` |
| `event_move` | `{"event_id","title","old_start","old_end","new_start","new_end","attendee_count","notifies_attendees"}` |
| `decline` | `{"event_id","title","start","end","comment","organizer"}`: `organizer` is `{"email","name"}` or `null` |
| `weekly_note_section` | `{"week_start","heading","markdown","note_id"}` |

## Errors

One line on stderr:

```json
{"error":{"code":"api_error","message":"HTTP 400: title: This field is required.","status":400,"details":{"title":["This field is required."]}}}
```

- `code` and `message` are always there.
- `status`: only when the error came from an HTTP response.
- `details`: the API's error body, only when it sent one.
- `note_id`: only on a `weekly_note_exists` (exit 6). The id of the week's
  note, which already has text and was not changed, or `null`.
- `current_last_modified`: only on a `conflict` (exit 6). It is the note's
  `last_modified_date` now, or `null`. It is always `null` from
  `tasks add`, `tasks done` and `tasks undo`.

Error codes (exit code in brackets): `usage` (2), `approve_requires_nocal` (2),
`auth_required` (3), `auth_failed` (3), `auth_expired` (3), `login_timeout`
(3), `api_error` (4), `insufficient_scope` (4), `not_available_to_apps` (4),
`organization_required` (4), `network_error` (5), `conflict` (6),
`weekly_note_exists` (6), `agent_not_allowed` (2), `update_failed` (1),
`port_in_use` (1), `install_failed` (1), `harness_missing` (1),
`harness_not_logged_in` (1), `harness_failed` (1), `budget_exceeded` (1),
`run_cancelled` (1), `agent_runs_not_entitled` (4), `run_in_progress` (4),
`rate_limited` (4), `invalid_previous_run_id` (4), `conversation_not_found`
(4), `no_desktop_app` (2), `app_install_failed` (1), `error` (1). More may
be added.

- `agent_not_allowed`: an AI agent ran `nocal update`, `nocal setup --yes`,
  `nocal agent install` or `nocal agent uninstall`. Only the user runs
  those. Nothing was changed. Give the user the command. Also `nocal ask`
  or `nocal agent test` inside a nocal agent run.
- `harness_missing`, `harness_not_logged_in`, `harness_failed`: `nocal ask`
  could not use the user's Claude Code, Codex or Gemini CLI. The message
  names the fix. `budget_exceeded`: the run passed its time limit.
  `run_cancelled`: the run was stopped. These errors carry `run_id` and
  `conversation_id` once a run was started.
- `run_in_progress`: `run_id` names the running run.
- `invalid_previous_run_id`: the conversation can't be continued; ask
  without `--continue` or `--conversation`.
- `conversation_not_found`: `nocal ask --conversation` or
  `nocal conversations get` got an id that matches no conversation.
- `rate_limited`: HTTP 429 from any command. Wait, then retry once.
- `port_in_use`: `nocal agent serve`, `install`, `pair` or `setup` found
  another program on the agent companion's port. Nothing was registered.
  Tell the user to close that program or pass `--port`, and to check with
  `nocal agent status`.
- `install_failed`: `nocal agent install` could not set up the service that
  starts the companion at login. What it registered was removed. Show the
  user the message: it says what to do.
- `no_desktop_app`: `nocal app install` on Linux. There is no desktop app
  for it yet. `app_install_failed`: the download, its signature or the
  install failed, or the desktop app is open. Show the user the message:
  it says what to do and whether anything was changed. When the feed or
  the download can't be reached or times out, the error is
  `network_error` (5): try again later.

- `approve_requires_nocal`: the request targets an agent approve or reject
  path, or `/mcp`. The CLI never approves or rejects agent proposals;
  nothing was sent. Give the user the `review_url` and ask them to decide in
  nocal.
- `insufficient_scope`: HTTP 403 "Missing required scope", or the agent
  body with `missing_scopes`. Run `nocal login`
  at most once for the same missing scope. If the error repeats after that,
  use the nocal app.
- `not_available_to_apps`: HTTP 403; the endpoint takes no OAuth tokens.
- `organization_required`: HTTP 400; `details.choices` is a list of
  `{"id","name"}`. Pass one id with `--org <id>` (`nocal team list`) or
  `-f organization_id=<id>` (`nocal api`).

`message` is the API's own message. The API sends errors in two shapes, and
`details` holds either as sent: `{"type","errors":[{"code","detail","attr"}]}`,
or, from agent endpoints, `{"error_code","message",...}`.
