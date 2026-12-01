import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Controller } from "./controller.js";
import { pcm16ToBytes } from "./pcm.js";

const chunk = (value = 1000) => new Int16Array(640).fill(value);
const flush = async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); };

/** A VAD that says what the test says: `vad.next` is the probability of the next frames. */
class FakeVad {
  constructor() { this.next = 0; this.resets = 0; }
  reset() { this.resets++; }
  async process() { return this.next; }
}
class FakeWake {
  constructor() { this.next = 0; this.resets = 0; this.frames = 0; }
  reset() { this.resets++; }
  async process() { this.frames++; return this.next; }
}

function rig(config = {}) {
  const sent = [];
  const audio = [];
  const player = {
    busy: false, pushed: [], flushes: 0, clears: 0, inits: [],
    init(rate) { this.inits.push(rate); },
    push(s) { this.pushed.push(s); this.busy = true; },
    flush() { this.flushes++; },
    clear() { this.clears++; this.busy = false; },
    resume() {},
  };
  let state = null;
  const media = { pauses: 0 };
  const io = { send: (m) => sent.push(m), sendAudio: (b) => audio.push(b), player, pauseMedia: () => media.pauses++, onState: (s) => (state = s) };
  const c = new Controller(io, config);
  const vad = new FakeVad();
  const wake = new FakeWake();
  c.setVad(vad);
  c.setWake(wake);
  c.onLink("online");
  c.handleMessage({ type: "ready", agent: "kitchen-bot", device: "kitchen", tts_sample_rate: 24000 });
  const types = () => sent.map((m) => m.type);
  /** Sends `n` chunks of microphone audio (each 40 ms = 1.25 frames of the VAD) and lets the models answer. */
  const mic = async (n = 1) => { for (let i = 0; i < n; i++) { c.onMic(chunk()); await flush(); } };
  return { c, sent, audio, player, vad, wake, media, types, mic, get state() { return state; } };
}

const speakFrames = (r) => { r.vad.next = 0.9; };
const silence = (r) => { r.vad.next = 0.0; };
const pcmOf = (n) => pcm16ToBytes(new Int16Array(n).fill(5));

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe("an utterance", () => {
  it("starts when the VAD hears speech, sends the audio, and ends when it stops", async () => {
    const r = rig();
    r.c.pttTap();
    expect(r.state.phase).toBe("listening");
    expect(r.types()).toEqual([]); // nothing is sent before there is speech
    silence(r);
    await r.mic(3);
    expect(r.types()).toEqual([]);
    speakFrames(r);
    await r.mic(2);
    expect(r.types()).toEqual(["start"]);
    expect(r.audio.length).toBeGreaterThanOrEqual(4); // the half second before the speech was kept
    await r.mic(3);
    const before = r.audio.length;
    await r.mic(2);
    expect(r.audio.length).toBe(before + 2);
    silence(r);
    await r.mic(30);
    expect(r.types()).toEqual(["start", "end"]);
    expect(r.state.phase).toBe("thinking");
    const total = r.audio.length;
    await r.mic(2);
    expect(r.audio.length).toBe(total); // no audio after the end
  });

  it("gives up when nobody speaks (and sends nothing)", async () => {
    const r = rig();
    r.c.onWake(0.9);
    expect(r.state.listenKind).toBe("wake");
    silence(r);
    await r.mic(5);
    vi.advanceTimersByTime(8001);
    expect(r.state.phase).toBe("idle");
    expect(r.types()).toEqual([]);
  });

  it("ends an endless utterance after the maximum length", async () => {
    const r = rig({ maxUtteranceMs: 2000 });
    r.c.pttTap();
    speakFrames(r);
    await r.mic(3);
    expect(r.types()).toEqual(["start"]);
    vi.advanceTimersByTime(2001);
    expect(r.types()).toEqual(["start", "end"]);
    expect(r.state.phase).toBe("thinking");
  });

  it("a second tap ends the utterance", async () => {
    const r = rig();
    r.c.pttTap();
    speakFrames(r);
    await r.mic(3);
    r.c.pttTap();
    expect(r.types()).toEqual(["start", "end"]);
  });

  it("streams until a tap when no VAD is available", async () => {
    const r = rig();
    r.c.setVad(null);
    r.c.pttTap();
    expect(r.types()).toEqual(["start"]);
    await r.mic(2);
    expect(r.audio.length).toBe(2);
    r.c.pttTap();
    expect(r.types()).toEqual(["start", "end"]);
  });
});

