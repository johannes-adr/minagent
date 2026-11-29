// Turns per-frame speech probabilities (Silero VAD) into "speech started" / "speech ended".
// Time is counted in frames, so the logic needs no clock.

export const FRAME_SAMPLES = 512; // what Silero VAD takes at 16 kHz: 32 ms
export const FRAME_MS = 32;

export class Endpointer {
  constructor({ startThreshold = 0.5, endThreshold = 0.35, startMs = 64, endSilenceMs = 800 } = {}) {
    this.startThreshold = startThreshold;
    this.endThreshold = endThreshold;
    this.startFrames = Math.max(1, Math.round(startMs / FRAME_MS));
    this.endFrames = Math.max(1, Math.round(endSilenceMs / FRAME_MS));
    this.reset();
  }

  reset() {
    this.speaking = false;
    this.loud = 0; // consecutive frames above the start threshold
    this.quiet = 0; // consecutive frames below the end threshold while speaking
  }

  /** Feeds one probability; returns "start", "end" or null. */
  update(probability) {
    if (!this.speaking) {
      this.loud = probability >= this.startThreshold ? this.loud + 1 : 0;
      if (this.loud >= this.startFrames) {
        this.speaking = true;
        this.quiet = 0;
        return "start";
      }
      return null;
    }
    this.quiet = probability < this.endThreshold ? this.quiet + 1 : 0;
    if (this.quiet >= this.endFrames) {
      this.reset();
      return "end";
    }
    return null;
  }
}

/**
 * A stand-in for Silero VAD when its model cannot be loaded: loud frames count as speech.
 * It has the same two methods as `Silero`.
 */
export class EnergyVad {
  constructor(threshold = 0.02) {
    this.threshold = threshold;
  }
  reset() {}
  async process(frame) {
    let sum = 0;
    for (let i = 0; i < frame.length; i++) sum += frame[i] * frame[i];
    return Math.sqrt(sum / frame.length) >= this.threshold ? 1 : 0;
  }
}
