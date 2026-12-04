import { beforeEach, describe, expect, it, vi } from "vitest";
import { main } from "../src/cli.js";
import { parseTimeBound } from "../src/dates.js";
import { encodeCursor } from "../src/paging.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

const EVENT = {
  id: "ev1_20261009T140000Z",
  title: "Standup",
  description: "Daily sync",
  start_time: "2026-10-09T14:00:00Z",
  end_time: "2026-10-09T14:15:00Z",
  start_time_zone: "America/New_York",
  end_time_zone: "America/New_York",
  is_all_day: false,
  status: "CONFIRMED",
  location: null,
  conferencing_details: {
    platform: "google_meet",
    remote_conference_id: "abc",
    join_url: "https://meet.example/abc",
    pin: null,
    password: null,
  },
  organizer: "ada@example.com",
  calendar: "cal1",
  series: "ev1",
  recurrence_id: "20261009T140000Z",
  attendees: [
    {
      id: "at1",
      email: "ada@example.com",
      name: "Ada",
      rsvp_status: "ACCEPTED",
      is_organizer: true,
      is_self: true,
      is_optional: false,
      is_resource: false,
      email_domain: "example.com",
      created: "2026-01-01T00:00:00Z",
      updated: "2026-01-01T00:00:00Z",
    },
  ],
  attachments: [],
  labels: [],
  notability: {},
  sender_trust: null,
  mute_level: "NONE",
  recurrence: [],
  series_recurrence: [],
  recurrence_frequency: null,
  remote_id: "r1",
  uid: "u1",
  created: "2026-01-01T00:00:00Z",
  updated: "2026-01-01T00:00:00Z",
};

const SUMMARY = {
  id: "ev1_20261009T140000Z",
  uid: "u1",
  title: "Standup",
  start_time: "2026-10-09T14:00:00Z",
  end_time: "2026-10-09T14:15:00Z",
  start_time_zone: "America/New_York",
  end_time_zone: "America/New_York",
  is_all_day: false,
  status: "CONFIRMED",
  location: null,
  join_url: "https://meet.example/abc",
  organizer: "ada@example.com",
  calendar_id: "cal1",
  series_id: "ev1",
  recurrence_id: "20261009T140000Z",
  attendees: [
    { email: "ada@example.com", name: "Ada", rsvp_status: "ACCEPTED", is_organizer: true, is_self: true, is_optional: false },
  ],
};

const CALENDAR = {
  id: "0123456789abcdef0123456789abcdef",
  name: "Work",
  is_primary: true,
  time_zone: "America/New_York",
  color: "#4285f4",
  writeable: true,
  is_owned: true,
  calendar_account: "acc-1",
  remote_id: "ada@example.com",
  remote_address: "ada@example.com",
  active_channel: null,
  available_conference_solutions: null,
  ui_mode: "default",
  created: "2026-01-01T00:00:00Z",
  updated: "2026-01-01T00:00:00Z",
};

function run(argv: string[], handler: FetchHandler, tty = false) {
  const fetch = mockFetch(handler);
  const env = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch, tty });
  return { ...env, fetch, code: main(argv, env.runtime) };
}

const page = (results: unknown[], next: string | null = null) => ({ next, previous: null, results });

beforeEach(() => {
  // Node reads TZ again when it changes, so local dates are fixed for these tests.
  vi.stubEnv("TZ", "America/New_York");
});

describe("time bounds", () => {
  it("reads a date as a whole local day", () => {
    expect(parseTimeBound("2026-10-09", "--from", "start").toISOString()).toBe("2026-10-09T04:00:00.000Z");
    expect(parseTimeBound("2026-10-09", "--to", "end").toISOString()).toBe("2026-10-10T04:00:00.000Z");
  });

  it("keeps an explicit offset and reads a bare date-time as local time", () => {
    expect(parseTimeBound("2026-10-09T09:00:00Z", "--from", "start").toISOString()).toBe("2026-10-09T09:00:00.000Z");
    expect(parseTimeBound("2026-10-09T09:00-02:00", "--from", "start").toISOString()).toBe("2026-10-09T11:00:00.000Z");
    expect(parseTimeBound("2026-10-09T09:00", "--from", "start").toISOString()).toBe("2026-10-09T13:00:00.000Z");
  });

  it.each(["tomorrow", "2026-02-30", "2026-10-09 09:00", "10/09/2026", "2026-02-30T09:00", "2026-04-31T23:30Z", "2026-13-01T00:00"])("refuses %j", (value) => {
    expect(() => parseTimeBound(value, "--from", "start")).toThrow(/--from/);
  });
});

