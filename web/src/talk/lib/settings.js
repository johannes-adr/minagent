// What the kiosk remembers across restarts: the device token and the wake word settings.
// `localStorage` can be missing or throw (private windows, blocked site data): everything
// still works for the session then.
import { DEFAULT_MODEL, MODELS } from "./wakeword.js";

const KEY = "talk";
export const THRESHOLD = { min: 0.2, max: 0.95, step: 0.05, default: 0.5 };

export function defaults() {
  return { token: "", model: DEFAULT_MODEL, threshold: THRESHOLD.default, bargeIn: true };
}

export function sanitize(raw) {
  const out = defaults();
  if (raw && typeof raw === "object") {
    if (typeof raw.token === "string") out.token = raw.token.trim();
    if (MODELS.includes(raw.model)) out.model = raw.model;
    if (typeof raw.bargeIn === "boolean") out.bargeIn = raw.bargeIn;
    const t = Number(raw.threshold);
    if (Number.isFinite(t)) out.threshold = Math.min(THRESHOLD.max, Math.max(THRESHOLD.min, t));
  }
  return out;
}

export function load(storage = globalThis.localStorage) {
  try {
    return sanitize(JSON.parse(storage.getItem(KEY)));
  } catch {
    return defaults();
  }
}

export function save(settings, storage = globalThis.localStorage) {
  try {
    storage.setItem(KEY, JSON.stringify(sanitize(settings)));
    return true;
  } catch {
    return false;
  }
}
