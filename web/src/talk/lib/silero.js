// Silero VAD v5 on onnxruntime: 512 samples (32 ms at 16 kHz) in, speech probability out.
// The model needs the 64 samples that came before each frame as context.

const CONTEXT = 64;

export class Silero {
  constructor(ort, session) {
    this.ort = ort;
    this.session = session;
    this.sr = new ort.Tensor("int64", [16000n]);
    this.reset();
  }

  reset() {
    this.state = new this.ort.Tensor("float32", new Float32Array(2 * 128), [2, 1, 128]);
    this.context = new Float32Array(CONTEXT);
  }

  /** `frame`: 512 float samples in [-1, 1]. */
  async process(frame) {
    const input = new Float32Array(CONTEXT + frame.length);
    input.set(this.context, 0);
    input.set(frame, CONTEXT);
    this.context = frame.slice(-CONTEXT);
    const out = await this.session.run({
      input: new this.ort.Tensor("float32", input, [1, input.length]),
      state: this.state,
      sr: this.sr,
    });
    this.state = out.stateN;
    return Number(out.output.data[0]);
  }
}

export async function loadSilero(ort, url) {
  const response = await fetch(url);
  if (!response.ok) throw new Error(`silero_vad.onnx: HTTP ${response.status}`);
  const session = await ort.InferenceSession.create(new Uint8Array(await response.arrayBuffer()));
  return new Silero(ort, session);
}
