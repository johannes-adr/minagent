// Timers and alarms on a voice device, built on the generic `schedule` and `device` globals of
// execute_javascript. Nothing here is known to the harness: a timer is a scheduled call of
// `ring` plus a countdown widget on the device.
//
// Called from a script:  startTimer, setAlarm, list, cancel, stopRinging, snoozeRinging.
// Called later by the harness (not by the model):  ring, stop, snooze, cancelWidget.

const MODULE = "skill:timers-alarms/scripts/timers.js";
/// How long "snooze" waits.
const SNOOZE_SECONDS = 300;
/// A call that is later than this was missed (the program was off): it is shown, not rung.
const MISSED_AFTER_SECONDS = 300;

const TEXT = {
  de: {
    timer: "Timer",
    alarm: "Wecker",
    cancel: "Abbrechen",
    stop: "Stopp",
    snooze: "5 Min.",
    ok: "Okay",
    over: "Die Zeit ist um",
    missed: "Verpasst",
    snoozed: "Schlummern",
    sayTimer: (label) => (label ? `Der Timer ${label} ist abgelaufen.` : "Der Timer ist abgelaufen."),
    sayAlarm: (label) => (label ? `Wecker: ${label}.` : "Der Wecker klingelt."),
  },
  en: {
    timer: "Timer",
    alarm: "Alarm",
    cancel: "Cancel",
    stop: "Stop",
    snooze: "5 min",
    ok: "OK",
    over: "Time is up",
    missed: "Missed",
    snoozed: "Snoozing",
    sayTimer: (label) => (label ? `The ${label} timer is done.` : "The timer is done."),
    sayAlarm: (label) => (label ? `Alarm: ${label}.` : "The alarm is ringing."),
  },
};
const words = (lang) => TEXT[lang] ?? TEXT.de;