describe("the wake word", () => {
  it("is looked for while idle, not while listening", async () => {
    const r = rig();
    await r.mic(4); // 160 ms: 2 frames of 80 ms
    expect(r.wake.frames).toBe(2);
    r.c.pttTap();
    await r.mic(4);
    expect(r.wake.frames).toBe(2);
  });

  it("starts listening when the score passes the threshold", async () => {
    const r = rig({ threshold: 0.6 });
    r.wake.next = 0.5;
    await r.mic(4);
    expect(r.state.phase).toBe("idle");
    r.wake.next = 0.7;
    await r.mic(2);
    expect(r.state.phase).toBe("listening");
    expect(r.state.listenKind).toBe("wake");
  });

  it("interrupts an answer: cancel, flush, and listen; old audio is ignored", async () => {
    const r = rig();
    r.c.pttTap();
    speakFrames(r);
    await r.mic(3);
    silence(r);
    await r.mic(30);
    r.c.handleMessage({ type: "transcript", text: "tell me a story", final: true });
    r.c.handleMessage({ type: "audio_start", seq: 1 });
    r.c.handleAudio(pcmOf(100));
    expect(r.state.phase).toBe("speaking");
    const clears = r.player.clears;

    r.c.onWake(0.9);
    expect(r.sent.at(-1)).toEqual({ type: "cancel" });
    expect(r.player.clears).toBe(clears + 1);
    expect(r.state.phase).toBe("listening");
    // frames that were already on the way are dropped
    const pushed = r.player.pushed.length;
    r.c.handleAudio(pcmOf(100));
    r.c.handleMessage({ type: "text", text: "Once upon" });
    expect(r.player.pushed.length).toBe(pushed);
    expect(r.state.answer).toBe("");
    r.c.handleMessage({ type: "note", text: "stopped" });
    expect(r.state.phase).toBe("listening"); // the new utterance goes on
    r.c.handleAudio(pcmOf(100)); // not muted any more
    expect(r.player.pushed.length).toBe(pushed + 1);
  });
});

describe("speaking over the voice", () => {
  const speaking = async () => {
    const r = rig({ bargeIn: true });
    r.c.handleMessage({ type: "audio_start", seq: 1 });
    r.c.handleMessage({ type: "audio_end", seq: 1 });
    r.c.handleMessage({ type: "text", text: "Antwort" });
    r.c.handleBinary?.(pcmOf(100));
    r.c.set({ phase: "speaking" });
    return r;
  };

  it("interrupts it: cancel, flush, then the speech is sent as a new utterance with its first word", async () => {
    const r = await speaking();
    r.vad.next = 0.95;
    await r.mic(12);
    expect(r.types().slice(0, 2)).toEqual(["cancel", "start"]);
    expect(r.player.clears).toBeGreaterThan(0);
    expect(r.audio.length).toBeGreaterThan(5); // the moments before the speech went along
    expect(r.state.phase).toBe("listening");
    r.vad.next = 0;
    await r.mic(30);
    expect(r.types()).toContain("end");
  });

  it("is on by default, and when turned off the voice heard through the microphone does not interrupt it", async () => {
    const on = rig();
    on.c.handleMessage({ type: "audio_start", seq: 1 });
    on.c.set({ phase: "speaking" });
    on.vad.next = 0.95;
    await on.mic(12);
    expect(on.types()).toContain("cancel");

    const r = rig({ bargeIn: false });
    r.c.handleMessage({ type: "audio_start", seq: 1 });
    r.c.set({ phase: "speaking" });
    r.vad.next = 0.95;
    await r.mic(12);
    expect(r.types()).not.toContain("cancel");
    expect(r.state.phase).toBe("speaking");
  });

  it("ignores a short noise and does nothing when it is turned off", async () => {
    const r = await speaking();
    r.vad.next = 0.95;
    await r.mic(2); // 80 ms
    r.vad.next = 0;
    await r.mic(5);
    expect(r.types()).toEqual([]);
    const off = await speaking();
    off.c.setBargeIn(false);
    off.vad.next = 0.95;
    await off.mic(20);
    expect(off.types()).toEqual([]);
  });
});

