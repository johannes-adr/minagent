import { describe, expect, it } from "vitest";
import { Beeper, EVERY, LOUD, NOTES, QUIET, STEP, SWELL } from "./beep.js";

function rig() {
  const made = [];
  const peaks = [];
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
    createGain: () => ({ gain: { setValueAtTime() {}, linearRampToValueAtTime(v) { peaks.push(v); }, exponentialRampToValueAtTime() {} }, connect() {} }),
  };
  const timers = { set: [], cleared: [], setInterval(f, ms) { this.set.push([f, ms]); return this.set.length; }, clearInterval(id) { this.cleared.push(id); } };
  return { beeper: new Beeper({ createContext: () => context, timers }), context, made, peaks, timers };
}

describe("Beeper", () => {
  it("chimes at once and then again and again until stopped", () => {
    const { beeper, context, made, timers } = rig();
    const perRing = NOTES.length * 2; // each note and its overtone
    beeper.start();
    expect(beeper.ringing).toBe(true);
    expect(context.resumed).toBe(1);
    expect(made).toHaveLength(perRing);
    // A rising arpeggio: the notes start one after the other, low to high.
    const fundamentals = made.filter((_, i) => i % 2 === 0);
    expect(fundamentals.map((t) => t.frequency.value)).toEqual(NOTES);
    expect(fundamentals.map((t) => +(t.started - 10).toFixed(3))).toEqual(NOTES.map((_, i) => +(0.02 + i * STEP).toFixed(3)));
    expect(made.every((t) => t.type === "sine")).toBe(true);
    expect(timers.set[0][1]).toBe(EVERY);
    // Starting again while it rings does nothing.
    beeper.start();
    expect(made).toHaveLength(perRing);
    timers.set[0][0]();
    expect(made).toHaveLength(2 * perRing);
    beeper.stop();
    expect(beeper.ringing).toBe(false);
    expect(timers.cleared).toEqual([1]);
    // The tones that were scheduled are cut off.
    expect(made.every((t) => t.stopped.length >= 2)).toBe(true);
    beeper.stop();
    expect(timers.cleared).toEqual([1]);
  });

  it("starts quiet and grows louder, and starts quiet again next time", () => {
    const { beeper, peaks, timers } = rig();
    beeper.start();
    expect(peaks[0]).toBeCloseTo(QUIET);
    for (let i = 0; i < SWELL + 3; i++) timers.set[0][0]();
    expect(peaks.at(-2)).toBeCloseTo(LOUD);
    expect(Math.max(...peaks)).toBeCloseTo(LOUD);
    beeper.stop();
    beeper.start();
    expect(peaks.at(-2)).toBeCloseTo(QUIET);
  });

  it("does not throw where there is no audio", () => {
    const beeper = new Beeper({ createContext: () => { throw new Error("no audio"); }, timers: {} });
    beeper.start();
    expect(beeper.ringing).toBe(false);
  });
});
