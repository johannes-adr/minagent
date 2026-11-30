// Widgets: plain HTML that scripts on the server show on the kiosk (see src/frontend/talk.rs).
// The page treats it as untrusted: `sanitize` rebuilds it from a small whitelist (no scripts,
// styles, links or event handlers), and the only behaviour comes from three generic
// conventions: `<time data-countdown>`, `<time data-clock>` and `<button data-action>`.

const TIME = ["data-countdown", "data-clock", "datetime"];
/** The tags that may stay, and their attributes. */
const ALLOWED = {
  div: [], p: [], span: [], h1: [], h2: [], h3: [], ul: [], ol: [], li: [], strong: [], em: [], br: [],
  time: TIME,
  button: ["data-action"],
};
const VOID = new Set(["br"]);
/** Tags whose content goes with them. */
const DROP_CONTENT = new Set(["script", "style", "iframe", "object", "embed", "template", "noscript", "textarea", "title", "svg", "math"]);
const TIME_VALUE = /^[0-9TZ:.+\- ]{1,40}$/;
const NAME_VALUE = /^[A-Za-z0-9_.-]{1,40}$/;
const MAX_HTML = 16 * 1024;

const TOKEN = /<!--[\s\S]*?-->|<(\/?)([a-zA-Z][a-zA-Z0-9]*)((?:\s+[^\s"'<>/=]+(?:\s*=\s*(?:"[^"]*"|'[^']*'|[^\s"'<>`=]+))?)*)\s*\/?>|<|[^<]+/g;
const ATTRIBUTE = /([^\s"'<>/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'<>`=]+)))?/g;

/** The attributes of a tag that are allowed and have a harmless value, as ` name="value"`. */
function attributes(tag, raw) {
  let out = "";
  for (const [, name, a, b, c] of raw.matchAll(ATTRIBUTE)) {
    const key = name.toLowerCase();
    const value = a ?? b ?? c ?? "";
    if (!ALLOWED[tag].includes(key)) continue;
    if (!(key === "data-action" ? NAME_VALUE : TIME_VALUE).test(value)) continue;
    out += ` ${key}="${value}"`;
  }
  return out;
}

/** `html` rebuilt from the whitelist: other tags are dropped (their text stays), scripts and styles with their content. */
export function sanitize(html) {
  const text = String(html ?? "").slice(0, MAX_HTML);
  const open = [];
  let out = "";
  let skipping = null;
  for (const [token, closing, rawName, raw] of text.matchAll(TOKEN)) {
    const name = rawName?.toLowerCase();
    if (skipping) {
      if (closing && name === skipping) skipping = null;
      continue;
    }
    if (token.startsWith("<!--")) continue;
    if (!name) {
      out += token === "<" ? "&lt;" : token.replace(/>/g, "&gt;");
      continue;
    }
    if (DROP_CONTENT.has(name)) {
      if (!closing && !token.endsWith("/>")) skipping = name;
      continue;
    }
    if (!(name in ALLOWED)) continue;
    if (closing) {
      const at = open.lastIndexOf(name);
      if (at < 0) continue;
      out += open.splice(at).reverse().map((n) => `</${n}>`).join("");
    } else if (VOID.has(name)) {
      out += `<${name}>`;
    } else {
      open.push(name);
      out += `<${name}${attributes(name, raw ?? "")}>`;
    }
  }
  return out + open.reverse().map((n) => `</${n}>`).join("");
}

/** An ISO time or epoch milliseconds (or seconds) as milliseconds; `null` if it is neither. */
export function parseTime(value) {
  const text = String(value ?? "").trim();
  if (/^\d+$/.test(text)) return text.length <= 10 ? Number(text) * 1000 : Number(text);
  const parsed = Date.parse(text);
  return Number.isNaN(parsed) ? null : parsed;
}

const two = (n) => String(n).padStart(2, "0");

/** `mm:ss`, or `h:mm:ss` from an hour on; 00:00 once it is over. */
export function countdownText(target, now) {
  const seconds = Math.max(0, Math.ceil((target - now) / 1000));
  const [h, m, s] = [Math.floor(seconds / 3600), Math.floor((seconds % 3600) / 60), seconds % 60];
  return h > 0 ? `${h}:${two(m)}:${two(s)}` : `${two(m)}:${two(s)}`;
}

/** `HH:MM`, with the weekday in front if it is not today. */
export function clockText(target, now, locale) {
  const at = new Date(target);
  const time = `${two(at.getHours())}:${two(at.getMinutes())}`;
  const today = new Date(now);
  const sameDay = at.getFullYear() === today.getFullYear() && at.getMonth() === today.getMonth() && at.getDate() === today.getDate();
  return sameDay ? time : `${at.toLocaleDateString(locale, { weekday: "short" })} ${time}`;
}

/** Writes the current text into the countdowns and clocks below `root`; `offset` is how far the server's clock is ahead. */
export function tick(root, offset = 0, now = Date.now()) {
  const server = now + offset;
  for (const el of root.querySelectorAll("time[data-countdown]")) {
    const target = parseTime(el.getAttribute("data-countdown"));
    if (target !== null) el.textContent = countdownText(target, server);
  }
  for (const el of root.querySelectorAll("time[data-clock]")) {
    const target = parseTime(el.getAttribute("data-clock"));
    if (target !== null) el.textContent = clockText(target, server);
  }
}
