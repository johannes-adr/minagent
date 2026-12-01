// Browser glue: opens the microphone and the socket, loads the models and hands everything
// to the controller. The logic is in the other modules; this file only wires APIs together.
import captureUrl from "../worklets/capture.worklet.js?worker&url";
import playbackUrl from "../worklets/playback.worklet.js?worker&url";
import { Controller } from "./controller.js";
import { Media } from "./media.js";
import { loopback } from "./loopback.js";
import { Player } from "./player.js";
import { socketUrl } from "./protocol.js";
import { TalkSocket } from "./socket.js";
import { EnergyVad } from "./vad.js";
import { loadSilero } from "./silero.js";
import { loadWakeWord } from "./wakeword.js";

const ASSETS = "/talk-assets";
const MISSING = "run `npm run fetch-models` in web/ and rebuild";

export class Engine {
  constructor(settings, onState) {
    this.settings = settings;
    this.onState = onState;
    this.player = new Player({
      createContext: (rate) => new AudioContext({ sampleRate: rate }),
      workletUrl: playbackUrl,
      onDrained: () => this.controller.onDrained(),
      // Through WebRTC so that echo cancellation hears the voice too (see loopback.js).
      loopback: globalThis.RTCPeerConnection ? (stream) => loopback(stream) : null,
      onMode: (playback) => this.controller?.set({ playback }),
    });
    this.controller = new Controller(
      {
        send: (message) => this.socket?.send(message),
        sendAudio: (buffer) => this.socket?.sendAudio(buffer),
        player: this.player,
        pauseMedia: () => this.media.pause(),
        onState,
      },
      { threshold: settings.threshold, bargeIn: settings.bargeIn === true },
    );
    // The video and audio of widgets; the Widgets component hands it what it renders.
    this.media = new Media({
      onPlaying: (playing) => this.controller.setMedia(playing),
      onEnded: (id, action) => this.controller.widgetEvent(id, action),
      onBlocked: (ids) => this.controller.setMediaBlocked(ids),
      onError: (notice) => this.controller.set({ notice }),
    });
    this.socket = null;
    this.mic = null;
    this.ort = null;
    this.loadId = 0;
  }

  async start() {
    this.socket = new TalkSocket({
      url: socketUrl(location),
      token: this.settings.token,
      onStatus: (status, text) => this.controller.onLink(status, text),
      onMessage: (message) => this.controller.handleMessage(message),
      onAudio: (buffer) => this.controller.handleAudio(buffer),
    });
    this.socket.connect();
    await this.startMic();
    // The models come in the background: the push-to-talk button works without them.
    this.loadVad();
    this.loadWake(this.settings.model);
  }

  async startMic() {
    try {
      const stream = await navigator.mediaDevices.getUserMedia({
        audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true },
      });
      const context = new AudioContext();
      await context.audioWorklet.addModule(captureUrl);
      const source = context.createMediaStreamSource(stream);
      const node = new AudioWorkletNode(context, "capture", { numberOfOutputs: 1, outputChannelCount: [1] });
      node.port.onmessage = ({ data }) => this.controller.onMic(new Int16Array(data.buffer ?? data));
      // Some browsers only run a worklet whose output goes somewhere: a silent sink.
      const sink = context.createGain();
      sink.gain.value = 0;
      source.connect(node).connect(sink).connect(context.destination);
      this.mic = { stream, context };
      if (context.state !== "running") context.resume().catch(() => {});
    } catch (error) {
      const secure = window.isSecureContext ? "" : " This page is not a secure context: use HTTPS or the Chromium flag described in docs/talk.md.";
      this.controller.set({ notice: `Microphone not available (${error.name || error}).${secure}` });
    }
  }

  async ortRuntime() {
    if (!this.ort) {
      const ort = await import("onnxruntime-web/wasm");
      ort.env.wasm.numThreads = 1; // threads need cross-origin isolation, which the server does not set
      this.ort = ort;
    }
    return this.ort;
  }

  async loadVad() {
    try {
      const ort = await this.ortRuntime();
      this.controller.setVad(await loadSilero(ort, `${ASSETS}/models/silero_vad_v5.onnx`));
      this.controller.set({ vad: "ready" });
    } catch (error) {
      console.error(error);
      this.controller.setVad(new EnergyVad());
      this.controller.set({ vad: "error", notice: `Voice activity model not loaded (${error.message}); using a volume threshold. To fix: ${MISSING}.` });
    }
  }

  /** Loads (or switches to) a wake word model. */
  async loadWake(model) {
    const id = ++this.loadId;
    this.controller.setWake(null);
    this.controller.set({ wake: "loading" });
    try {
      const ort = await this.ortRuntime();
      const wake = await loadWakeWord(ort, `${ASSETS}/models`, model);
      if (id === this.loadId) this.controller.setWake(wake);
    } catch (error) {
      console.error(error);
      if (id === this.loadId) {
        this.controller.set({ wake: "error", notice: `Wake word model not loaded (${error.message}). Use the talk button, or: ${MISSING}.` });
      }
    }
  }

  setBargeIn(on) {
    this.controller.setBargeIn(on);
  }

  setThreshold(value) {
    this.settings.threshold = value;
    this.controller.setThreshold(value);
  }

  resume() {
    this.player.resume();
    if (this.mic?.context.state !== "running") this.mic?.context.resume().catch(() => {});
  }

  stop() {
    this.loadId++;
    this.socket?.close();
    this.mic?.stream.getTracks().forEach((track) => track.stop());
    this.mic?.context.close().catch(() => {});
    this.player.close();
    this.controller.stopEverything();
  }
}