describe("the answer", () => {
  async function asked(r) {
    r.c.pttTap();
    speakFrames(r);
    await r.mic(3);
    silence(r);
    await r.mic(30);
  }

  it("shows transcript and text, plays audio, and listens for a follow-up after done", async () => {
    const r = rig();
    await asked(r);
    r.c.handleMessage({ type: "transcript", text: "what time is it", final: true });
    r.c.handleMessage({ type: "tool", id: "t", name: "execute_javascript", title: "clock", status: "running" });
    expect(r.state.tool).toBe("clock");
    r.c.handleMessage({ type: "text", text: "It is " });
    r.c.handleMessage({ type: "text", text: "noon." });
    r.c.handleMessage({ type: "audio_start", seq: 1 });
    expect(r.state.phase).toBe("speaking");
    expect(r.state.tool).toBe("");
    r.c.handleAudio(pcmOf(240));
    r.c.handleMessage({ type: "audio_end", seq: 1 });
    expect(r.player.flushes).toBe(1);
    expect(r.player.inits).toEqual([24000]);
    expect(r.state).toMatchObject({ transcript: "what time is it", answer: "It is noon." });

    r.c.handleMessage({ type: "done" });
    expect(r.state.phase).toBe("speaking"); // still playing
    r.player.busy = false;
    r.c.onDrained();
    expect(r.state.phase).toBe("listening");
    expect(r.state.listenKind).toBe("followup");
    // a follow-up without wake word
    speakFrames(r);
    await r.mic(3);
    expect(r.types().filter((t) => t === "start").length).toBe(2);
    // no speech: back to idle after a few seconds
  });

  it("the follow-up window closes when nobody speaks", async () => {
    const r = rig();
    await asked(r);
    r.c.handleMessage({ type: "text", text: "Hi." });
    r.c.handleMessage({ type: "done" });
    expect(r.state.listenKind).toBe("followup");
    silence(r);
    vi.advanceTimersByTime(5001);
    expect(r.state.phase).toBe("idle");
    expect(r.types().filter((t) => t === "start").length).toBe(1);
  });

  it("goes idle after done when nothing was said (no follow-up for an empty answer)", async () => {
    const r = rig();
    await asked(r);
    r.c.handleMessage({ type: "error", text: "speech to text: no audio" });
    r.c.handleMessage({ type: "done" });
    expect(r.state.phase).toBe("idle");
    expect(r.state.notice).toContain("speech to text");
  });

  it("stop (tap while speaking) cancels and goes idle", async () => {
    const r = rig();
    await asked(r);
    r.c.handleMessage({ type: "audio_start", seq: 1 });
    r.c.handleAudio(pcmOf(100));
    r.c.pttTap();
    expect(r.sent.at(-1)).toEqual({ type: "cancel" });
    expect(r.state.phase).toBe("idle");
    expect(r.player.busy).toBe(false);
  });

  it("the stopped note ends the thinking state", async () => {
    const r = rig();
    await asked(r);
    r.c.handleMessage({ type: "note", text: "stopped" });
    expect(r.state.phase).toBe("idle");
  });
});

