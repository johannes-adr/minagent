---
name: icloud-calendar
description: Reads and adds appointments in the user's iCloud (Apple) calendars over CalDAV, and shows the next ones on the voice device in the widget "Demnächst". Use when the user asks what is planned ("was steht heute an?", "habe ich morgen Termine?", "wann ist der Zahnarzt?") or wants an appointment entered or deleted ("trag mir Freitag 15 Uhr Zahnarzt ein").
compatibility: JavaScript module for the execute_javascript tool (not Node). Needs the secret ICLOUD (Apple ID with an app-specific password) and its two hosts; adding or deleting needs writes. Uses the reminders skill for the widget.
---

# iCloud calendar

Every call is one `execute_javascript` call with `hosts: ["caldav.icloud.com", "<pNN>-caldav.icloud.com"]`
(both hosts of the secret: the first is the login, the second keeps the calendars; the user's
setting `javascript.allowed_hosts` has them, take them from there or from `setup()`). Reading
needs no `writes`; `addEvent` and `deleteEvent` need `writes: true`.

```js
import { events } from "skill:icloud-calendar/scripts/calendar.js";
console.log(JSON.stringify(await events({ days: 2 })));
```

| Call | Result |
|---|---|
| `events({ from?, days = 7, calendars? })` | `[{ title, start, end, allDay, location, calendar, url }]`, soonest first, repeating ones expanded; times are ISO (UTC). Without `calendars` only the shown calendars |
| `calendars()` | `[{ name, url, color }]` |
| `addEvent({ title, start, end?, calendar?, location?, alarmMinutes? })` | `{ title, start, end, allDay, calendar, url }`; writes. Without `calendar` the default one; if none is set it throws: ask the user for one |
| `preferences()` | `{ show, default, calendars: [{ name, shown, isDefault }] }` |
| `setPreferences({ show?, default? })` | changes them (only what is given) and returns `preferences()`; no `writes` needed |
| `deleteEvent(url)` | `true`; writes. `url` from `events` |
| `showAgenda({ days = 2, limit = 4, every = 15 })` | the widget "Demnächst" on the device, refreshed every 15 minutes |
| `stopAgenda()` | the widget only shows reminders again (or disappears) |
| `setup()` | checks the login: `{ host, secretHosts, calendars }` |

- `start` is a local time `"2026-12-04T15:00"` or a date `"2026-12-04"` (all day). Take the date
  from the time line at the start of the request (`[Local time now: ...]`); do not guess it.
  Without an end an appointment lasts an hour. `calendar` is a name from `calendars()`; without
  it the first calendar is used.
- **Preferences** (`work/.calendar.json`): `show` is the list of calendars that are read and
  shown in "Demnächst" (`[]` or `"all"`: all), `default` the calendar new events go to. Without a
  default, `addEvent` refuses: ask the user which calendar it should be, save it with
  `setPreferences({ default })` and add the event then (a calendar the user names for this one
  event is fine too). "Zeig mir nur noch Johannes und Work" -> `setPreferences({ show: ["Johannes",
  "Work"] })`; "neue Termine in Johannes" -> `setPreferences({ default: "Johannes" })`; "welche
  Kalender gibt es / zeigst du?" -> `preferences()`. A name the user says only roughly: match it
  to `calendars` and ask if it is unclear. A calendar that is not shown can still be read or
  written by naming it.
- `alarmMinutes` adds a notification on the user's Apple devices. A reminder that the voice
  device should say out loud is the reminders skill instead (or both, if the user wants).
- To delete "the appointment", find it with `events` first; several matches: ask which.
- Apple's Reminders app (to-dos) is not reachable this way.

## Setup (once)

1. The user creates an app-specific password: appleid.apple.com → Anmeldung und Sicherheit →
   App-spezifische Passwörter. Never ask for the normal Apple ID password.
2. `.env`: `AGENT_SECRET_ICLOUD=caldav.icloud.com Basic <base64 of appleid:password>` (the user
   makes the base64 with `printf '%s' 'appleid@example.com:abcd-efgh-ijkl-mnop' | base64`).
3. Call `setup()` with `hosts: ["caldav.icloud.com"]`: it names the second host. The secret
   becomes `caldav.icloud.com,<host> Basic ...`; both hosts go into `javascript.allowed_hosts`.

## Answering

Read appointments in one or two short spoken sentences: time and title, "heute", "morgen" or
the weekday, no dates in numbers unless asked, no URLs. After `addEvent` confirm in one
sentence ("Ich habe Zahnarzt am Freitag um 15 Uhr eingetragen."). If a call throws, say briefly
what is wrong; do not retry with guessed values.
