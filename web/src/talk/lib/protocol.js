// The messages of `/api/talk` (see src/frontend/talk.rs and docs/talk.md).

export const SAMPLE_RATE = 16000;

export const hello = (token) => ({ type: "hello", token, sample_rate: SAMPLE_RATE });
export const start = () => ({ type: "start" });
export const end = () => ({ type: "end" });
export const cancel = () => ({ type: "cancel" });
export const answer = (id, text) => ({ type: "answer", id, text });
export const approve = (id, allow) => ({ type: "approve", id, allow: !!allow });
export const widgetEvent = (id, action) => ({ type: "widget_event", id, action });

/** The WebSocket address on the host the page came from. */
export function socketUrl(location) {
  return `${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/api/talk`;
}

/** Parses a text frame of the server; `null` if it is not a message with a type. */
export function parse(text) {
  try {
    const message = JSON.parse(text);
    return message && typeof message.type === "string" ? message : null;
  } catch {
    return null;
  }
}
