// The user's iCloud calendars over CalDAV, with an app-specific password in the secret ICLOUD
// (`AGENT_SECRET_ICLOUD=caldav.icloud.com,pNN-caldav.icloud.com Basic <base64 of appleid:password>`).
// iCloud logs in on caldav.icloud.com and keeps the calendars on a partition host (pNN-…),
// which the secret must list too; `setup()` says which one it is.
//
// The device widget "Demnächst" shows the next appointments together with the reminders of the
// `reminders` skill (which draws it, from the appointments this module fetched last): both are
// something at a time.
//
// Which calendars are shown and which one gets new events is in `work/.calendar.json`
// ({ "show": ["Johannes", "Work"], "default": "Johannes" }; `show` missing or empty: all).
//
// Called from a script:  setup, calendars, events, addEvent, deleteEvent, showAgenda, stopAgenda,
//                        preferences, setPreferences.
// Called later by the harness (not by the model):  refreshAgenda.

import { drawUpcoming } from "skill:reminders/scripts/reminders.js";

const MODULE = "skill:icloud-calendar/scripts/calendar.js";
const LOGIN = "caldav.icloud.com";
const SECRET = "ICLOUD";

// ---- WebDAV -----------------------------------------------------------------------------

async function dav(method, url, body, { depth, headers = {} } = {}) {
  const response = await fetch(url, {
    method,
    secret: SECRET,
    headers: { "Content-Type": "application/xml; charset=utf-8", ...(depth != null ? { Depth: String(depth) } : {}), ...headers },
    body,
  });
  if (response.status === 401) throw new Error("iCloud refused the login: check AGENT_SECRET_ICLOUD (Apple ID and app-specific password)");
  if (response.status >= 300 && response.status < 400) {
    throw new Error(`iCloud redirects ${method} ${url} to ${response.headers.location ?? "?"}`);
  }
  if (!response.ok) throw new Error(`iCloud answered HTTP ${response.status} to ${method} ${url}`);
  return response.text();
}

