import { describe, expect, it } from "vitest";
import { FrameSlicer, PcmUnpacker, Resampler, floatToPcm16, pcm16ToBytes, pcm16ToFloat, rms } from "./pcm.js";

const sine = (rate, hz, seconds, amp = 0.5) =>
  Float32Array.from({ length: Math.round(rate * seconds) }, (_, i) => amp * Math.sin((2 * Math.PI * hz * i) / rate));

/** Frequency estimate from zero crossings (rising). */
function frequency(samples, rate) {
  let crossings = 0;
  for (let i = 1; i < samples.length; i++) if (samples[i - 1] < 0 && samples[i] >= 0) crossings++;
  return (crossings * rate) / samples.length;
}

describe("PCM16", () => {
  it("clamps and rounds floats", () => {
    expect(Array.from(floatToPcm16([0, 1, -1, 2, -2, 0.5]))).toEqual([0, 32767, -32768, 32767, -32768, 16384]);
  });

  it("round-trips through floats", () => {
    const samples = Int16Array.from([0, 1, -1, 12345, -32768, 32767]);
    expect(Array.from(floatToPcm16(pcm16ToFloat(samples)))).toEqual(Array.from(samples));
  });

  it("writes little-endian bytes and reads them back across odd splits", () => {
    const samples = Int16Array.from([1, -2, 0x1234, -32768]);
    const bytes = new Uint8Array(pcm16ToBytes(samples));
    expect(Array.from(bytes.slice(0, 4))).toEqual([1, 0, 0xfe, 0xff]);
    const unpacker = new PcmUnpacker();
    const got = [...unpacker.push(bytes.slice(0, 3).buffer), ...unpacker.push(bytes.slice(3, 4).buffer), ...unpacker.push(bytes.slice(4).buffer)];
    expect(got).toEqual(Array.from(samples));
  });

  it("measures the level", () => {
    expect(rms(new Int16Array(0))).toBe(0);
    expect(rms(Int16Array.from([16384, -16384]))).toBeCloseTo(0.5, 5);
  });
});

describe("Resampler", () => {
  it("keeps the frequency and the duration when downsampling 48 kHz to 16 kHz", () => {
    const out = new Resampler(48000, 16000).process(sine(48000, 440, 1));
    expect(Math.abs(out.length - 16000)).toBeLessThanOrEqual(2);
    expect(frequency(out, 16000)).toBeCloseTo(440, -1);
    expect(Math.max(...out)).toBeGreaterThan(0.45);
    expect(Math.max(...out)).toBeLessThan(0.55);
  });

  it("handles non-integer ratios (44.1 kHz)", () => {
    const out = new Resampler(44100, 16000).process(sine(44100, 300, 1));
    expect(Math.abs(out.length - 16000)).toBeLessThanOrEqual(2);
    expect(frequency(out, 16000)).toBeCloseTo(300, -1);
  });

  it("upsamples by interpolation", () => {
    const out = new Resampler(8000, 16000).process(sine(8000, 200, 1));
    expect(Math.abs(out.length - 16000)).toBeLessThanOrEqual(2);
    expect(frequency(out, 16000)).toBeCloseTo(200, -1);
  });

  it("gives the same samples however the input is cut into blocks", () => {
    const input = sine(48000, 523, 0.5);
    const whole = new Resampler(48000, 16000).process(input);
    const parts = new Resampler(48000, 16000);
    const pieces = [];
    for (let at = 0, size = 128; at < input.length; at += size, size = (size * 7 + 3) % 500 + 1) {
      pieces.push(...parts.process(input.subarray(at, at + size)));
    }
    expect(pieces.length).toBe(whole.length);
    for (let i = 0; i < whole.length; i++) expect(pieces[i]).toBeCloseTo(whole[i], 5);
  });

  it("passes equal rates through", () => {
    const input = Float32Array.from([0.1, 0.2, 0.3]);
    expect(Array.from(new Resampler(16000, 16000).process(input))).toEqual(Array.from(input));
  });
});

describe("FrameSlicer", () => {
  it("cuts a stream into frames and keeps the rest", () => {
    const slicer = new FrameSlicer(4);
    expect(slicer.push(Int16Array.from([1, 2, 3]))).toEqual([]);
    const frames = slicer.push(Int16Array.from([4, 5, 6, 7, 8, 9]));
    expect(frames.map((f) => Array.from(f))).toEqual([[1, 2, 3, 4], [5, 6, 7, 8]]);
    expect(Array.from(slicer.push(Int16Array.from([10, 11, 12]))[0])).toEqual([9, 10, 11, 12]);
  });
});
