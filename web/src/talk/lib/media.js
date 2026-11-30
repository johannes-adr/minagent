// The media of widgets (see widgets.js: `<video data-src>` and `<audio data-src>` that passed the
// sanitizer's host check). The sanitized HTML only holds an inert placeholder; this takes it
// over: sets its `src`, starts it when the voice is quiet, reports whether anything plays (the
// controller then stops listening for utterances) and sends `ended` back as a widget action.
// A widget shown again with the same `data-src` keeps its element, so nothing restarts.

export class Media {
  /**
   * `onPlaying(boolean)`: something started or stopped playing. `onEnded(widgetId, action)`: it
   * reached its end and the widget has `data-on-ended="action"`. `onBlocked(ids)`: widgets whose
   * autoplay the browser refused (they need a touch). `onError(text)`.
   */
  constructor({ onPlaying = () => {}, onEnded = () => {}, onBlocked = () => {}, onError = () => {} } = {}) {
    this.callbacks = { onPlaying, onEnded, onBlocked, onError };
    this.entries = new Map(); // widget id -> { id, el, src, playing, pending, ended }
    this.blocked = new Set();
    this.playing = false;
  }

  /** After every render of the widgets in `root`: takes over new media, lets go of removed media, starts what waits unless `hold`. */
  sync(root, hold = false) {
    const seen = new Set();
    for (const widget of root.querySelectorAll("[data-widget]")) {
      const el = widget.querySelector("video[data-src], audio[data-src]");
      if (!el) continue;
      seen.add(widget.dataset.widget);
      this.adopt(widget.dataset.widget, el);
    }
    for (const id of [...this.entries.keys()]) if (!seen.has(id)) this.release(id);
    if (!hold) for (const entry of this.entries.values()) if (entry.pending && entry.el.isConnected) this.start(entry);
  }

  adopt(id, el) {
    const old = this.entries.get(id);
    if (old?.el === el) return;
    const src = el.getAttribute("data-src");
    if (old && old.src === src) {
      // Shown again with other words around it: the element that plays stays.
      old.ended = el.getAttribute("data-on-ended");
      el.replaceWith(old.el);
      if (old.playing) old.el.play?.()?.catch(() => {});
      return;
    }
    if (old) this.release(id);
    el.src = src;
    el.playsInline = true;
    el.preload = "auto";
    if (el.localName === "audio") el.controls = true;
    const entry = { id, el, src, playing: false, pending: true, ended: el.getAttribute("data-on-ended") };
    el.addEventListener("playing", () => this.set(id, entry, true));
    // Taking an element out of the page pauses it: that is not the user's pause.
    el.addEventListener("pause", () => el.isConnected && this.set(id, entry, false));
    el.addEventListener("ended", () => {
      this.set(id, entry, false);
      if (entry.ended) this.callbacks.onEnded(id, entry.ended);
    });
    el.addEventListener("error", () => {
      entry.pending = false;
      this.set(id, entry, false);
      this.callbacks.onError("Could not play the media.");
    });
    this.entries.set(id, entry);
  }

  /** Tries to play; a browser that wants a touch first leaves the widget as "blocked". */
  start(entry) {
    entry.pending = false;
    Promise.resolve(entry.el.play()).catch((error) => {
      if (error?.name === "NotAllowedError") {
        this.blocked.add(entry.id);
        this.callbacks.onBlocked([...this.blocked]);
      } else {
        entry.el.dispatchEvent?.(new Event("error"));
      }
    });
  }

  set(id, entry, playing) {
    entry.playing = playing;
    if (playing && this.blocked.delete(id)) this.callbacks.onBlocked([...this.blocked]);
    this.report();
  }

  report() {
    const playing = [...this.entries.values()].some((e) => e.playing);
    if (playing === this.playing) return;
    this.playing = playing;
    this.callbacks.onPlaying(playing);
  }

  release(id) {
    const entry = this.entries.get(id);
    if (!entry) return;
    this.entries.delete(id);
    entry.el.pause?.();
    entry.el.removeAttribute?.("src");
    entry.el.load?.();
    if (this.blocked.delete(id)) this.callbacks.onBlocked([...this.blocked]);
    this.report();
  }

  /** Pauses everything that plays (the wake word was heard); whether something did. */
  pause() {
    let any = false;
    for (const entry of this.entries.values()) {
      if (!entry.el.paused) {
        entry.el.pause();
        any = true;
      }
      entry.playing = false;
      entry.pending = false; // a pause is the user's: it does not start by itself later
    }
    this.report();
    return any;
  }

  /** A touch on a video: pauses it or plays it. */
  toggle(el) {
    const entry = [...this.entries.values()].find((e) => e.el === el);
    if (!entry) return;
    entry.pending = false;
    if (el.paused) this.start(entry);
    else el.pause();
  }

  /** The big play button of a widget whose autoplay was refused. */
  play(id) {
    const entry = this.entries.get(id);
    if (entry) this.start(entry);
  }
}
