import { get, post } from "./api.js";

async function json(response) {
  const data = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(data.error || `HTTP ${response.status}`);
  return data;
}

export const list = () => get("/devices").then(json);
export const create = (name, agent) => post("/devices/save", { name, agent }).then(json);
export const renewToken = (name) => post("/devices/token", { name }).then(json);
export const remove = (name) => post("/devices/delete", { name }).then(json);

/** The address a device connects to (the WebSocket of `/api/talk`). */
export const talkUrl = () => `${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/api/talk`;

export const when = (unix) => (unix ? new Date(unix * 1000).toLocaleString() : "");
