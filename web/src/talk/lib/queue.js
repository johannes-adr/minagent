// The playback queue that runs inside the playback worklet: PCM16 chunks in, float samples
// out, gapless. A plain class so it can be tested without an audio device.

export class PlaybackQueue {
  /** `prebuffer`: samples to collect before playing starts (or after an underrun). */
  constructor(prebuffer = 0) {
    this.prebuffer = prebuffer;
    this.chunks = [];
    this.offset = 0; // read position in chunks[0]
    this.buffered = 0;
    this.playing = false;
    this.forced = false; // a flush: play what there is, however little
    this.received = 0; // samples pushed since the last clear (the page compares it to its own count)
  }

  push(samples) {
    if (samples.length) {
      this.chunks.push(samples);
      this.buffered += samples.length;
      this.received += samples.length;
    }
  }

  /** The current sentence is complete: start even if less than the prebuffer arrived. */
  flush() {
    this.forced = true;
  }

  clear() {
    this.chunks = [];
    this.offset = 0;
    this.buffered = 0;
    this.received = 0;
    this.playing = false;
    this.forced = false;
  }

  /**
   * Fills `out` (Float32Array) and returns what happened: "silence" (nothing was played),
   * "playing", or "drained" (the last samples went out in this call).
   */
  read(out) {
    if (!this.playing) {
      if (this.buffered === 0 || (this.buffered < this.prebuffer && !this.forced)) {
        out.fill(0);
        return "silence";
      }
      this.playing = true;
    }
    let at = 0;
    while (at < out.length && this.chunks.length) {
      const chunk = this.chunks[0];
      const take = Math.min(out.length - at, chunk.length - this.offset);
      for (let i = 0; i < take; i++) out[at + i] = chunk[this.offset + i] / 32768;
      at += take;
      this.offset += take;
      this.buffered -= take;
      if (this.offset >= chunk.length) {
        this.chunks.shift();
        this.offset = 0;
      }
    }
    out.fill(0, at);
    if (this.chunks.length === 0) {
      this.playing = false;
      this.forced = false;
      return "drained";
    }
    return "playing";
  }
}