const decode = (text) => text.replace(/<!\[CDATA\[([\s\S]*?)\]\]>/g, "$1")
  .replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&apos;/g, "'").replace(/&#13;/g, "\r").replace(/&#10;/g, "\n").replace(/&amp;/g, "&");

/** The text of the first element `name` (any namespace prefix) in `xml`, or "". */
function tag(xml, name) {
  const match = new RegExp(`<(?:[\\w-]+:)?${name}(?:\\s[^>]*)?>([\\s\\S]*?)</(?:[\\w-]+:)?${name}>`, "i").exec(xml);
  return match ? decode(match[1].trim()) : "";
}

/** The `<response>` parts of a multistatus answer. */
const responses = (xml) => xml.split(/<(?:[\w-]+:)?response[\s>]/i).slice(1);

/** `href` (maybe a path, maybe with :443) as an https URL on `host`. */
function absolute(href, host) {
  const url = /^https?:/i.test(href) ? href : `https://${host}${href}`;
  return url.replace(/^(https:\/\/[^/:]+):443/, "$1");
}

const hostOf = (url) => /^https?:\/\/([^/:]+)/i.exec(url)?.[1]?.toLowerCase() ?? "";

let home = null;

/** The URL of the calendar home (https://pNN-caldav.icloud.com/<id>/calendars/). */
async function calendarHome() {
  // The agenda's job remembers it, which saves two requests on every refresh.
  home ??= schedule.list({ module: MODULE }).find((j) => j.fn === "refreshAgenda")?.args.home ?? null;
  if (home) return home;
  const principalXml = await dav("PROPFIND", `https://${LOGIN}/`, `<d:propfind xmlns:d="DAV:"><d:prop><d:current-user-principal/></d:prop></d:propfind>`, { depth: 0 });
  const principal = tag(tag(principalXml, "current-user-principal"), "href");
  if (!principal) throw new Error("iCloud did not name the user's principal");
  const homeXml = await dav("PROPFIND", absolute(principal, LOGIN), `<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><c:calendar-home-set/></d:prop></d:propfind>`, { depth: 0 });
  const href = tag(tag(homeXml, "calendar-home-set"), "href");
  if (!href) throw new Error("iCloud did not name the calendar home");
  home = absolute(href, LOGIN);
  return home;
}

/** Checks the login and names the partition host the secret and the hosts must contain. */
export async function setup() {
  const url = await calendarHome();
  const host = hostOf(url);
  return { home: url, host, secretHosts: `${LOGIN},${host}`, calendars: (await calendars()).map((c) => c.name) };
}

/** The calendars with events: [{ name, url, color }]. */
export async function calendars() {
  const base = await calendarHome();
  const xml = await dav("PROPFIND", base, `<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:a="http://apple.com/ns/ical/"><d:prop><d:displayname/><d:resourcetype/><c:supported-calendar-component-set/><a:calendar-color/></d:prop></d:propfind>`, { depth: 1 });
  const host = hostOf(base);
  return responses(xml)
    .filter((r) => /<(?:[\w-]+:)?calendar[\s/>]/i.test(tag(r, "resourcetype")) && /name=["']VEVENT["']/i.test(r))
    .map((r) => ({ name: tag(r, "displayname"), url: absolute(tag(r, "href"), host), color: tag(r, "calendar-color").slice(0, 7) }));
}

// ---- iCalendar ----------------------------------------------------------------------------

const pad = (n, w = 2) => String(n).padStart(w, "0");

/** An iCalendar date or date-time as { date, allDay }. Floating and TZID times are read as local time. */
function icsTime(value, params) {
  const m = /^(\d{4})(\d{2})(\d{2})(?:T(\d{2})(\d{2})(\d{2})(Z?))?$/.exec(value.trim());
  if (!m) return null;
  const [, y, mo, d, h, mi, s, z] = m;
  if (h === undefined || /VALUE=DATE(?!-)/i.test(params)) return { date: new Date(+y, mo - 1, +d), allDay: true };
  if (z) return { date: new Date(Date.UTC(+y, mo - 1, +d, +h, +mi, +s)), allDay: false };
  return { date: new Date(+y, mo - 1, +d, +h, +mi, +s), allDay: false };
}

const unescapeText = (t) => t.replace(/\\n/gi, "\n").replace(/\\([,;\\])/g, "$1");

/** The VEVENTs of an iCalendar text: [{ title, start, end, allDay, location, uid }]. */
export function parseEvents(ics) {
  const lines = ics.replace(/\r?\n[ \t]/g, "").split(/\r?\n/);
  const out = [];
  let event = null;
  for (const line of lines) {
    if (line === "BEGIN:VEVENT") event = {};
    else if (line === "END:VEVENT" && event) {
      if (event.start) out.push(event);
      event = null;
    } else if (event) {
      const colon = line.indexOf(":");
      if (colon < 0) continue;
      const [name, ...params] = line.slice(0, colon).split(";");
      const value = line.slice(colon + 1);
      const p = params.join(";");
      if (name === "SUMMARY") event.title = unescapeText(value);
      else if (name === "LOCATION") event.location = unescapeText(value);
      else if (name === "UID") event.uid = value;
      else if (name === "DTSTART") {
        const t = icsTime(value, p);
        if (t) Object.assign(event, { start: t.date, allDay: t.allDay });
      } else if (name === "DTEND") event.end = icsTime(value, p)?.date;
    }
  }
  return out.map((e) => ({ title: e.title ?? "", start: e.start, end: e.end ?? e.start, allDay: !!e.allDay, location: e.location ?? "", uid: e.uid ?? "" }));
}

const utc = (d) => `${d.getUTCFullYear()}${pad(d.getUTCMonth() + 1)}${pad(d.getUTCDate())}T${pad(d.getUTCHours())}${pad(d.getUTCMinutes())}${pad(d.getUTCSeconds())}Z`;

/** A local time ("2026-12-02T15:00", "2026-12-02") or ISO time as a Date. */
function when(text) {
  const s = String(text ?? "").trim();
  const day = /^(\d{4})-(\d{2})-(\d{2})$/.exec(s);
  const date = day ? new Date(+day[1], day[2] - 1, +day[3]) : new Date(s);
  if (Number.isNaN(date.getTime())) throw new Error(`not a time: ${JSON.stringify(text)} (use e.g. 2026-12-02T15:00)`);
  return date;
}

// ---- preferences ---------------------------------------------------------------------------

const PREFERENCES = ".calendar.json";

/** What `work/.calendar.json` says: { show: [names] (empty: all), default: name or null }. */
function stored() {
  try {
    if (!fs.exists(PREFERENCES)) return { show: [], default: null };
    const data = JSON.parse(fs.readText(PREFERENCES));
    const show = Array.isArray(data.show) ? data.show.filter((n) => typeof n === "string" && n.trim()) : [];
    return { show, default: typeof data.default === "string" && data.default.trim() ? data.default : null };
  } catch (error) {
    throw new Error(`${PREFERENCES} is not valid JSON: ${error.message}`);
  }
}

/** The calendar of `all` named `name` (case does not matter), or an error naming the others. */
function named(all, name) {
  const found = all.find((c) => c.name.toLowerCase() === String(name).trim().toLowerCase());
  if (!found) throw new Error(`no calendar named ${JSON.stringify(name)}; there are: ${all.map((c) => c.name).join(", ")}`);
  return found;
}

/**
 * The preferences and the calendars: { show, default, calendars: [{ name, shown, isDefault }] }.
 * `show` empty means all are shown; without `default` no event is added unless a calendar is named.
 */
export async function preferences() {
  const all = await calendars();
  const { show, default: fallback } = stored();
  const shown = (c) => !show.length || show.some((n) => n.toLowerCase() === c.name.toLowerCase());
  const target = defaultCalendar(all, { show, default: fallback });
  return {
    show,
    default: fallback,
    calendars: all.map((c) => ({ name: c.name, shown: shown(c), isDefault: c === target })),
  };
}

/**
 * Changes the preferences: `show` (names; [] or "all" for all), `default` (a name; null for
 * none). Only what is given changes; names are checked against the calendars. Returns
 * `preferences()`. Writes only `work/.calendar.json` (no `writes` needed).
 */
export async function setPreferences({ show, default: fallback } = {}) {
  const all = await calendars();
  const next = stored();
  if (show !== undefined) next.show = show === "all" || show === null ? [] : [].concat(show).map((n) => named(all, n).name);
  if (fallback !== undefined) next.default = fallback === null ? null : named(all, fallback).name;
  fs.writeText(PREFERENCES, `${JSON.stringify(next, null, 2)}\n`);
  // The widget follows at once if it runs (it needs the network).
  await refreshShown();
  return preferences();
}

/** The default calendar, if one is set and exists. */
function defaultCalendar(all, { default: fallback }) {
  return fallback ? all.find((c) => c.name.toLowerCase() === fallback.toLowerCase()) ?? null : null;
}

// ---- events -------------------------------------------------------------------------------

/** Picks calendars by name (case does not matter); without names the shown ones (preferences). */
async function chosen(names) {
  const all = await calendars();
  if (names?.length) return names.map((n) => named(all, n));
  const { show } = stored();
  if (!show.length) return all;
  const found = all.filter((c) => show.some((n) => n.toLowerCase() === c.name.toLowerCase()));
  return found.length ? found : all;
}

/**
 * The events from `from` (default now) for `days` days (default 7), soonest first, repeating
 * ones expanded: [{ title, start, end, allDay, location, calendar, url }] with ISO times.
 * `calendars` names the calendars to read; without it the shown ones (see `preferences`).
 */
export async function events({ from, days = 7, calendars: names } = {}) {
  const start = from ? when(from) : new Date();
  const end = new Date(start.getTime() + Math.max(1, Math.min(366, Number(days) || 7)) * 86400000);
  const range = `start="${utc(start)}" end="${utc(end)}"`;
  const body = `<c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><c:calendar-data><c:expand ${range}/></c:calendar-data></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:time-range ${range}/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>`;
  const out = [];
  for (const calendar of await chosen(names)) {
    const xml = await dav("REPORT", calendar.url, body, { depth: 1 });
    const host = hostOf(calendar.url);
    for (const r of responses(xml)) {
      const url = absolute(tag(r, "href"), host);
      for (const e of parseEvents(tag(r, "calendar-data"))) {
        if (e.end < start && !(e.allDay && e.end.getTime() === e.start.getTime())) continue;
        out.push({ ...e, start: e.start.toISOString(), end: e.end.toISOString(), calendar: calendar.name, url });
      }
    }
  }
  return out.sort((a, b) => a.start.localeCompare(b.start));
}

const icsText = (t) => String(t ?? "").replace(/\\/g, "\\\\").replace(/\n/g, "\\n").replace(/([,;])/g, "\\$1");

/**
 * Adds an event to `calendar` (by name; default the default calendar of the preferences; without
 * one it throws, asking to ask the user for it): `title`, `start` (local time
 * "2026-12-02T15:00", or a date "2026-12-02" for all day), `end` (default an hour later, or the
 * next day), `location`, `alarmMinutes` (a notification on the user's Apple devices so many
 * minutes before). Needs `writes: true`. Returns { title, start, end, calendar, url }.
 */
export async function addEvent({ calendar, title, start, end, location = "", alarmMinutes } = {}) {
  if (!String(title ?? "").trim()) throw new Error("title is required");
  const all = await calendars();
  const fallback = stored().default;
  if (!calendar && !fallback) {
    throw new Error(
      `no default calendar is set, so nothing was added: ask the user which calendar new appointments should go to (there are: ${all.map((c) => c.name).join(", ")}), save it with setPreferences({ default: "<name>" }) and add the appointment again`,
    );
  }
  const target = calendar ? named(all, calendar) : named(all, fallback);
  const allDay = /^\d{4}-\d{2}-\d{2}$/.test(String(start).trim());
  const from = when(start);
  const to = end ? when(end) : new Date(from.getTime() + (allDay ? 86400000 : 3600000));
  const uid = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}@minagent`;
  const date = (d) => `${d.getFullYear()}${pad(d.getMonth() + 1)}${pad(d.getDate())}`;
  const alarm = Number(alarmMinutes) > 0
    ? ["BEGIN:VALARM", "ACTION:DISPLAY", `DESCRIPTION:${icsText(title)}`, `TRIGGER:-PT${Math.round(Number(alarmMinutes))}M`, "END:VALARM"]
    : [];
  const ics = [
    "BEGIN:VCALENDAR", "VERSION:2.0", "PRODID:-//minagent//calendar//DE", "BEGIN:VEVENT",
    `UID:${uid}`, `DTSTAMP:${utc(new Date())}`,
    allDay ? `DTSTART;VALUE=DATE:${date(from)}` : `DTSTART:${utc(from)}`,
    allDay ? `DTEND;VALUE=DATE:${date(to)}` : `DTEND:${utc(to)}`,
    `SUMMARY:${icsText(title.trim())}`, ...(location ? [`LOCATION:${icsText(location)}`] : []),
    ...alarm, "END:VEVENT", "END:VCALENDAR", "",
  ].join("\r\n");
  const url = `${target.url.replace(/\/?$/, "/")}${encodeURIComponent(uid)}.ics`;
  await dav("PUT", url, ics, { headers: { "Content-Type": "text/calendar; charset=utf-8", "If-None-Match": "*" } });
  await refreshShown();
  return { title: title.trim(), start: from.toISOString(), end: to.toISOString(), allDay, calendar: target.name, url };
}

/** Deletes the event at `url` (from `events`). Needs `writes: true`. */
export async function deleteEvent(url) {
  if (!String(url).startsWith("https://") || !/caldav\.icloud\.com\//.test(url)) throw new Error("url must be an event url from events()");
  await dav("DELETE", url, null);
  await refreshShown();
  return true;
}

// ---- the device widget ---------------------------------------------------------------------

const agendaJobs = () => schedule.list({ module: MODULE }).filter((j) => j.fn === "refreshAgenda");

/** Whether "Demnächst" runs with appointments. */
export const agendaRunning = () => agendaJobs().length > 0;

/** Fetches the appointments, plans the next refresh with them as its cache and draws. */
async function refresh(args, name) {
  const fetched = await events({ days: args.days, calendars: args.calendars });
  const cache = fetched.map(({ title, start, end, allDay }) => ({ title, start, end, allDay }));
  for (const job of agendaJobs()) schedule.cancel(job.id);
  schedule.call({ in: args.every * 60, module: MODULE, fn: "refreshAgenda", args: { ...args, cache, home }, device: name });
  drawUpcoming();
}

/**
 * Shows "Demnächst" on the voice device: the next `limit` (default 4) appointments and
 * reminders of the next `days` (default 2), appointments fetched again every `every` minutes
 * (default 15). Calling it again (init.js on every connect) shows the last appointments at once
 * and fetches them again.
 */
export async function showAgenda({ days = 2, limit = 4, every = 15, calendars: names, device: name } = {}) {
  // What the last refresh fetched is on the screen at once; then it is fetched again.
  drawUpcoming();
  await refresh({ days, limit, every: Math.max(5, Number(every) || 15), calendars: names ?? null }, name);
  return true;
}

/** Removes "Demnächst" from the screen and stops refreshing it. */
export function stopAgenda() {
  for (const job of agendaJobs()) schedule.cancel(job.id);
  drawUpcoming(); // the reminders alone, or nothing
}

/** Called by the scheduler. A failed fetch (no network) keeps the old appointments. */
export async function refreshAgenda(args) {
  try {
    await refresh(args);
  } catch (error) {
    if (!agendaRunning()) schedule.call({ in: args.every * 60, module: MODULE, fn: "refreshAgenda", args });
    drawUpcoming();
    throw error;
  }
}

/** After a change of the calendar: fetch again if the widget is shown. */
async function refreshShown() {
  const job = agendaJobs()[0];
  if (job) await refresh(job.args).catch(() => {});
}
