import { describe, expect, it } from "vitest";
import { Beeper } from "./beep.js";

function rig() {
  const made = [];
  const context = {
    currentTime: 10,
    resumed: 0,
    resume() { this.resumed++; },
    destination: {},
    createOscillator: () => {
      const tone = { frequency: {}, connect() {}, started: null, stopped: [], start(at) { this.started = at; }, stop(at) { this.stopped.push(at); } };
      made.push(tone);
      return tone;
    },
    createGain: () => ({ gain: { setValueAtTime() {}, linearRampToValueAtTime() {} }, connect() {} }),
  };
  const timers = { set: [], cleared: [], setInterval(f, ms) { this.set.push([f, ms]); return this.set.length; }, clearInterval(id) { this.cleared.push(id); } };
  return { beeper: new Beeper({ createContext: () => context, timers }), context, made, timers };
}

describe("Beeper", () => {
  it("beeps at once and then every second until stopped", () => {
    const { beeper, context, made, timers } = rig();
    beeper.start();
    expect(beeper.ringing).toBe(true);
    expect(context.resumed).toBe(1);
    expect(made.map((t) => t.started)).toEqual([10, 10.25, 10.5]);
    expect(timers.set[0][1]).toBe(1000);
    // Starting again while it rings does nothing.
    beeper.start();
    expect(made.length).toBe(3);
    timers.set[0][0]();
    expect(made.length).toBe(6);
    beeper.stop();
    expect(beeper.ringing).toBe(false);
    expect(timers.cleared).toEqual([1]);
    // The tones that were scheduled are cut off.
    expect(made.every((t) => t.stopped.length >= 2)).toBe(true);
    beeper.stop();
    expect(timers.cleared).toEqual([1]);
  });

  it("does not throw where there is no audio", () => {
    const beeper = new Beeper({ createContext: () => { throw new Error("no audio"); }, timers: {} });
    beeper.start();
    expect(beeper.ringing).toBe(false);
  });
});
