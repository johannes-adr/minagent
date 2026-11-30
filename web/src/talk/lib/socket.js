// The WebSocket to /api/talk: hello with the token, reconnecting with backoff, and a status
// the screen can show. Browser objects are passed in, so tests can use fakes.
import * as protocol from "./protocol.js";

export const BACKOFF_MIN = 1000;
export const BACKOFF_MAX = 30000;

/** The wait before reconnect number `attempt` (0, 1, ...): doubles, capped, with a little jitter. */
export function backoff(attempt, random = Math.random) {
  const base = Math.min(BACKOFF_MAX, BACKOFF_MIN * 2 ** attempt);
  return Math.round(base * (0.8 + 0.4 * random()));
}

export class TalkSocket {
  /**
   * `onStatus(status, text)`: "connecting", "online" (the server said ready), "offline" (will
   * retry; `text` says when) or "refused" (the token is not accepted: no retry).
   */
  constructor({ url, token, WebSocketImpl = WebSocket, timers = globalThis, random = Math.random, onStatus, onMessage, onAudio }) {
    Object.assign(this, { url, token, WebSocketImpl, timers, random, onStatus, onMessage, onAudio });
    this.attempt = 0;
    this.ws = null;
    this.timer = null;
    this.ready = false;
    this.stopped = true;
    this.lastError = "";
  }

  connect() {
    this.stopped = false;
    this.open();
  }

  open() {
    this.timers.clearTimeout(this.timer);
    this.onStatus("connecting", "");
    this.ready = false;
    this.lastError = "";
    this.replaced = false;
    const ws = new this.WebSocketImpl(this.url);
    ws.binaryType = "arraybuffer";
    this.ws = ws;
    ws.onopen = () => {
      if (this.ws === ws) ws.send(JSON.stringify(protocol.hello(this.token)));
    };
    ws.onmessage = (event) => {
      if (this.ws !== ws) return;
      if (typeof event.data !== "string") return this.onAudio(event.data);
      const message = protocol.parse(event.data);
      if (!message) return;
      if (message.type === "ready") {
        this.ready = true;
        this.attempt = 0;
        this.onStatus("online", "");
      } else if (message.type === "error" && (!this.ready || message.code === "replaced")) {
        this.lastError = String(message.text || "");
        // Another page took this device over: connecting again would push that one out in turn.
        this.replaced = message.code === "replaced";
      }
      this.onMessage(message);
    };
    ws.onclose = () => {
      if (this.ws !== ws) return;
      this.ws = null;
      if (this.stopped) return;
      if (!this.ready && /token/i.test(this.lastError)) {
        this.stopped = true;
        this.onStatus("refused", this.lastError);
        return;
      }
      if (this.replaced) {
        this.onStatus("offline", this.lastError);
        return;
      }
      const wait = backoff(this.attempt++, this.random);
      const reason = this.lastError || "connection lost";
      this.onStatus("offline", `${reason}; trying again in ${Math.ceil(wait / 1000)} s`);
      this.timer = this.timers.setTimeout(() => this.open(), wait);
    };
    ws.onerror = () => {}; // close follows
  }

  get isOpen() {
    return !!this.ws && this.ws.readyState === 1 && this.ready;
  }

  send(message) {
    if (!this.isOpen) return false;
    this.ws.send(JSON.stringify(message));
    return true;
  }

  sendAudio(buffer) {
    if (!this.isOpen) return false;
    this.ws.send(buffer);
    return true;
  }

  /** Tries again at once (a button on the offline screen). */
  retry() {
    if (this.ws) return;
    this.stopped = false;
    this.attempt = 0;
    this.open();
  }

  close() {
    this.stopped = true;
    this.timers.clearTimeout(this.timer);
    const ws = this.ws;
    this.ws = null;
    if (ws) ws.close();
  }
}
