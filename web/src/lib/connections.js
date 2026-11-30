import { get, post } from "./api.js";

async function json(response) {
  const data = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(data.error || `HTTP ${response.status}`);
  return data;
}

/** `{connections: [{name, kind, base_url, key_set}], kinds}`: the keys are never sent to the page. */
export const list = () => get("/connections").then(json);
/** Adds (`create`) or changes a connection. Without `api_key` the stored key stays; an empty one removes it. */
export const save = (fields) => post("/connections/save", fields).then(json);
export const remove = (name) => post("/connections/delete", { name }).then(json);
