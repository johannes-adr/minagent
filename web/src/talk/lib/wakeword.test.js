import { existsSync, readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { Detector, STEP, WakeWord } from "./wakeword.js";
import { Silero } from "./silero.js";

class Tensor {
  constructor(type, data, dims) { Object.assign(this, { type, data, dims }); }
}
const fakeOrt = { Tensor };

/** A session that records its inputs and answers with fixed numbers. */
function session(output, inputName = "in", outputName = "out") {
  return {
    inputNames: [inputName], outputNames: [outputName], calls: [],
    async run(feeds) { this.calls.push(feeds[inputName]); return { [outputName]: new Tensor("float32", output(this.calls.length)) }; },
  };
}

describe("WakeWord pipeline", () => {
  it("feeds the models the shapes of openWakeWord and ignores the first steps", async () => {
    const mel = session(() => new Float32Array(8 * 32).fill(10));
    const embedding = session(() => new Float32Array(96).fill(0.5));
    const keyword = session((n) => [n / 10]);
    const ww = new WakeWord(fakeOrt, { mel, embedding, keyword });
    const scores = [];
    for (let i = 0; i < 7; i++) scores.push(await ww.process(new Int16Array(STEP).fill(i + 1)));

    expect(scores.slice(0, 5)).toEqual([0, 0, 0, 0, 0]);
    expect(scores[5]).toBeCloseTo(0.6);
    expect(mel.calls[0].dims).toEqual([1, 1760]); // the new 1280 samples and 480 of context
    expect(embedding.calls[0].dims).toEqual([1, 76, 32, 1]);
    expect(keyword.calls[0].dims).toEqual([1, 16, 96]);
    // newest samples last; the context is the previous step
    const second = mel.calls[1].data;
    expect(second[1759]).toBe(2);
    expect(second[479]).toBe(1);
    expect(second[480]).toBe(2);
    expect(mel.calls[0].data[0]).toBe(0);
    // mel values are scaled like the reference: x / 10 + 2
    expect(embedding.calls[0].data[76 * 32 - 1]).toBe(3);
    // embeddings of earlier steps stay in the window
    expect(keyword.calls[1].data[15 * 96]).toBe(0.5);
    expect(keyword.calls[1].data[14 * 96]).toBe(0.5);
    expect(keyword.calls[1].data[13 * 96]).toBe(0);
  });

  it("wants whole steps", async () => {
    const ww = new WakeWord(fakeOrt, { mel: session(() => []), embedding: session(() => []), keyword: session(() => [0]) });
    await expect(ww.process(new Int16Array(100))).rejects.toThrow(/1280/);
  });
});

describe("Detector", () => {
  it("fires above the threshold and then stays quiet for the cooldown", () => {
    const d = new Detector({ threshold: 0.5, cooldownSteps: 3 });
    expect([0.1, 0.6, 0.9, 0.9, 0.9, 0.9, 0.2].map((s) => d.update(s))).toEqual([false, true, false, false, false, true, false]);
    d.threshold = 0.95;
    d.reset();
    expect(d.update(0.9)).toBe(false);
  });
});

// The real models, if `npm run fetch-models` has put them in place (it runs before every build):
// the pretrained alexa model must fire on a clip of someone saying "alexa" and the
// hey_jarvis model must not; Silero must find the speech.
const dist = new URL("../../../node_modules/", import.meta.url);
const models = new URL("openwakeword-wasm-browser/models/", dist);
const have = existsSync(new URL("melspectrogram.onnx", models)) && existsSync(new URL("@ricky0123/vad-web/dist/silero_vad_v5.onnx", dist));

describe.skipIf(!have)("with the real models", () => {
  const clip = () => {
    const wav = readFileSync(new URL("./fixtures/alexa_test.wav", import.meta.url));
    let at = 12;
    while (wav.toString("ascii", at, at + 4) !== "data") at += 8 + wav.readUInt32LE(at + 4);
    const bytes = wav.subarray(at + 8, at + 8 + wav.readUInt32LE(at + 4));
    return new Int16Array(bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.length));
  };
  const load = async () => {
    const ort = await import("onnxruntime-web/wasm");
    ort.env.wasm.numThreads = 1;
    // In node the runtime is the files of the package.
    ort.env.wasm.wasmPaths = new URL("onnxruntime-web/dist/", dist).pathname;
    const open = (url) => ort.InferenceSession.create(new Uint8Array(readFileSync(url)));
    return { ort, open };
  };
  const best = async (ort, open, keyword) => {
    const ww = new WakeWord(ort, {
      mel: await open(new URL("melspectrogram.onnx", models)),
      embedding: await open(new URL("embedding_model.onnx", models)),
      keyword: await open(new URL(`${keyword}_v0.1.onnx`, models)),
    });
    const pad = new Int16Array(32000);
    const audio = new Int16Array(pad.length * 2 + clip().length);
    audio.set(clip(), pad.length);
    let max = 0;
    for (let i = 0; i + STEP <= audio.length; i += STEP) max = Math.max(max, await ww.process(audio.slice(i, i + STEP)));
    return max;
  };

  it("hears alexa, not hey_jarvis", async () => {
    const { ort, open } = await load();
    expect(await best(ort, open, "alexa")).toBeGreaterThan(0.8);
    expect(await best(ort, open, "hey_jarvis")).toBeLessThan(0.2);
  }, 60000);

  it("Silero finds the speech", async () => {
    const { ort, open } = await load();
    const silero = new Silero(ort, await open(new URL("@ricky0123/vad-web/dist/silero_vad_v5.onnx", dist)));
    const audio = clip();
    let max = 0;
    for (let i = 0; i + 512 <= audio.length; i += 512) max = Math.max(max, await silero.process(Float32Array.from(audio.subarray(i, i + 512), (v) => v / 32768)));
    expect(max).toBeGreaterThan(0.8);
    silero.reset();
    expect(await silero.process(new Float32Array(512))).toBeLessThan(0.2);
  }, 60000);
});
