// The looping beep of a widget with `alarm: true`: three short tones every second, made with
// WebAudio (no asset), until `stop`.

export class Beeper {
  /** `createContext()` makes an AudioContext; `timers` has setInterval and clearInterval. */
  constructor({ createContext = () => new (globalThis.AudioContext || globalThis.webkitAudioContext)(), timers = globalThis } = {}) {
    Object.assign(this, { createContext, timers });
    this.context = null;
    this.timer = null;
    this.tones = [];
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
    this.pattern();
    this.timer = this.timers.setInterval(() => this.pattern(), 1000);
  }

  /** Three tones, scheduled ahead on the audio clock. */
  pattern() {
    const { context } = this;
    const begin = context.currentTime;
    for (let i = 0; i < 3; i++) {
      const oscillator = context.createOscillator();
      const gain = context.createGain();
      const at = begin + i * 0.25;
      oscillator.type = "square";
      oscillator.frequency.value = 880;
      gain.gain.setValueAtTime(0.0001, at);
      gain.gain.linearRampToValueAtTime(0.25, at + 0.01);
      gain.gain.setValueAtTime(0.25, at + 0.14);
      gain.gain.linearRampToValueAtTime(0.0001, at + 0.16);
      oscillator.connect(gain);
      gain.connect(context.destination);
      oscillator.start(at);
      oscillator.stop(at + 0.17);
      oscillator.onended = () => (this.tones = this.tones.filter((t) => t !== oscillator));
      this.tones.push(oscillator);
    }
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
