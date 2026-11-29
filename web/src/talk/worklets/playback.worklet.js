// Runs in the audio thread: plays the PCM16 chunks the page posts, one after the other
// without gaps. The context runs at the rate of the speech, so samples go out as they are.
import { PlaybackQueue } from "../lib/queue.js";

class Playback extends AudioWorkletProcessor {
  constructor(options) {
    super();
    const prebufferMs = options.processorOptions?.prebufferMs ?? 120;
    this.queue = new PlaybackQueue(Math.round((sampleRate * prebufferMs) / 1000));
    this.port.onmessage = ({ data }) => {
      if (data.type === "push") this.queue.push(data.samples);
      else if (data.type === "flush") this.queue.flush();
      else if (data.type === "clear") this.queue.clear();
    };
  }

  process(_inputs, outputs) {
    const out = outputs[0][0];
    const result = this.queue.read(out);
    for (let c = 1; c < outputs[0].length; c++) outputs[0][c].set(out);
    if (result === "drained") this.port.postMessage({ type: "drained", received: this.queue.received });
    return true;
  }
}

registerProcessor("playback", Playback);
