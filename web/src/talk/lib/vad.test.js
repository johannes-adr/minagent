import { describe, expect, it } from "vitest";
import { EnergyVad, Endpointer } from "./vad.js";

const run = (endpointer, probabilities) => probabilities.map((p) => endpointer.update(p));

describe("Endpointer", () => {
  it("needs a few loud frames to start, and ignores a single click", () => {
    const e = new Endpointer({ startMs: 64 });
    expect(run(e, [0.9, 0.1, 0.9, 0.1])).toEqual([null, null, null, null]);
    expect(run(e, [0.9, 0.9])).toEqual([null, "start"]);
  });

  it("ends after the silence, and a short pause does not end it", () => {
    const e = new Endpointer({ startMs: 32, endSilenceMs: 96 });
    expect(run(e, [0.9])).toEqual(["start"]);
    expect(run(e, [0.1, 0.1, 0.9, 0.1, 0.1, 0.1])).toEqual([null, null, null, null, null, "end"]);
    // and it can start again
    expect(run(e, [0.9])).toEqual(["start"]);
  });

  it("keeps speaking in the hysteresis band", () => {
    const e = new Endpointer({ startMs: 32, endSilenceMs: 64, startThreshold: 0.5, endThreshold: 0.3 });
    e.update(0.9);
    expect(run(e, [0.4, 0.4, 0.4, 0.4])).toEqual([null, null, null, null]);
  });
});

describe("EnergyVad", () => {
  it("calls loud frames speech", async () => {
    const vad = new EnergyVad(0.02);
    expect(await vad.process(new Float32Array(512))).toBe(0);
    expect(await vad.process(new Float32Array(512).fill(0.1))).toBe(1);
  });
});
