// The looping chime of a widget with `alarm: true`, made with WebAudio (no asset), until `stop`.
//
// A soft rising arpeggio (E major, like a marimba or a music box): sine tones with a quiet
// overtone, a quick attack and a long fading tail, every few seconds. It starts quiet and grows
// louder over the first rings, so a timer in the kitchen doesn't startle and a wake alarm still
// wakes.

/** The notes of one ring, in Hz (E5, G#5, B5, E6), and how far apart they start, in seconds. */
export const NOTES = [659.25, 830.61, 987.77, 1318.51];
export const STEP = 0.2;
/** How long a note rings out, in seconds. */
export const DECAY = 1.4;
/** Milliseconds from one ring to the next. */
export const EVERY = 3000;
/** The loudness of the first ring and of the loudest, and how many rings it takes to get there. */
export const QUIET = 0.06;
export const LOUD = 0.2;
export const SWELL = 8;

export class Beeper {
  /** `createContext()` makes an AudioContext; `timers` has setInterval and clearInterval. */
  constructor({ createContext = () => new (globalThis.AudioContext || globalThis.webkitAudioContext)(), timers = globalThis } = {}) {
    Object.assign(this, { createContext, timers });
    this.context = null;
    this.timer = null;
    this.tones = [];
    this.rings = 0;
  }

  get ringing() {
    return this.timer !== null;
  }

  start() {
    if (this.timer !== null) return;
    try {
      this.context ??= this.createContext();
      this.context.resume?.();
    } catch {
      return; // no audio here: the widget is still on the screen
    }
    this.rings = 0;
    this.pattern();
    this.timer = this.timers.setInterval(() => this.pattern(), EVERY);
  }

  /** The loudness of ring `n` (0 is the first). */
  static level(n) {
    return QUIET + (LOUD - QUIET) * Math.min(1, n / SWELL);
  }

  /** One ring: the notes, scheduled ahead on the audio clock. */
  pattern() {
    const { context } = this;
    const begin = context.currentTime + 0.02;
    const peak = Beeper.level(this.rings++);
    NOTES.forEach((frequency, i) => {
      const at = begin + i * STEP;
      // The last note is held a little longer, so the ring ends on it.
      const decay = i === NOTES.length - 1 ? DECAY * 1.5 : DECAY;
      // The fundamental, and an octave above it, quieter: warmer than a bare sine.
      for (const [multiple, share] of [[1, 1], [2, 0.18]]) {
        const oscillator = context.createOscillator();
        const gain = context.createGain();
        oscillator.type = "sine";
        oscillator.frequency.value = frequency * multiple;
        gain.gain.setValueAtTime(0.0001, at);
        gain.gain.linearRampToValueAtTime(peak * share, at + 0.008);
        gain.gain.exponentialRampToValueAtTime(0.0001, at + decay / multiple);
        oscillator.connect(gain);
        gain.connect(context.destination);
        oscillator.start(at);
        oscillator.stop(at + decay / multiple + 0.05);
        oscillator.onended = () => (this.tones = this.tones.filter((t) => t !== oscillator));
        this.tones.push(oscillator);
      }
    });
  }

  stop() {
    if (this.timer === null) return;
    this.timers.clearInterval(this.timer);
    this.timer = null;
    for (const tone of this.tones.splice(0)) {
      try {
        tone.stop();
      } catch {}
    }
  }

  close() {
    this.stop();
    this.context?.close?.().catch?.(() => {});
    this.context = null;
  }
}