describe("nocal events list", () => {
  it("lists the primary calendar's occurrences between local-day bounds", async () => {
    const r = run(["events", "list", "--from", "2026-10-09", "--to", "2026-10-09"], (url) => {
      expect(url.pathname).toBe("/calendars/primary/schedule/");
      expect(url.searchParams.get("after")).toBe("2026-10-09T04:00:00.000Z");
      expect(url.searchParams.get("before")).toBe("2026-10-10T04:00:00.000Z");
      expect(url.searchParams.has("include_cancelled")).toBe(false);
      return jsonResponse(200, page([EVENT]));
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ items: [SUMMARY], next: null });
  });

  it("passes --calendar, --include-cancelled, --limit and --cursor", async () => {
    const r = run(
      ["events", "list", "--from", "2026-10-05", "--to", "2026-10-11", "--calendar", "a@b.c", "--include-cancelled", "--limit", "10", "--cursor", encodeCursor(2, 10)],
      (url) => {
        expect(url.pathname).toBe("/calendars/a%40b.c/schedule/");
        expect(url.searchParams.get("include_cancelled")).toBe("true");
        expect(url.searchParams.get("per_page")).toBe("10");
        expect(url.searchParams.get("page")).toBe("2");
        return jsonResponse(200, page([EVENT], "https://api.nocal.app/calendars/a%40b.c/schedule/?page=3"));
      },
    );
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text).next).toBe(encodeCursor(3, 10));
  });

  it("prints an empty list, and text on a terminal", async () => {
    const a = run(["events", "list", "--from", "2026-10-09", "--to", "2026-10-09"], () => jsonResponse(200, page([])));
    expect(await a.code).toBe(0);
    expect(JSON.parse(a.stdout.text)).toEqual({ items: [], next: null });
    const b = run(["events", "list", "--from", "2026-10-09", "--to", "2026-10-09"], () => jsonResponse(200, page([EVENT])), true);
    expect(await b.code).toBe(0);
    expect(b.stdout.text).toBe("2026-10-09 10:00  Standup  ev1_20261009T140000Z\n");
  });

  it("says which calendar it read when there are no events, on a terminal", async () => {
    const a = run(["events", "list", "--from", "2026-10-09", "--to", "2026-10-09"], () => jsonResponse(200, page([])), true);
    expect(await a.code).toBe(0);
    expect(a.stdout.text).toBe("No events on your primary calendar.\n");
    const b = run(
      ["events", "list", "--from", "2026-10-09", "--to", "2026-10-09", "--calendar", "cal\u001b2"],
      () => jsonResponse(200, page([])),
      true,
    );
    expect(await b.code).toBe(0);
    expect(b.stdout.text).toBe("No events on calendar cal2.\n");
  });

  it.each([
    [["events", "list", "--from", "2026-10-09"]],
    [["events", "list", "--from", "2026-10-10", "--to", "2026-10-09"]],
    [["events", "list", "--from", "today", "--to", "2026-10-09"]],
    [["events", "list", "--from", "2026-10-09", "--to", "2026-10-09", "--limit", "500"]],
  ])("%j is a usage error (exit 2) with no request", async (argv) => {
    const r = run(argv, () => jsonResponse(200, page([])));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });

  it("exits 4 when the calendar is not found", async () => {
    const r = run(["events", "list", "--from", "2026-10-09", "--to", "2026-10-09", "--calendar", "nope"], () =>
      jsonResponse(404, { type: "client_error", errors: [{ code: "not_found", detail: "Calendar `nope` not found", attr: null }] }),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ status: 404, message: "HTTP 404: Calendar `nope` not found" });
  });

  it("exits 4 when the token lacks events:read (HTTP 403)", async () => {
    const r = run(["events", "list", "--from", "2026-10-09", "--to", "2026-10-09"], () =>
      jsonResponse(403, { type: "client_error", errors: [{ code: "permission_denied", detail: "Missing required scope: events:read", attr: null }] }),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({
      code: "insufficient_scope",
      status: 403,
      message: "HTTP 403: Missing required scope: events:read. Use a NOCAL_TOKEN with that scope, or unset NOCAL_TOKEN and run `nocal login`.",
    });
  });
});

