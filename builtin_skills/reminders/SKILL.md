---
name: reminders
description: Sets reminders on the voice device the user is talking to, lists and cancels them. When due the device says the reminder out loud and shows it with a done button. Use when the user wants to be reminded of something, now-ish or at a time ("erinnere mich in einer Stunde an die Wäsche", "erinnere mich morgen um 8 an den Arzttermin", "jeden Montag Müll rausstellen").
compatibility: JavaScript module for the execute_javascript tool (not Node). Needs a voice device (the /talk page); in the web chat it uses the only device, if there is just one. No hosts, no secrets.
---

# Reminders

Everything is one `execute_javascript` call **without `hosts`** and without `writes` (this only
changes the agent itself, so it needs no approval). The device is the one you are talking
through. Answer afterwards with **one short sentence** ("Ich erinnere dich um acht an den
Arzttermin."), no details unless asked.

```js
import { remind, list, cancel, dismiss } from "skill:reminders/scripts/reminders.js";
console.log(JSON.stringify(remind({ in: 3600, text: "die Wäsche aufhängen" })));
```

| Call | Result |
|---|---|
| `remind({ at \| in, text, repeat?, lang? })` | `{ id, text, due, repeat }` |
| `list()` | `[{ id, text, due, repeat }]`, soonest first |
| `cancel(id)` | `true` if it existed |
| `dismiss()` | ids of the reminders that were on the screen, now hidden; `[]` if none. Cancels no job: a repeating reminder keeps its next time. |

- `text` is what the user wants to be reminded of, short and in their words, without "erinnere
  mich" ("die Wäsche aufhängen", "Zahnarzt anrufen"). It is spoken as "Erinnerung: <text>", so
  keep it a phrase, not a sentence to the user.
- `in` is seconds from now ("in einer Stunde" 3600, "in einer Viertelstunde" 900, "in zwei
  Stunden" 7200). `at` is a local time: `"18:30"` is the next time the clock shows it (today if
  still ahead, else tomorrow); a date needs the full form `"2026-12-01T08:00"`. Give exactly one
  of `in` and `at`. Use 24-hour time ("um 8 Uhr abends" is `"20:00"`; for "um 8" without a day
  part pick the next 8 o'clock that is still ahead, in the morning unless it makes no sense).
- German half hours count towards the next hour: "halb acht" is `"07:30"`, "viertel nach
  sieben" `"07:15"`, "viertel vor acht" `"07:45"`.
- A day: "morgen um 8" -> tomorrow's date from the current time line (given in brackets at the start
  of each request, `[Local time now: ...]`) plus `T08:00`; "am Freitag" -> the date of the next
  Friday. Do not guess the date.
- Repeating: `repeat: "daily"`, `"weekdays"` or `"weekly:mo,fr"` (days `mo di mi do fr sa so`),
  with `at`. The first time is the next one; it repeats until cancelled.
- At most a year ahead. `lang` is `"de"` (default) or `"en"`.
- To cancel "the reminder" without an id call `list()` first; one match: cancel it; several: ask
  which.
- Until it is due a reminder is listed in the widget **Demnächst** on the device (with the
  calendar's appointments, if the icloud-calendar agenda runs); nothing to do for that.
- A reminder stays on the screen until the user presses **Erledigt**. One that came due while the
  agent was off is said as late.
- When the user says "Erledigt", "Stopp", "Ist gut", "Danke" while a reminder is shown (or was
  just said), call `dismiss()`, **never `cancel()`**: it would delete a repeating reminder for good.
  Only an explicit "lösch die Erinnerung" or "nicht mehr erinnern" uses `cancel`. If `dismiss()`
  returns `[]`, nothing was shown: say so briefly.

If a call throws, tell the user briefly what is wrong and ask again; do not retry with guessed
values. In the web chat the only voice device is used; if there are several, the
call throws: ask on which device and pass `device: "<name>"`.