describe("questions and approvals", () => {
  async function thinking(r) {
    r.c.pttTap();
    speakFrames(r);
    await r.mic(3);
    silence(r);
    await r.mic(30);
  }

  it("shows a question, listens after it was spoken, and sends a touch answer", async () => {
    const r = rig();
    await thinking(r);
    r.c.handleMessage({ type: "question", id: "q1", text: "Which one?", options: ["red", "blue"] });
    r.c.handleMessage({ type: "audio_start", seq: 1 });
    r.c.handleAudio(pcmOf(100));
    r.c.handleMessage({ type: "audio_end", seq: 1 });
    expect(r.state.question).toEqual({ id: "q1", text: "Which one?", options: ["red", "blue"] });
    expect(r.state.phase).toBe("speaking");
    r.player.busy = false;
    r.c.onDrained();
    expect(r.state.phase).toBe("listening");
    expect(r.state.listenKind).toBe("question");
    r.c.answerQuestion("blue");
    expect(r.sent.at(-1)).toEqual({ type: "answer", id: "q1", text: "blue" });
    expect(r.state.question).toBeNull();
    expect(r.state.phase).toBe("thinking");
  });

  it("listens after a question that is never spoken", async () => {
    const r = rig();
    await thinking(r);
    r.c.handleMessage({ type: "question", id: "q1", text: "Sure?", options: [] });
    expect(r.state.phase).toBe("thinking");
    vi.advanceTimersByTime(3001);
    expect(r.state.listenKind).toBe("question");
  });

  it("a spoken answer closes the dialog (the utterance is the answer)", async () => {
    const r = rig();
    await thinking(r);
    r.c.handleMessage({ type: "question", id: "q1", text: "Sure?", options: [] });
    vi.advanceTimersByTime(3001);
    speakFrames(r);
    await r.mic(3);
    silence(r);
    await r.mic(30);
    expect(r.types().slice(-2)).toEqual(["start", "end"]);
    expect(r.state.question).toBeNull();
    expect(r.sent.some((m) => m.type === "cancel")).toBe(false);
  });

  it("withdrawn questions and approvals disappear", async () => {
    const r = rig();
    await thinking(r);
    r.c.handleMessage({ type: "question", id: "q1", text: "?", options: [] });
    r.c.handleMessage({ type: "question", id: "q1", status: "cancelled" });
    expect(r.state.question).toBeNull();
    r.c.handleMessage({ type: "approval", id: "t1", name: "execute_javascript", title: "run", args: { code: "1" } });
    expect(r.state.approval.id).toBe("t1");
    r.c.handleMessage({ type: "approval", id: "t1", status: "cancelled" });
    expect(r.state.approval).toBeNull();
  });

  it("sends the decision on an approval", async () => {
    const r = rig();
    await thinking(r);
    r.c.handleMessage({ type: "approval", id: "t1", name: "x", title: "run", args: {} });
    r.c.decide(true);
    expect(r.sent.at(-1)).toEqual({ type: "approve", id: "t1", allow: true });
    expect(r.state.approval).toBeNull();
    r.c.handleMessage({ type: "approval", id: "t2", name: "x", title: "run", args: {} });
    r.c.decide(false);
    expect(r.sent.at(-1)).toEqual({ type: "approve", id: "t2", allow: false });
  });

  it("does not listen for a follow-up while an approval waits", async () => {
    const r = rig();
    await thinking(r);
    r.c.handleMessage({ type: "text", text: "I need to check." });
    r.c.handleMessage({ type: "question", id: "q1", text: "ok?", options: [] });
    r.c.handleMessage({ type: "approval", id: "t1", name: "x", title: "run", args: {} });
    vi.advanceTimersByTime(4000);
    expect(r.state.phase).not.toBe("listening");
  });
});

describe("the connection", () => {
  it("drops everything when the link is lost", async () => {
    const r = rig();
    r.c.pttTap();
    speakFrames(r);
    await r.mic(3);
    r.c.handleMessage({ type: "approval", id: "t1", name: "x", title: "run", args: {} });
    r.c.onLink("offline", "connection lost; trying again in 1 s");
    expect(r.state).toMatchObject({ phase: "idle", link: "offline", approval: null });
    expect(r.player.clears).toBeGreaterThan(0);
    const n = r.audio.length;
    await r.mic(2);
    expect(r.audio.length).toBe(n);
    r.c.pttTap(); // does nothing while offline
    expect(r.state.phase).toBe("idle");
  });

  it("does not send audio of an utterance before it was started", async () => {
    const r = rig();
    await r.mic(5);
    expect(r.audio.length).toBe(0);
  });
});

describe("widgets", () => {
  it("shows, replaces and removes what the server sends, and forgets them when it sends them again", () => {
    const r = rig();
    r.c.handleMessage({ type: "widget", id: "a", html: "<p>1</p>", alarm: false, now: Date.now() + 5000 });
    r.c.handleMessage({ type: "widget", id: "b", html: "<p>2</p>", alarm: true, now: Date.now() + 5000 });
    expect(r.state.widgets).toEqual([
      { id: "a", html: "<p>1</p>", alarm: false },
      { id: "b", html: "<p>2</p>", alarm: true },
    ]);
    // The server's clock is ahead by about 5 s.
    expect(Math.abs(r.state.clockOffset - 5000)).toBeLessThan(500);
    r.c.handleMessage({ type: "widget", id: "a", html: "<p>new</p>", alarm: true });
    expect(r.state.widgets.map((w) => [w.id, w.html])).toEqual([["a", "<p>new</p>"], ["b", "<p>2</p>"]]);
    r.c.handleMessage({ type: "widget_remove", id: "a" });
    r.c.handleMessage({ type: "widget_remove", id: "unknown" });
    expect(r.state.widgets.map((w) => w.id)).toEqual(["b"]);
    // They stay while the link is down, and a new `ready` starts over (the server sends them again).
    r.c.onLink("offline");
    expect(r.state.widgets.length).toBe(1);
    r.c.handleMessage({ type: "ready", agent: "x", device: "kitchen", tts_sample_rate: 24000, now: Date.now() });
    expect(r.state.widgets).toEqual([]);
  });

  it("sends a touch on a button as a widget_event, only while online", () => {
    const r = rig();
    r.c.widgetEvent("w1", "stop");
    expect(r.sent).toEqual([{ type: "widget_event", id: "w1", action: "stop" }]);
    r.c.onLink("offline");
    r.c.widgetEvent("w1", "stop");
    expect(r.sent.length).toBe(1);
  });
});

