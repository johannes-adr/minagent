// The page's reactive state: the saved settings and the controller's state.
import * as settings from "./lib/settings.js";
import { Engine } from "./lib/engine.js";

export const app = $state({
  settings: settings.load(),
  view: null, // the controller's state, once an engine runs
  pairError: "",
});

let engine = null;

export function connect() {
  if (engine || !app.settings.token) return;
  engine = new Engine({ ...app.settings }, (state) => (app.view = state));
  engine.start();
}

export const current = () => engine;

export function pair(token) {
  app.settings = { ...app.settings, token: token.trim() };
  settings.save(app.settings);
  connect();
}

/** Forgets the token (also after the server refused it) and goes back to the pairing screen. */
export function unpair(message = "") {
  engine?.stop();
  engine = null;
  app.view = null;
  app.settings = { ...app.settings, token: "" };
  settings.save(app.settings);
  app.pairError = message;
}

export function update(patch) {
  app.settings = { ...app.settings, ...patch };
  settings.save(app.settings);
  if (patch.threshold !== undefined) engine?.setThreshold(patch.threshold);
  if (patch.bargeIn !== undefined) engine?.setBargeIn(patch.bargeIn);
  if (patch.model !== undefined) engine?.loadWake(patch.model);
}
