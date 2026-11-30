// Audio sample helpers shared by the page and the worklets: float <-> PCM16 and a streaming
// resampler. Plain functions, no browser APIs, so they can be tested in node.

/** Float samples in [-1, 1] to little-endian PCM16 values (clamped, rounded). */
export function floatToPcm16(input) {
  const out = new Int16Array(input.length);
  for (let i = 0; i < input.length; i++) {
    const s = Math.max(-1, Math.min(1, input[i]));
    out[i] = Math.min(32767, Math.round(s * 32768));
  }
  return out;
}

export function pcm16ToFloat(input) {
  const out = new Float32Array(input.length);
  for (let i = 0; i < input.length; i++) out[i] = input[i] / 32768;
  return out;
}

/**
 * Binary frames of the server arrive in arbitrary pieces; this turns them into samples and
 * keeps a lone trailing byte for the next piece.
 */
export class PcmUnpacker {
  constructor() {
    this.carry = null;
  }
  push(buffer) {
    let bytes = new Uint8Array(buffer);
    if (this.carry !== null) {
      const joined = new Uint8Array(bytes.length + 1);
      joined[0] = this.carry;
      joined.set(bytes, 1);
      bytes = joined;
      this.carry = null;
    }
    if (bytes.length % 2) {
      this.carry = bytes[bytes.length - 1];
      bytes = bytes.subarray(0, bytes.length - 1);
    }
    const out = new Int16Array(bytes.length / 2);
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    for (let i = 0; i < out.length; i++) out[i] = view.getInt16(i * 2, true);
    return out;
  }
}

/** Samples as the bytes of a binary WebSocket frame (little-endian, whatever the host is). */
export function pcm16ToBytes(samples) {
  const buffer = new ArrayBuffer(samples.length * 2);
  const view = new DataView(buffer);
  for (let i = 0; i < samples.length; i++) view.setInt16(i * 2, samples[i], true);
  return buffer;
}

/**
 * Streaming resampler with state across calls. Downsampling averages over the span of each
 * output sample (a box filter, which keeps most of the aliasing out of speech); upsampling
 * interpolates linearly.
 */
export class Resampler {
  constructor(inRate, outRate) {
    this.ratio = inRate / outRate;
    this.pos = 0; // position of the next output sample in `buf`, in input samples
    this.buf = new Float32Array(0);
  }

  process(input) {
    if (this.ratio === 1) return Float32Array.from(input);
    const buf = new Float32Array(this.buf.length + input.length);
    buf.set(this.buf, 0);
    buf.set(input, this.buf.length);
    const out = [];
    const ratio = this.ratio;
    let pos = this.pos;
    if (ratio > 1) {
      for (;;) {
        const end = pos + ratio;
        const last = Math.ceil(end - 1e-9);
        if (last > buf.length) break;
        let sum = 0;
        for (let i = Math.floor(pos); i < last; i++) {
          sum += buf[i] * (Math.min(i + 1, end) - Math.max(i, pos));
        }
        out.push(sum / ratio);
        pos = end;
      }
    } else {
      for (;;) {
        const i = Math.floor(pos);
        if (i + 1 >= buf.length) break;
        const frac = pos - i;
        out.push(buf[i] * (1 - frac) + buf[i + 1] * frac);
        pos += ratio;
      }
    }
    const drop = Math.max(0, Math.min(buf.length, Math.floor(pos)));
    this.buf = buf.slice(drop);
    this.pos = pos - drop;
    return Float32Array.from(out);
  }
}

/** Root mean square of PCM16 samples, 0 to 1. */
export function rms(samples) {
  if (!samples.length) return 0;
  let sum = 0;
  for (let i = 0; i < samples.length; i++) sum += samples[i] * samples[i];
  return Math.sqrt(sum / samples.length) / 32768;
}

/** Cuts a stream of PCM16 chunks into frames of a fixed size. */
export class FrameSlicer {
  constructor(size) {
    this.size = size;
    this.rest = new Int16Array(0);
  }
  push(chunk) {
    let data = chunk;
    if (this.rest.length) {
      data = new Int16Array(this.rest.length + chunk.length);
      data.set(this.rest, 0);
      data.set(chunk, this.rest.length);
    }
    const frames = [];
    let at = 0;
    for (; at + this.size <= data.length; at += this.size) frames.push(data.slice(at, at + this.size));
    this.rest = data.slice(at);
    return frames;
  }
  reset() {
    this.rest = new Int16Array(0);
  }
}
