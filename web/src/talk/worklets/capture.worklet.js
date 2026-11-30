// Runs in the audio thread: takes the microphone at the context's rate, resamples to 16 kHz
// mono and posts PCM16 chunks of 40 ms to the page.
import { Resampler, floatToPcm16 } from "../lib/pcm.js";

const CHUNK = 640;

class Capture extends AudioWorkletProcessor {
  constructor() {
    super();
    this.resampler = new Resampler(sampleRate, 16000);
    this.pending = new Float32Array(0);
  }

  process(inputs) {
    const input = inputs[0] && inputs[0][0];
    if (!input) return true;
    const resampled = this.resampler.process(input);
    const joined = new Float32Array(this.pending.length + resampled.length);
    joined.set(this.pending, 0);
    joined.set(resampled, this.pending.length);
    let at = 0;
    for (; at + CHUNK <= joined.length; at += CHUNK) {
      const chunk = floatToPcm16(joined.subarray(at, at + CHUNK));
      this.port.postMessage(chunk, [chunk.buffer]);
    }
    this.pending = joined.slice(at);
    return true;
  }
}

registerProcessor("capture", Capture);