describe("media in a widget", () => {
  const speakLoud = (r) => { r.vad.next = 0.95; };

  it("takes the hosts from ready and the blocked widgets from the page", () => {
    const r = rig();
    r.c.handleMessage({ type: "ready", agent: "x", device: "kitchen", tts_sample_rate: 24000, media_hosts: ["cdn.example"] });
    expect(r.state.mediaHosts).toEqual(["cdn.example"]);
    r.c.handleMessage({ type: "ready", agent: "x", device: "kitchen", tts_sample_rate: 24000 });
    expect(r.state.mediaHosts).toEqual([]);
    r.c.setMediaBlocked(["v"]);
    expect(r.state.mediaBlocked).toEqual(["v"]);
  });

  it("starts no utterance and sends no microphone audio while media plays, though the VAD hears speech", async () => {
    const r = rig();
    r.c.setMedia(true);
    speakLoud(r);
    await r.mic(10);
    expect(r.types()).toEqual([]);
    expect(r.audio.length).toBe(0);
    expect(r.state.phase).toBe("idle");
    // Not even a window that is open: it closes when the media starts.
    r.c.setMedia(false);
    r.c.pttTap();
    expect(r.state.phase).toBe("listening");
    r.c.setMedia(true);
    expect(r.state.phase).toBe("idle");
    await r.mic(5);
    expect(r.types()).toEqual([]);
  });

  it("does not open the follow-up window after an answer while media plays", async () => {
    const r = rig();
    r.c.pttTap();
    speakFrames(r);
    await r.mic(3);
    silence(r);
    await r.mic(30);
    r.c.handleMessage({ type: "audio_start" });
    r.c.handleMessage({ type: "done" });
    r.c.setMedia(true);
    r.c.handleMessage({ type: "audio_end" });
    r.c.onDrained();
    expect(r.state.phase).toBe("idle");
  });

  it("does not take the voice for barge-in while media plays", async () => {
    const r = rig();
    r.c.pttTap();
    speakFrames(r);
    await r.mic(3);
    silence(r);
    await r.mic(30);
    r.c.handleMessage({ type: "audio_start" });
    expect(r.state.phase).toBe("speaking");
    r.c.setMedia(true);
    speakLoud(r);
    await r.mic(15);
    expect(r.types()).toEqual(["start", "end"]); // no cancel, no new utterance
    expect(r.state.phase).toBe("speaking");
  });

  it("keeps the wake word on, a little less sensitive, and pauses the media when it fires", async () => {
    const r = rig({ threshold: 0.5 });
    r.c.setMedia(true);
    expect(r.c.detector.threshold).toBeCloseTo(0.65);
    r.wake.next = 0.6; // enough without media, not with it
    await r.mic(40);
    expect(r.wake.frames).toBeGreaterThan(0);
    expect(r.state.phase).toBe("idle");
    expect(r.media.pauses).toBe(0);
    r.wake.next = 0.9;
    await r.mic(10);
    expect(r.media.pauses).toBe(1);
    expect(r.state.phase).toBe("listening");
    expect(r.state.listenKind).toBe("wake");
    expect(r.c.detector.threshold).toBe(0.5);
    // Now it listens as usual.
    r.wake.next = 0;
    speakLoud(r);
    await r.mic(4);
    expect(r.types()).toEqual(["start"]);
  });

  it("pauses the media for the talk button too, and a new threshold keeps the boost", () => {
    const r = rig();
    r.c.setMedia(true);
    r.c.pttTap();
    expect(r.media.pauses).toBe(1);
    expect(r.state.listenKind).toBe("tap");
    r.c.setMedia(true);
    r.c.setThreshold(0.8);
    expect(r.c.detector.threshold).toBeCloseTo(0.95);
  });

  it("leaves the media paused when an answer comes", async () => {
    const r = rig();
    r.c.setMedia(true);
    r.c.onWake(0.9);
    speakFrames(r);
    await r.mic(3);
    silence(r);
    await r.mic(30);
    r.c.handleMessage({ type: "audio_start" });
    r.c.handleMessage({ type: "done" });
    r.c.handleMessage({ type: "audio_end" });
    r.c.onDrained();
    expect(r.media.pauses).toBe(1);
    expect(r.c.mediaPlaying).toBe(false);
    expect(r.state.phase).toBe("listening"); // the usual follow-up window
  });
});

