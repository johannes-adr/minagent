import { describe, expect, it } from "vitest";
import { Media } from "./media.js";

/** Just enough of a media element and of the widgets around it. */
function element(src) {
  const listeners = {};
  const el = {
    attrs: { "data-src": src, "data-on-ended": "close" },
    localName: "video",
    paused: true,
    isConnected: true,
    plays: 0,
    reject: null,
    getAttribute(name) { return this.attrs[name] ?? null; },
    removeAttribute(name) { delete this.attrs[name]; delete this[name]; },
    addEventListener(type, fn) { listeners[type] = fn; },
    emit(type) { listeners[type]?.(); },
    play() {
      this.plays++;
      if (this.reject) return Promise.reject(Object.assign(new Error("blocked"), { name: this.reject }));
      this.paused = false;
      this.emit("playing");
      return Promise.resolve();
    },
    pause() { this.paused = true; this.emit("pause"); },
    load() {},
    replaceWith(other) { this.replacedBy = other; this.isConnected = false; other.isConnected = true; },
  };
  return el;
}
const root = (widgets) => ({
  querySelectorAll: () => Object.entries(widgets).map(([id, el]) => ({ dataset: { widget: id }, querySelector: () => el })),
});
const flush = async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); };

function rig() {
  const log = { playing: [], ended: [], blocked: [], errors: [] };
  const media = new Media({
    onPlaying: (p) => log.playing.push(p),
    onEnded: (id, action) => log.ended.push([id, action]),
    onBlocked: (ids) => log.blocked.push(ids),
    onError: (text) => log.errors.push(text),
  });
  return { media, log };
}

describe("media of widgets", () => {
  it("takes over a placeholder, plays it and tells that something plays", async () => {
    const { media, log } = rig();
    const el = element("https://cdn.example/a.mp4");
    media.sync(root({ v: el }));
    expect(el.src).toBe("https://cdn.example/a.mp4");
    expect(el.playsInline).toBe(true);
    expect(el.plays).toBe(1);
    expect(log.playing).toEqual([true]);
    media.sync(root({ v: el })); // rendering again changes nothing
    expect(el.plays).toBe(1);
  });

  it("waits while the voice is busy and then starts", () => {
    const { media } = rig();
    const el = element("https://cdn.example/a.mp4");
    media.sync(root({ v: el }), true);
    expect(el.plays).toBe(0);
    media.sync(root({ v: el }), false);
    expect(el.plays).toBe(1);
  });

  it("reports a refused autoplay and plays on a touch", async () => {
    const { media, log } = rig();
    const el = element("https://cdn.example/a.mp4");
    el.reject = "NotAllowedError";
    media.sync(root({ v: el }));
    await flush();
    expect(log.blocked).toEqual([["v"]]);
    el.reject = null;
    media.play("v");
    expect(log.blocked).toEqual([["v"], []]);
    expect(log.playing).toEqual([true]);
  });

  it("toggles on a touch, and a pause is not undone by rendering again", () => {
    const { media, log } = rig();
    const el = element("https://cdn.example/a.mp4");
    media.sync(root({ v: el }));
    media.toggle(el);
    expect(el.paused).toBe(true);
    expect(log.playing).toEqual([true, false]);
    media.sync(root({ v: el }));
    expect(el.plays).toBe(1);
    media.toggle(el);
    expect(el.paused).toBe(false);
  });

  it("pauses everything for the wake word and does not start it later", () => {
    const { media, log } = rig();
    const held = element("https://cdn.example/b.mp4");
    media.sync(root({ v: held }), true);
    const el = element("https://cdn.example/a.mp4");
    media.sync(root({ v: held, w: el }), false);
    expect(media.pause()).toBe(true);
    expect(el.paused).toBe(true);
    expect(log.playing).toEqual([true, false]);
    media.sync(root({ v: held, w: el }), false);
    expect(el.plays).toBe(1);
    expect(media.pause()).toBe(false);
  });

  it("sends the widget action when it ends", () => {
    const { media, log } = rig();
    const el = element("https://cdn.example/a.mp4");
    media.sync(root({ v: el }));
    el.emit("ended");
    expect(log.ended).toEqual([["v", "close"]]);
    expect(log.playing).toEqual([true, false]);
  });

  it("keeps the playing element when the widget is shown again with the same source, and restarts for a new one", () => {
    const { media } = rig();
    const first = element("https://cdn.example/a.mp4");
    media.sync(root({ v: first }));
    const again = element("https://cdn.example/a.mp4");
    first.isConnected = false; // the page replaced its HTML
    media.sync(root({ v: again }));
    expect(again.replacedBy).toBe(first);
    expect(first.plays).toBe(2); // resumed after being moved, not started over
    const other = element("https://cdn.example/b.mp4");
    media.sync(root({ v: other }));
    expect(other.plays).toBe(1);
    expect(first.paused).toBe(true);
  });

  it("lets go of media whose widget is gone", () => {
    const { media, log } = rig();
    const el = element("https://cdn.example/a.mp4");
    media.sync(root({ v: el }));
    media.sync(root({}));
    expect(el.paused).toBe(true);
    expect(el.attrs.src).toBeUndefined();
    expect(log.playing).toEqual([true, false]);
  });

  it("reports an error and does not treat a removed element's pause as the user's", () => {
    const { media, log } = rig();
    const el = element("https://cdn.example/a.mp4");
    media.sync(root({ v: el }));
    el.isConnected = false;
    el.emit("pause");
    expect(log.playing).toEqual([true]);
    el.emit("error");
    expect(log.errors).toEqual(["Could not play the media."]);
  });
});