describe("nocal events get", () => {
  it("prints the event with its description", async () => {
    const r = run(["events", "get", "ev1_20261009T140000Z"], (url) => {
      expect(url.pathname).toBe("/events/ev1_20261009T140000Z/");
      return jsonResponse(200, EVENT);
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ ...SUMMARY, description: "Daily sync" });
  });

  it("strips control characters from times, rsvp status and ids on a terminal", async () => {
    const bad = {
      ...EVENT,
      id: "ev\u001b]0;x\u0007",
      start_time: "soon\u001b[2J",
      end_time: "later\u009b",
      description: null,
      conferencing_details: null,
      organizer: null,
      attendees: [{ ...EVENT.attendees[0], rsvp_status: "ACC\u001b[31m" }],
    };
    const r = run(["events", "get", "ev1"], () => jsonResponse(200, bad), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe(
      ["Standup", "When: soon[2J to later", "Attendees:", "  Ada <ada@example.com> ACC[31m", "Id: ev]0;x", ""].join("\n"),
    );
    const l = run(["events", "list", "--from", "2026-10-09", "--to", "2026-10-09"], () => jsonResponse(200, page([bad])), true);
    expect(await l.code).toBe(0);
    expect(l.stdout.text).toBe("soon[2J  Standup  ev]0;x\n");
  });

  it("prints readable text on a terminal", async () => {
    const r = run(["events", "get", "ev1"], () => jsonResponse(200, EVENT), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe(
      [
        "Standup",
        "When: 2026-10-09T14:00:00Z to 2026-10-09T14:15:00Z",
        "Join: https://meet.example/abc",
        "Organizer: ada@example.com",
        "Attendees:",
        "  Ada <ada@example.com> ACCEPTED",
        "Id: ev1_20261009T140000Z",
        "",
        "Daily sync",
        "",
      ].join("\n"),
    );
  });

  it("keeps the description's line breaks on a terminal and cleans each line", async () => {
    const description = "Agenda:\r\n- one\u001b[2J\n- two\u202e\n\tend";
    const r = run(["events", "get", "ev1"], () => jsonResponse(200, { ...EVENT, description }), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text.endsWith("Id: ev1_20261009T140000Z\n\nAgenda:\n- one[2J\n- two\n end\n")).toBe(true);
    const j = run(["events", "get", "ev1"], () => jsonResponse(200, { ...EVENT, description }));
    expect(await j.code).toBe(0);
    expect(JSON.parse(j.stdout.text).description).toBe(description);
  });

  it("exits 4 on 404", async () => {
    const r = run(["events", "get", "gone"], () => jsonResponse(404, { detail: "Not found." }));
    expect(await r.code).toBe(4);
  });

  it("refuses an id with a slash (exit 2, no request)", async () => {
    const r = run(["events", "get", "a/b"], () => jsonResponse(200, EVENT));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });
});

describe("nocal calendars list", () => {
  it("prints {items, next} with the curated calendar shape", async () => {
    const r = run(["calendars", "list"], (url) => {
      expect(url.pathname).toBe("/calendars/");
      return jsonResponse(200, page([CALENDAR], "https://api.nocal.app/calendars/?page=2"));
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({
      items: [
        {
          id: "0123456789abcdef0123456789abcdef",
          name: "Work",
          is_primary: true,
          time_zone: "America/New_York",
          color: "#4285f4",
          writeable: true,
          is_owned: true,
          calendar_account: "acc-1",
          remote_id: "ada@example.com",
        },
      ],
      next: encodeCursor(2, null),
    });
  });

  it("prints an empty list and text on a terminal", async () => {
    const a = run(["calendars", "list"], () => jsonResponse(200, page([])));
    expect(await a.code).toBe(0);
    expect(JSON.parse(a.stdout.text)).toEqual({ items: [], next: null });
    const b = run(["calendars", "list"], () => jsonResponse(200, page([CALENDAR])), true);
    expect(await b.code).toBe(0);
    expect(b.stdout.text).toBe("0123456789abcdef0123456789abcdef  Work  (primary)\n");
  });

  it("strips control characters from calendar ids on a terminal", async () => {
    const r = run(["calendars", "list"], () => jsonResponse(200, page([{ ...CALENDAR, id: "c\u001b[2J1" }])), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe("c[2J1  Work  (primary)\n");
  });

  it("exits 4 on a server error", async () => {
    const r = run(["calendars", "list"], () => jsonResponse(500, { detail: "Boom." }));
    expect(await r.code).toBe(4);
  });
});

describe("nocal events list --view and --no-expand", () => {
  const bounds = ["--from", "2026-10-09", "--to", "2026-10-09"];

  it.each([
    ["internal", "/calendars/primary/internal/"],
    ["external", "/calendars/primary/external/"],
  ])("--view %s reads %s and adds no view_details", async (view, path) => {
    const r = run(["events", "list", ...bounds, "--view", view], (url) => {
      expect(url.pathname).toBe(path);
      expect(url.searchParams.get("after")).toBe("2026-10-09T04:00:00.000Z");
      expect(url.searchParams.get("before")).toBe("2026-10-10T04:00:00.000Z");
      return jsonResponse(200, page([EVENT]));
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ items: [SUMMARY], next: null });
  });

  it("--no-expand reads the stored events", async () => {
    const r = run(["events", "list", ...bounds, "--no-expand", "--calendar", "cal1"], (url) => {
      expect(url.pathname).toBe("/calendars/cal1/events/");
      return jsonResponse(200, page([EVENT], "https://api.nocal.app/calendars/cal1/events/?page=2"));
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ items: [SUMMARY], next: encodeCursor(2, null) });
  });

  it("--view notable adds reasons and score, and shows the reasons on a terminal", async () => {
    const row = { event: EVENT, reasons: ["external", "new guests"], score: 7 };
    const a = run(["events", "list", ...bounds, "--view", "notable"], (url) => {
      expect(url.pathname).toBe("/calendars/primary/notable/");
      return jsonResponse(200, page([row]));
    });
    expect(await a.code).toBe(0);
    expect(JSON.parse(a.stdout.text).items).toEqual([{ ...SUMMARY, view_details: { reasons: ["external", "new guests"], score: 7 } }]);
    const b = run(["events", "list", ...bounds, "--view", "notable"], () => jsonResponse(200, page([row])), true);
    expect(await b.code).toBe(0);
    expect(b.stdout.text).toBe("2026-10-09 10:00  Standup  ev1_20261009T140000Z  (external, new guests)\n");
  });

  it("--view one-on-ones adds the participants and how often it repeats", async () => {
    const r = run(["events", "list", ...bounds, "--view", "one-on-ones"], (url) => {
      expect(url.pathname).toBe("/calendars/primary/one-on-ones/");
      return jsonResponse(200, page([{ event: EVENT, participants: EVENT.attendees, recurrence_frequency: "WEEKLY" }]));
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text).items[0].view_details).toEqual({
      participants: SUMMARY.attendees,
      recurrence_frequency: "WEEKLY",
    });
  });

  it("--view unanswered needs no bounds, sends no include_cancelled, and maps conflicts", async () => {
    const a = run(["events", "list", "--view", "unanswered", "--include-cancelled"], (url) => {
      expect(url.pathname).toBe("/calendars/primary/unresponded-rsvps/");
      expect(url.search).toBe("");
      return jsonResponse(200, page([{ event: EVENT, next_occurrence: "2026-10-09T14:00:00Z", conflicts: [EVENT] }]));
    });
    expect(await a.code).toBe(0);
    expect(JSON.parse(a.stdout.text).items[0].view_details).toEqual({ next_occurrence: "2026-10-09T14:00:00Z", conflicts: [SUMMARY] });
    const b = run(["events", "list", "--view", "unanswered", "--from", "2026-10-09"], (url) => {
      expect(url.searchParams.get("after")).toBe("2026-10-09T04:00:00.000Z");
      expect(url.searchParams.has("before")).toBe(false);
      return jsonResponse(200, page([{ event: EVENT, next_occurrence: "2026-10-09T14:00:00Z", conflicts: [EVENT] }]));
    }, true);
    expect(await b.code).toBe(0);
    expect(b.stdout.text).toBe("2026-10-09 10:00  Standup  ev1_20261009T140000Z  (1 conflict)\n");
  });

  it("--view recurring reads the API's bare array and adds the rates", async () => {
    const row = { event: EVENT, cancellation_rate: 0.25, acceptance_rate: 0.5, user_acceptance_rate: 1 };
    const r = run(["events", "list", "--view", "recurring"], (url) => {
      expect(url.pathname).toBe("/calendars/primary/recurring/");
      return jsonResponse(200, [row]);
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({
      items: [{ ...SUMMARY, view_details: { cancellation_rate: 0.25, acceptance_rate: 0.5, user_acceptance_rate: 1 } }],
      next: null,
    });
  });

  it.each([
    [["events", "list", "--view", "notable"]],
    [["events", "list", "--view", "external", "--from", "2026-10-09"]],
    [["events", "list", "--no-expand", "--to", "2026-10-09"]],
    [["events", "list", "--view", "recurring", "--from", "2026-10-09"]],
    [["events", "list", ...bounds, "--view", "notable", "--no-expand"]],
    [["events", "list", ...bounds, "--view", "everything"]],
    [["events", "list", "--view", "unanswered", "--from", "2026-10-10", "--to", "2026-10-09"]],
  ])("%j is a usage error (exit 2) with no request", async (argv) => {
    const r = run(argv, () => jsonResponse(200, page([])));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });
});

describe("nocal events get --many", () => {
  it("reads them in one batch request, in the order given, and marks the missing ones", async () => {
    const r = run(["events", "get", "--many", "ev1_20261009T140000Z", "gone"], (url, init) => {
      expect(url.pathname).toBe("/events/batch-get/");
      expect(init.method).toBe("POST");
      expect(JSON.parse(String(init.body))).toEqual({ event_ids: ["ev1_20261009T140000Z", "gone"] });
      return jsonResponse(200, {
        events: [
          { event_id: "gone", exists: false, event: null },
          { event_id: "ev1_20261009T140000Z", exists: true, event: EVENT },
        ],
      });
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({
      items: [
        { id: "ev1_20261009T140000Z", found: true, event: { ...SUMMARY, description: "Daily sync" } },
        { id: "gone", found: false, event: null },
      ],
      next: null,
    });
    expect(r.stderr.text).toBe("1 of 2 events were not found.\n");
  });

  it("prints one line per id on a terminal", async () => {
    const r = run(["events", "get", "--many", "ev1", "gone"], () =>
      jsonResponse(200, { events: [{ event_id: "ev1", exists: true, event: EVENT }] }),
    true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe("2026-10-09 10:00  Standup  ev1\ngone  (not found)\n");
  });

  it("refuses the whole batch when one id is bad (exit 2, no request)", async () => {
    const r = run(["events", "get", "--many", "ev1", "a/b"], () => jsonResponse(200, { events: [] }));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });

  it("exits 4 when the batch request fails", async () => {
    const r = run(["events", "get", "--many", "ev1", "ev2"], () => jsonResponse(500, { detail: "Boom." }));
    expect(await r.code).toBe(4);
  });

  it("prints the list shape for one id too, and reads it from any calendar", async () => {
    const r = run(["events", "get", "--many", "ev1"], (url) => {
      expect(url.pathname).toBe("/events/batch-get/");
      return jsonResponse(200, { events: [{ event_id: "ev1", exists: true, event: EVENT }] });
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({
      items: [{ id: "ev1", found: true, event: { ...SUMMARY, description: "Daily sync" } }],
      next: null,
    });
  });

  it("refuses more than one id without --many (exit 2, no request)", async () => {
    const r = run(["events", "get", "ev1", "ev2"], () => jsonResponse(200, { events: [] }));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
    expect(JSON.parse(r.stderr.text).error.message).toContain("--many");
  });
});

describe("nocal calendars get", () => {
  const OUT = {
    id: "0123456789abcdef0123456789abcdef",
    name: "Work",
    is_primary: true,
    time_zone: "America/New_York",
    color: "#4285f4",
    writeable: true,
    is_owned: true,
    calendar_account: "acc-1",
    remote_id: "ada@example.com",
  };

  it("reads the primary calendar without an id, with the list item shape", async () => {
    const r = run(["calendars", "get"], (url) => {
      expect(url.pathname).toBe("/calendars/primary/");
      return jsonResponse(200, CALENDAR);
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual(OUT);
  });

  it("reads a calendar by id and prints text on a terminal", async () => {
    const r = run(["calendars", "get", "a@b.c"], (url) => {
      expect(url.pathname).toBe("/calendars/a%40b.c/");
      return jsonResponse(200, CALENDAR);
    }, true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe(
      "Work  (primary)\nId: 0123456789abcdef0123456789abcdef\nProvider id: ada@example.com\nTime zone: America/New_York\nWriteable: yes\n",
    );
  });

  it("exits 4 when the calendar is not found", async () => {
    const r = run(["calendars", "get", "nope"], () => jsonResponse(404, { detail: "Not found." }));
    expect(await r.code).toBe(4);
  });

  it("strips control characters from the calendar id on a terminal", async () => {
    const r = run(["calendars", "get"], () => jsonResponse(200, { ...CALENDAR, id: "c\u001b[2J1" }), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toContain("\nId: c[2J1\n");
  });

  it("refuses a blank id (exit 2, no request)", async () => {
    const r = run(["calendars", "get", " "], () => jsonResponse(200, CALENDAR));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });
});