const esc = (text) => String(text ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
const title = (kind, label, lang) => `<h2>${esc(label || words(lang)[kind])}</h2>`;

/** Hides a widget; a missing device (the web chat) or widget is not an error. */
function hide(id) {
  try {
    device.hide(id);
  } catch (_) {}
}

const job = (id) => schedule.list({ module: MODULE }).find((j) => j.id === id);

/** Shows the widget of the new job `id`; if that fails (no device), the job goes again, so it never rings unseen. */
function shown(id, show) {
  try {
    show();
  } catch (error) {
    schedule.cancel(id);
    throw error;
  }
}

function timerWidget(id, { label, lang }, dueIso) {
  device.show({
    id: `timer-${id}`,
    html: `${title("timer", label, lang)}<p><time data-countdown="${dueIso}"></time></p><button data-action="cancel">${words(lang).cancel}</button>`,
    module: MODULE,
    on: { cancel: "cancelWidget" },
    args: { job: id },
  });
}

function alarmWidget(id, { label, lang }, dueIso) {
  device.show({
    id: `alarm-${id}`,
    html: `${title("alarm", label, lang)}<p><time data-clock="${dueIso}"></time></p><button data-action="cancel">${words(lang).cancel}</button>`,
    module: MODULE,
    on: { cancel: "cancelWidget" },
    args: { job: id },
  });
}

/**
 * Starts a timer of `seconds` with an optional `label` ("Nudeln"); the device shows a countdown
 * and rings when it is over. `lang` is "de" (default) or "en", the language of the device's words.
 * Returns { id, label, seconds, due }.
 */
export function startTimer({ seconds, label = "", lang = "de" }) {
  seconds = Math.round(Number(seconds));
  if (!(seconds > 0)) throw new Error("seconds must be a number above 0");
  const args = { kind: "timer", label, lang };
  const id = schedule.call({ in: seconds, module: MODULE, fn: "ring", args });
  const due = new Date(Date.now() + seconds * 1000).toISOString();
  shown(id, () => timerWidget(id, args, due));
  return { id, label, seconds, due };
}

/**
 * Sets an alarm at `at`, a local time: "07:00" is the next time the clock shows it,
 * "2026-12-01T07:00" a date. `repeat` is "daily", "weekdays" or "weekly:mo,fr" (the alarm then
 * rings again and again). Returns { id, label, due, repeat }.
 */
export function setAlarm({ at, label = "", repeat, lang = "de" }) {
  const args = { kind: "alarm", label, lang };
  const id = schedule.call({ at, repeat, module: MODULE, fn: "ring", args });
  const { due } = job(id);
  shown(id, () => alarmWidget(id, args, due));
  return { id, label, due, repeat: repeat ?? null };
}

/** The timers and alarms that are set: [{ id, kind, label, due, secondsLeft, repeat }], soonest first. */
export function list() {
  return schedule
    .list({ module: MODULE })
    .filter((j) => j.fn === "ring")
    .map((j) => ({
      id: j.id,
      kind: j.args.kind,
      label: j.args.label,
      due: j.due,
      secondsLeft: Math.max(0, Math.round((j.dueMs - Date.now()) / 1000)),
      repeat: j.repeat,
    }));
}

/** Cancels the timer or alarm `id`; whether there was one. */
export function cancel(id) {
  const found = schedule.cancel(id);
  for (const prefix of ["timer", "alarm", "ring"]) hide(`${prefix}-${id}`);
  return found;
}

/** The ringing widgets of this device: [{ id, job, args }]. */
function ringing() {
  return device
    .list()
    .filter((w) => w.id.startsWith("ring-"))
    .map((w) => ({ id: w.id, job: w.id.slice("ring-".length), args: w.args ?? {} }));
}

/**
 * Stops whatever rings on the device (the voice's "Stopp"): hides every ringing widget. No job is
 * cancelled, so a repeating alarm keeps its next time. Returns [{ id, kind, label }] of what was
 * stopped (empty if nothing rang).
 */
export function stopRinging() {
  return ringing().map(({ id, job, args }) => {
    hide(id);
    return { id: job, kind: args.kind ?? null, label: args.label ?? "" };
  });
}

/**
 * Like the "snooze" button for everything that rings: it stops, and rings again in `minutes`
 * (default 5). Returns [{ id, kind, label, due }] of the new timers (empty if nothing rang).
 */
export function snoozeRinging(minutes = 5) {
  const seconds = Math.round(Number(minutes) * 60);
  if (!(seconds > 0)) throw new Error("minutes must be a number above 0");
  return ringing().map(({ id, job, args }) => {
    hide(id);
    const { kind, label = "", lang } = args;
    const again = schedule.call({ in: seconds, module: MODULE, fn: "ring", args: { kind: "timer", label, lang } });
    const due = new Date(Date.now() + seconds * 1000).toISOString();
    timerWidget(again, { label: label || words(lang)[kind] || words(lang).snoozed, lang }, due);
    return { id: again, kind: kind ?? null, label, due };
  });
}

/** Called when a timer or alarm is due: rings (or, if it was missed, only shows it). */
export function ring(args, { id, late }) {
  const { kind, label, lang } = args;
  const t = words(lang);
  hide(`timer-${id}`);
  // A repeating alarm stays: show its next time.
  const next = kind === "alarm" ? job(id) : null;
  if (next) alarmWidget(id, args, next.due);
  else hide(`alarm-${id}`);
  if (late > MISSED_AFTER_SECONDS) {
    device.show({
      id: `ring-${id}`,
      html: `${title(kind, label, lang)}<p>${t.missed}</p><button data-action="stop">${t.ok}</button>`,
      module: MODULE,
      on: { stop: "stop" },
      args: { job: id },
    });
    return;
  }
  device.show({
    id: `ring-${id}`,
    html: `${title(kind, label, lang)}<p>${kind === "alarm" ? t.alarm : t.over}</p><button data-action="stop">${t.stop}</button><button data-action="snooze">${t.snooze}</button>`,
    module: MODULE,
    on: { stop: "stop", snooze: "snooze" },
    args: { job: id, kind, label, lang },
    alarm: true,
  });
  device.say(kind === "alarm" ? t.sayAlarm(label) : t.sayTimer(label));
}

/** Button "stop" of the ringing widget. */
export function stop({ job: id }) {
  hide(`ring-${id}`);
}

/** Button "snooze" of the ringing widget: rings again after five minutes. */
export function snooze({ job: id, kind, label, lang }) {
  hide(`ring-${id}`);
  const args = { kind: "timer", label, lang };
  const again = schedule.call({ in: SNOOZE_SECONDS, module: MODULE, fn: "ring", args });
  timerWidget(again, { label: label || words(lang)[kind] || words(lang).snoozed, lang }, new Date(Date.now() + SNOOZE_SECONDS * 1000).toISOString());
}

/** Button "cancel" of a countdown or alarm widget. */
export function cancelWidget({ job: id }) {
  cancel(id);
}
