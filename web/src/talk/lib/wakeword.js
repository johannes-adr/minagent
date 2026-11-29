// The openWakeWord pipeline (https://github.com/dscripka/openWakeWord) on onnxruntime:
//   audio (16 kHz, 80 ms = 1280 samples per step)
//   -> melspectrogram.onnx   (8 new mel frames per step, computed over 1760 samples)
//   -> embedding_model.onnx  (the last 76 mel frames -> 96 numbers)
//   -> <keyword>.onnx        (the last 16 embeddings -> a score from 0 to 1)
// It follows the streaming code of the Python package. The models take samples at the scale
// of 16-bit PCM (not -1..1).

export const STEP = 1280;
export const MODELS = ["hey_jarvis", "alexa", "hey_mycroft", "hey_rhasspy"];
export const DEFAULT_MODEL = "hey_jarvis";

const MEL_BINS = 32;
const MEL_WINDOW = 76;
const MEL_PER_STEP = 8;
const MEL_CONTEXT = 480; // samples before a step that the spectrogram needs
const EMBEDDING = 96;
const WINDOW = 16; // embeddings the keyword model looks at
const WARMUP = 5; // steps whose scores are ignored (buffers are not filled yet)

export class WakeWord {
  /** `sessions`: {mel, embedding, keyword}, each with `run(feeds)` like an InferenceSession. */
  constructor(ort, sessions) {
    this.ort = ort;
    this.mel = sessions.mel;
    this.embedding = sessions.embedding;
    this.keyword = sessions.keyword;
    this.reset();
  }

  reset() {
    this.raw = new Float32Array(STEP + MEL_CONTEXT); // the last samples, newest at the end
    this.melFrames = Array.from({ length: MEL_WINDOW }, () => new Float32Array(MEL_BINS).fill(1));
    this.embeddings = Array.from({ length: WINDOW }, () => new Float32Array(EMBEDDING));
    this.steps = 0;
  }

  /** Takes exactly STEP PCM16 samples and returns the keyword's score (0 while warming up). */
  async process(samples) {
    if (samples.length !== STEP) throw new Error(`wake word steps are ${STEP} samples, got ${samples.length}`);
    const { Tensor } = this.ort;
    this.raw.copyWithin(0, STEP);
    for (let i = 0; i < STEP; i++) this.raw[this.raw.length - STEP + i] = samples[i];

    const melOut = await this.mel.run({
      [this.mel.inputNames[0]]: new Tensor("float32", this.raw.slice(), [1, this.raw.length]),
    });
    const mel = melOut[this.mel.outputNames[0]].data;
    const frames = Math.min(MEL_PER_STEP, Math.floor(mel.length / MEL_BINS));
    for (let f = 0; f < frames; f++) {
      const frame = new Float32Array(MEL_BINS);
      for (let b = 0; b < MEL_BINS; b++) frame[b] = mel[f * MEL_BINS + b] / 10 + 2;
      this.melFrames.push(frame);
      this.melFrames.shift();
    }

    const flat = new Float32Array(MEL_WINDOW * MEL_BINS);
    this.melFrames.forEach((frame, i) => flat.set(frame, i * MEL_BINS));
    const embedded = await this.embedding.run({
      [this.embedding.inputNames[0]]: new Tensor("float32", flat, [1, MEL_WINDOW, MEL_BINS, 1]),
    });
    this.embeddings.push(Float32Array.from(embedded[this.embedding.outputNames[0]].data).slice(0, EMBEDDING));
    this.embeddings.shift();

    const input = new Float32Array(WINDOW * EMBEDDING);
    this.embeddings.forEach((e, i) => input.set(e, i * EMBEDDING));
    const scored = await this.keyword.run({
      [this.keyword.inputNames[0]]: new Tensor("float32", input, [1, WINDOW, EMBEDDING]),
    });
    this.steps++;
    return this.steps <= WARMUP ? 0 : Number(scored[this.keyword.outputNames[0]].data[0]);
  }
}

/** Turns scores into detections: above the threshold, then quiet for a while. */
export class Detector {
  constructor({ threshold = 0.5, cooldownSteps = 25 } = {}) {
    this.threshold = threshold;
    this.cooldownSteps = cooldownSteps;
    this.cooldown = 0;
  }
  update(score) {
    if (this.cooldown > 0) {
      this.cooldown--;
      return false;
    }
    if (score >= this.threshold) {
      this.cooldown = this.cooldownSteps;
      return true;
    }
    return false;
  }
  reset() {
    this.cooldown = 0;
  }
}

/** Loads the three models of `model` from `base` (a URL prefix such as /talk-assets/models). */
export async function loadWakeWord(ort, base, model) {
  const create = async (name) => {
    const response = await fetch(`${base}/${name}.onnx`);
    if (!response.ok) throw new Error(`${name}.onnx: HTTP ${response.status}`);
    return ort.InferenceSession.create(new Uint8Array(await response.arrayBuffer()));
  };
  const [mel, embedding, keyword] = await Promise.all([
    create("melspectrogram"),
    create("embedding_model"),
    create(`${model}_v0.1`),
  ]);
  return new WakeWord(ort, { mel, embedding, keyword });
}
