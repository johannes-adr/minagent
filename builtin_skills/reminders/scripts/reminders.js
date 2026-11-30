// Reminders on a voice device, built on the generic `schedule` and `device` globals of
// execute_javascript: a reminder is a scheduled call of `ring` that says the text and shows it
// with a "done" button until the user presses it.
//
// Called from a script:  remind, list, cancel, dismiss.
// Called later by the harness (not by the model):  ring, done.

const MODULE = "skill:reminders/scripts/reminders.js";
/// A reminder later than this was missed (the program was off): it says so.
const LATE_AFTER_SECONDS = 300;

const TEXT = {
  de: { title: "Erinnerung", done: "Erledigt", say: (text) => `Erinnerung: ${text}`, late: (text) => `Verspätete Erinnerung: ${text}` },
  en: { title: "Reminder", done: "Done", say: (text) => `Reminder: ${text}`, late: (text) => `Late reminder: ${text}` },
};
const words = (lang) => TEXT[lang] ?? TEXT.de;

const esc = (text) => String(text ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

/** Hides a widget; a missing device (the web chat) or widget is not an error. */
function hide(id) {
  try {
    device.hide(id);
  } catch (_) {}
}

/**
 * Reminds the user of `text` ("die Wäsche aufhängen") at `at`, a local time ("07:00" is the next
 * time the clock shows it, "2026-12-01T18:30" a date), or `in` seconds from now. `repeat` is
 * "daily", "weekdays" or "weekly:mo,fr" (needs `at`). `lang` is "de" (default) or "en".
 * Returns { id, text, due, repeat }.
 */
export function remind({ at, in: seconds, text, repeat, lang = "de" }) {
  if (!String(text ?? "").trim()) throw new Error("text is required");
  const id = schedule.call({ at, in: seconds, repeat, module: MODULE, fn: "ring", args: { text: String(text).trim(), lang } });
  const { due } = schedule.list({ module: MODULE }).find((j) => j.id === id);
  return { id, text: String(text).trim(), due, repeat: repeat ?? null };
}

/** The reminders that are set: [{ id, text, due, repeat }], soonest first. */
export function list() {
  return schedule
    .list({ module: MODULE })
    .filter((j) => j.fn === "ring")
    .map((j) => ({ id: j.id, text: j.args.text, due: j.due, repeat: j.repeat }));
}

/** Cancels the reminder `id` (also its widget if it is on the screen); whether there was one. */
export function cancel(id) {
  const found = schedule.cancel(id);
  hide(`reminder-${id}`);
  return found;
}

/**
 * Dismisses the reminders that are on the device's screen (the voice's "Erledigt"): hides their
 * widgets. No job is cancelled, so a repeating reminder keeps its next time. Returns the ids
 * of what was dismissed (empty if none was shown).
 */
export function dismiss() {
  return device
    .list()
    .filter((w) => w.id.startsWith("reminder-"))
    .map((w) => {
      hide(w.id);
      return w.id.slice("reminder-".length);
    });
}

/** Called when a reminder is due: says it and shows it until the user presses "done". */
export function ring({ text, lang }, { id, late }) {
  const t = words(lang);
  device.show({
    id: `reminder-${id}`,
    html: `<h2>${t.title}</h2><p>${esc(text)}</p><button data-action="done">${t.done}</button>`,
    module: MODULE,
    on: { done: "done" },
    args: { job: id },
  });
  device.say(late > LATE_AFTER_SECONDS ? t.late(text) : t.say(text));
}

/** Button "done" of the widget. */
export function done({ job }) {
  hide(`reminder-${job}`);
}