describe("an alarm widget that beeps", () => {
  const speakLoud = (r) => { r.vad.next = 0.95; };
  const ring = (r, id = "ring-1") => r.c.handleMessage({ type: "widget", id, html: "<h2>Wecker</h2>", alarm: true });

  it("is treated like media: no utterance from the beep, wake word a little less sensitive", async () => {
    const r = rig({ threshold: 0.5 });
    ring(r);
    expect(r.c.detector.threshold).toBeCloseTo(0.65);
    speakLoud(r);
    await r.mic(10);
    expect(r.types()).toEqual([]);
    expect(r.state.phase).toBe("idle");
  });

  it("closes an open listening window when it starts", () => {
    const r = rig();
    r.c.pttTap();
    expect(r.state.phase).toBe("listening");
    ring(r);
    expect(r.state.phase).toBe("idle");
  });

  it("is muted at once by the wake word, which then listens as usual; the widget stays", async () => {
    const r = rig({ threshold: 0.5 });
    ring(r);
    r.c.onWake(0.9);
    expect(r.state.alarmMuted).toBe(true);
    expect(r.state.widgets.map((w) => w.id)).toEqual(["ring-1"]);
    expect(r.state.widgets[0].alarm).toBe(true);
    expect(r.state.phase).toBe("listening");
    expect(r.c.detector.threshold).toBe(0.5);
    speakLoud(r);
    await r.mic(4);
    expect(r.types()).toEqual(["start"]);
  });

  it("is muted by the talk button", () => {
    const r = rig();
    ring(r);
    r.c.pttTap();
    expect(r.state.alarmMuted).toBe(true);
    expect(r.state.phase).toBe("listening");
  });

  it("stays muted for a second tap, and for other widgets, until the widget is removed", () => {
    const r = rig();
    ring(r);
    r.c.pttTap();
    r.c.pttTap();
    r.c.handleMessage({ type: "widget", id: "clock", html: "x" });
    expect(r.state.alarmMuted).toBe(true);
    r.c.handleMessage({ type: "widget_remove", id: "clock" });
    expect(r.state.alarmMuted).toBe(true);
    r.c.handleMessage({ type: "widget_remove", id: "ring-1" });
    expect(r.state.alarmMuted).toBe(false);
    expect(r.c.beeping).toBe(false);
  });

  it("beeps again for a new ring or the same widget shown again", () => {
    const r = rig();
    ring(r);
    r.c.pttTap();
    ring(r, "ring-2");
    expect(r.state.alarmMuted).toBe(false);
    expect(r.c.beeping).toBe(true);
    r.c.onWake(0.9);
    expect(r.state.alarmMuted).toBe(true);
    ring(r, "ring-2");
    expect(r.state.alarmMuted).toBe(false);
  });

  it("a mute without an alarm widget does nothing", () => {
    const r = rig();
    r.c.pttTap();
    expect(r.state.alarmMuted).toBe(false);
  });

  it("does not open the follow-up window after an answer while it beeps", async () => {
    const r = rig();
    r.c.pttTap();
    speakFrames(r);
    await r.mic(3);
    silence(r);
    await r.mic(30);
    r.c.handleMessage({ type: "audio_start" });
    r.c.handleMessage({ type: "done" });
    ring(r);
    r.c.handleMessage({ type: "audio_end" });
    r.c.onDrained();
    expect(r.state.phase).toBe("idle");
  });
});
