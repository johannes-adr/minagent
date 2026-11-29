// Plays the spoken answer: PCM16 chunks go to the playback worklet, which queues them.
// `busy` is true from the first chunk until the worklet reports that everything was played.

export class Player {
  /** `createContext(rate)` makes an AudioContext; `workletUrl` is the playback module. */
  constructor({ createContext, workletUrl, onDrained = () => {} }) {
    Object.assign(this, { createContext, workletUrl, onDrained });
    this.context = null;
    this.node = null;
    this.rate = 0;
    this.sent = 0;
    this.busy = false;
    this.starting = null;
  }

  /** (Re)creates the context when the rate of the server's speech is not the one in use. */
  init(rate) {
    if (this.node && this.rate === rate) return this.starting;
    this.close();
    this.rate = rate;
    this.starting = this.build(rate);
    return this.starting;
  }

  async build(rate) {
    const context = this.createContext(rate);
    this.context = context;
    await context.audioWorklet.addModule(this.workletUrl);
    if (this.context !== context) return;
    const node = new AudioWorkletNode(context, "playback", { outputChannelCount: [1] });
    node.port.onmessage = ({ data }) => {
      if (data.type === "drained" && data.received === this.sent && this.busy) {
        this.busy = false;
        this.onDrained();
      }
    };
    node.connect(context.destination);
    this.node = node;
  }

  push(samples) {
    if (!this.node) return;
    this.sent += samples.length;
    this.busy = true;
    this.node.port.postMessage({ type: "push", samples }, [samples.buffer]);
  }

  /** The sentence is complete; play what has arrived even if it is short. */
  flush() {
    this.node?.port.postMessage({ type: "flush" });
  }

  /** Drops what is queued (barge-in). */
  clear() {
    this.sent = 0;
    this.busy = false;
    this.node?.port.postMessage({ type: "clear" });
  }

  resume() {
    if (this.context && this.context.state !== "running") this.context.resume().catch(() => {});
  }

  close() {
    this.node?.disconnect();
    this.context?.close().catch(() => {});
    this.node = this.context = null;
    this.sent = 0;
    this.busy = false;
  }
}
