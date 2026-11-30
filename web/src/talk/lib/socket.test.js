import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BACKOFF_MAX, BACKOFF_MIN, TalkSocket, backoff } from "./socket.js";
import * as protocol from "./protocol.js";

class FakeSocket {
  static all = [];
  constructor(url) {
    this.url = url;
    this.sent = [];
    this.readyState = 0;
    FakeSocket.all.push(this);
  }
  send(data) { this.sent.push(data); }
  close() { this.readyState = 3; this.onclose?.(); }
  // test helpers
  open() { this.readyState = 1; this.onopen(); }
  receive(data) { this.onmessage({ data: typeof data === "string" || data instanceof ArrayBuffer ? data : JSON.stringify(data) }); }
  drop() { this.readyState = 3; this.onclose(); }
}

function make() {
  const log = { status: [], messages: [], audio: [] };
  const socket = new TalkSocket({
    url: "ws://x/api/talk",
    token: "tok",
    WebSocketImpl: FakeSocket,
    random: () => 0.5,
    onStatus: (s, t) => log.status.push([s, t]),
    onMessage: (m) => log.messages.push(m),
    onAudio: (b) => log.audio.push(b),
  });
  return { socket, log };
}

beforeEach(() => { FakeSocket.all = []; vi.useFakeTimers(); });
afterEach(() => vi.useRealTimers());

describe("backoff", () => {
  it("doubles up to a cap, with jitter of 20 percent", () => {
    expect([0, 1, 2, 3].map((n) => backoff(n, () => 0.5))).toEqual([1000, 2000, 4000, 8000]);
    expect(backoff(20, () => 0.5)).toBe(BACKOFF_MAX);
    expect(backoff(0, () => 0)).toBe(BACKOFF_MIN * 0.8);
    expect(backoff(0, () => 1)).toBe(BACKOFF_MIN * 1.2);
  });
});

describe("TalkSocket", () => {
  it("says hello with the token on open and is online after ready", () => {
    const { socket, log } = make();
    socket.connect();
    const ws = FakeSocket.all[0];
    expect(log.status).toEqual([["connecting", ""]]);
    expect(socket.send({ type: "start" })).toBe(false); // not ready yet
    ws.open();
    expect(JSON.parse(ws.sent[0])).toEqual(protocol.hello("tok"));
    ws.receive({ type: "ready", agent: "a", tts_sample_rate: 24000 });
    expect(log.status.at(-1)).toEqual(["online", ""]);
    expect(socket.send({ type: "start" })).toBe(true);
    expect(socket.sendAudio(new ArrayBuffer(4))).toBe(true);
    expect(ws.sent.length).toBe(3);
    expect(log.messages[0].type).toBe("ready");
  });

  it("hands binary frames to onAudio and ignores junk", () => {
    const { socket, log } = make();
    socket.connect();
    const ws = FakeSocket.all[0];
    ws.open();
    const buffer = new ArrayBuffer(8);
    ws.receive(buffer);
    ws.receive("not json");
    expect(log.audio).toEqual([buffer]);
    expect(log.messages).toEqual([]);
  });

  it("reconnects with growing waits and resets the wait after a ready", () => {
    const { socket, log } = make();
    socket.connect();
    FakeSocket.all[0].drop();
    expect(log.status.at(-1)[0]).toBe("offline");
    expect(log.status.at(-1)[1]).toContain("1 s");
    vi.advanceTimersByTime(999);
    expect(FakeSocket.all.length).toBe(1);
    vi.advanceTimersByTime(1);
    expect(FakeSocket.all.length).toBe(2);
    FakeSocket.all[1].drop();
    expect(log.status.at(-1)[1]).toContain("2 s");
    vi.advanceTimersByTime(2000);
    const third = FakeSocket.all[2];
    third.open();
    third.receive({ type: "ready" });
    third.drop();
    expect(log.status.at(-1)[1]).toContain("1 s");
  });

  it("stops for good when the token is refused", () => {
    const { socket, log } = make();
    socket.connect();
    const ws = FakeSocket.all[0];
    ws.open();
    ws.receive({ type: "error", text: "unknown device token" });
    ws.drop();
    expect(log.status.at(-1)).toEqual(["refused", "unknown device token"]);
    vi.advanceTimersByTime(60000);
    expect(FakeSocket.all.length).toBe(1);
  });

  it("does not connect again when another page took the device over, until retry", () => {
    const { socket, log } = make();
    socket.connect();
    const ws = FakeSocket.all[0];
    ws.open();
    ws.receive({ type: "ready" });
    ws.receive({ type: "error", code: "replaced", text: "this device was opened somewhere else" });
    ws.drop();
    expect(log.status.at(-1)).toEqual(["offline", "this device was opened somewhere else"]);
    vi.advanceTimersByTime(60000);
    expect(FakeSocket.all.length).toBe(1);
    socket.retry();
    expect(FakeSocket.all.length).toBe(2);
  });

  it("keeps retrying after other errors before ready and shows them", () => {
    const { socket, log } = make();
    socket.connect();
    const ws = FakeSocket.all[0];
    ws.open();
    ws.receive({ type: "error", text: "the agent x of this device does not exist" });
    ws.drop();
    expect(log.status.at(-1)[0]).toBe("offline");
    expect(log.status.at(-1)[1]).toContain("does not exist");
    vi.advanceTimersByTime(1000);
    expect(FakeSocket.all.length).toBe(2);
  });

  it("does not reconnect after close(), and ignores late events of an old socket", () => {
    const { socket, log } = make();
    socket.connect();
    const ws = FakeSocket.all[0];
    socket.close();
    ws.receive({ type: "ready" });
    vi.advanceTimersByTime(60000);
    expect(FakeSocket.all.length).toBe(1);
    expect(log.messages).toEqual([]);
  });

  it("retry() connects at once", () => {
    const { socket } = make();
    socket.connect();
    FakeSocket.all[0].drop();
    socket.retry();
    expect(FakeSocket.all.length).toBe(2);
  });
});

describe("protocol", () => {
  it("builds the messages the server expects", () => {
    expect(protocol.hello("t")).toEqual({ type: "hello", token: "t", sample_rate: 16000 });
    expect(protocol.answer("q1", "yes")).toEqual({ type: "answer", id: "q1", text: "yes" });
    expect(protocol.approve("t1", 1)).toEqual({ type: "approve", id: "t1", allow: true });
  });
  it("derives the socket address from the page", () => {
    expect(protocol.socketUrl({ protocol: "https:", host: "a.b:8080" })).toBe("wss://a.b:8080/api/talk");
    expect(protocol.socketUrl({ protocol: "http:", host: "a.b" })).toBe("ws://a.b/api/talk");
  });
  it("parses messages with a type only", () => {
    expect(protocol.parse('{"type":"done"}')).toEqual({ type: "done" });
    expect(protocol.parse("[]")).toBeNull();
    expect(protocol.parse("{")).toBeNull();
  });
});
