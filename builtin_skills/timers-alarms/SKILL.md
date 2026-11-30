---
name: timers-alarms
description: Sets kitchen timers and alarm clocks (Wecker) on the voice device the user is talking to, lists and cancels them. The device shows a countdown or the alarm time and rings with a spoken message and a beep when it is due. Use when the user wants a timer, an alarm, to be woken, or to be told in a while ("stelle einen Timer auf 10 Minuten", "Wecker um 7", "wie lange läuft der Timer noch").
compatibility: JavaScript module for the execute_javascript tool (not Node). Needs a voice device (the /talk page); in the web chat it uses the only device, if there is just one. No hosts, no secrets.
---

# Timers and alarms

Everything is one `execute_javascript` call **without `hosts`** and without `writes` (this only
changes the agent itself, so it needs no approval). The module uses the `schedule` and `device`
globals; the device is the one you are talking through. Answer afterwards with **one short
sentence** ("Timer für zehn Minuten läuft.", "Wecker auf sieben Uhr gestellt."), no details unless
asked.

```js
import { startTimer, setAlarm, list, cancel, stopRinging, snoozeRinging } from "skill:timers-alarms/scripts/timers.js";
console.log(JSON.stringify(startTimer({ seconds: 600, label: "Nudeln" })));
```

| Call | Result |
|---|---|
| `startTimer({ seconds, label? , lang? })` | `{ id, label, seconds, due }`. The device shows a countdown with a cancel button. |
| `setAlarm({ at, label?, repeat?, lang? })` | `{ id, label, due, repeat }`. The device shows the alarm time. |
| `list()` | `[{ id, kind: "timer" \| "alarm", label, due, secondsLeft, repeat }]`, soonest first |
| `cancel(id)` | `true` if it existed. Also removes its widgets. |
| `stopRinging()` | `[{ id, kind, label }]` of what was ringing, now stopped; `[]` if nothing rang. Cancels no job: a repeating alarm keeps its next time. |
| `snoozeRinging(minutes?)` | Like `stopRinging()`, but it rings again in `minutes` (default 5). `[{ id, kind, label, due }]`. |

- `label` is optional; use the dish or thing the user names ("Nudeln", "Pizza"), without "Timer".
- `lang` is `"de"` (default) or `"en"`: the language of the words on the device and what it says
  when ringing. Pass `"en"` if the user speaks English.
- Several timers may run at the same time. To change one, `cancel` it and start a new one. To
  cancel "the timer" without an id, call `list()` first; if there is exactly one, cancel it, if
  there are several, ask which (by label).
- When it is due the device rings: a beep, a spoken message, and a widget with **Stopp** and
  **5 Min.** (snooze). The user may press them, and may also say it (see below). A timer or alarm
  that was missed (the agent was off) is only shown, not rung.

## While something rings (or just rang)

The beep goes quiet as soon as the user says the wake word, but the widget stays until you stop it.

- "Stopp", "Aus", "Ist gut", "Ich bin wach", "Danke", "Ruhe": call `stopRinging()`. **Never
  `cancel()` for this**: it would delete a repeating alarm for good.
- "Noch fünf Minuten", "später", "schlummern": call `snoozeRinging()` (`snoozeRinging(10)` for "noch
  zehn Minuten").
- Only an explicit "lösch den Wecker", "keinen Wecker mehr", "der Wecker soll nicht mehr klingeln"
  uses `cancel(id)` (find the id with `list()`).
- If the result is empty, nothing rings: say so briefly ("Es klingelt gerade nichts.").
- Answer with at most two words or one short sentence ("Okay.", "Bis gleich.").

```js
import { stopRinging } from "skill:timers-alarms/scripts/timers.js";
console.log(JSON.stringify(stopRinging()));
```

## Converting what the user says

The current local time and weekday are given in brackets at the start of each request
(`[Local time now: ...]`). Do not guess the date.

**Timers** need seconds: "eine Minute" 60, "zehn Minuten" 600, "eine Viertelstunde" /
"in einer Viertelstunde" 900, "eine halbe Stunde" 1800, "dreiviertel Stunde" 2700, "anderthalb
Stunden" 5400, "eine Stunde und zehn Minuten" 4200, "90 Sekunden" 90. Round to whole seconds.

**Alarms** need `at`:

- "um 7" / "um sieben Uhr" / "um 7 Uhr 15" -> `"07:00"` / `"07:15"`: a bare `HH:MM` is the next
  time the clock shows it (today if still ahead, else tomorrow). Use 24-hour time: "um 7 Uhr
  abends" is `"19:00"`; when an alarm is for the morning ("weck mich um 6") it is `"06:00"`.
- German half hours count towards the next hour: "halb acht" is `"07:30"`, "viertel nach
  sieben" `"07:15"`, "viertel vor acht" `"07:45"`, "dreiviertel acht" `"07:45"`.
- A day: "morgen um 7" -> tomorrow's date from the current time line plus `T07:00`, e.g.
  `"2026-12-01T07:00"`; "Samstag um 9" -> the date of the next Saturday. Dates are local time.
- Repeating: "jeden Tag um 7" `repeat: "daily"`, "werktags um 6:30" `repeat: "weekdays"`, "jeden
  Montag und Freitag um 8" `repeat: "weekly:mo,fr"` (days `mo di mi do fr sa so`). A repeating
  alarm rings again after each ring, until cancelled. The first time is the next one.
- At most a year ahead.

Examples:

```js
import { setAlarm } from "skill:timers-alarms/scripts/timers.js";
console.log(JSON.stringify(setAlarm({ at: "06:30", repeat: "weekdays", label: "Arbeit" })));
```

```js
import { list, cancel } from "skill:timers-alarms/scripts/timers.js";
const timers = list();
console.log(JSON.stringify(timers));
if (timers.length === 1) cancel(timers[0].id);
```

If a call throws, tell the user briefly what is wrong ("Das habe ich nicht verstanden") and ask
again; do not retry with guessed values. In the web chat the only voice device is used; if there are several, the
call throws: ask on which device and pass `device: "<name>"`.
