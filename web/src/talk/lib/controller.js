// The brain of the page: which state the kiosk is in and what to send or play when something
// happens (a message from the server, a chunk of microphone audio, a wake word, a touch).
// It does no I/O of its own: the socket, the player and the models are passed in, so it can
// be tested with fakes.
//
//   idle ──wake word / tap──▶ listening (armed: waiting for speech; then streaming) ──VAD end──▶ thinking ──audio──▶ speaking
//     ▲                            ▲                                                                                   │
//     └───────────── nothing heard ┴──── follow-up window after `done`, or after a `question` ◀──────────────────────────┘
//
// Audio of an utterance is only sent once the VAD heard speech: `start` goes out with the
// last half second the page kept (so the first word is not cut off), then live audio, then
// `end` when the VAD says the speaker stopped. A wake word, a tap or a follow-up window just
// "arm" the page for that.
//
// While a widget plays media (a video, say) the page does not listen for utterances at all: no
// voice activity detection, no barge-in, no follow-up window, so the newscaster is never taken
// for the user. Microphone audio only ever leaves the page inside an utterance, hence never
// the media's sound. The wake word stays on (a bit less sensitive); it, or a touch on the talk
// button, pauses the media and listens as usual.
//
// The same goes for the beep of a widget with `alarm`: it is sound the VAD could take for speech,
// so while it beeps the page treats it like playing media. The wake word or a touch on the talk
// button mutes the beep (the widget stays); it beeps again when an alarm widget is shown anew.
import * as protocol from "./protocol.js";
import { FrameSlicer, pcm16ToBytes, pcm16ToFloat, PcmUnpacker, rms } from "./pcm.js";
import { Endpointer, FRAME_SAMPLES } from "./vad.js";
import { Detector, STEP } from "./wakeword.js";

export const DEFAULTS = {
  wakeTimeoutMs: 8000, // after the wake word: how long to wait for the first word
  tapTimeoutMs: 10000, // after a tap
  followUpMs: 5000, // after an answer
  questionMs: 10000, // after the agent asked something
  questionWaitMs: 3000, // a question that is not spoken (no audio): listen after this
  maxUtteranceMs: 30000,
  prerollMs: 500,
  endSilenceMs: 800,
  threshold: 0.5, // wake word
  bargeIn: false, // speaking over the voice interrupts it (needs a speakerphone with echo cancellation; the wake word always does)
  bargeMs: 320, // how long that speech has to last
  bargeThreshold: 0.8, // speech probability for it
  mediaBoost: 0.15, // how much higher the wake word threshold is while media plays (the media may sound like it)
};

const SAMPLES_PER_MS = 16;

/** `list` with `item` in place of the one with its id, or at the end. */
function upsert(list, item) {
  return list.some((w) => w.id === item.id) ? list.map((w) => (w.id === item.id ? item : w)) : [...list, item];
}

export class Controller {
  /**
   * `io`: {send(message), sendAudio(arrayBuffer), player: {init(rate), push(int16), flush(),
   * clear(), resume(), busy}, timers: {setTimeout, clearTimeout}, onState(state)}
   */
  constructor(io, config = {}) {
    this.io = io;
    this.config = { ...DEFAULTS, ...config };
    this.timers = io.timers || globalThis;
    this.vad = null;
    this.wake = null;
    this.detector = new Detector({ threshold: this.config.threshold });
    this.endpointer = new Endpointer({ endSilenceMs: this.config.endSilenceMs });
    this.unpacker = new PcmUnpacker();
    this.slicerVad = new FrameSlicer(FRAME_SAMPLES);
    this.slicerWake = new FrameSlicer(STEP);
    this.slicerBarge = new FrameSlicer(FRAME_SAMPLES);
    this.bargeEndpointer = new Endpointer({ startThreshold: this.config.bargeThreshold, startMs: this.config.bargeMs });
    this.bargeBuf = [];
    this.bargeSamples = 0;
    this.bargeWasOn = false;
    this.preroll = [];
    this.prerollSamples = 0;
    this.vadChain = Promise.resolve();
    this.wakeChain = Promise.resolve();
    this.wakeBacklog = 0;
    this.wakeWasOn = false;
    this.epoch = 0;
    this.timer = null;
    this.maxTimer = null;
    this.questionTimer = null;
    this.armed = false;
    this.streaming = false;
    this.muted = false;
    this.mediaPlaying = false;
    this.alarmMuted = false;
    this.resetAnswer();
    this.state = {
      link: "connecting",
      linkText: "",
      phase: "idle",
      listenKind: null,
      speech: false, // the VAD hears speech right now
      level: 0,
      agent: "",
      device: "",
      transcript: "",
      answer: "",
      tool: "",
      question: null,
      approval: null,
      notice: "",
      widgets: [], // what scripts show: [{id, html, alarm}]
      clockOffset: 0, // the server's clock minus this page's, in ms
      mediaHosts: [], // where widgets may load video and audio from (the server's `talk.media_hosts`)
      mediaBlocked: [], // widgets whose media the browser would not start by itself
      alarmMuted: false, // the user spoke or tapped: the beep of the alarm widgets is off until a new one is shown
      wakeScore: 0,
      wake: "off", // off | loading | ready | error
      vad: "off",
      playback: "", // loopback (echo cancellation knows the voice) | direct, see player.js
    };
  }

  // ---- state ----------------------------------------------------------------------------

  set(patch) {
    Object.assign(this.state, patch);
    this.io.onState({ ...this.state });
  }

  resetAnswer() {
    this.doneReceived = false;
    this.heard = false; // some text or audio of the current answer arrived
    this.audioOpen = false;
  }

  setWake(wake) {
    this.wake = wake;
    this.wakeWasOn = false;
    this.set({ wake: wake ? "ready" : "off" });
  }

  setVad(vad) {
    this.vad = vad;
  }

  setBargeIn(on) {
    this.config.bargeIn = on;
  }

  setThreshold(value) {
    this.config.threshold = value;
    this.detector.threshold = this.wakeThreshold();
  }

  /** The wake word threshold now: higher while media plays. */
  wakeThreshold() {
    return this.hush ? Math.min(0.95, this.config.threshold + this.config.mediaBoost) : this.config.threshold;
  }

  /** Whether an alarm widget is beeping. */
  get beeping() {
    return !this.state.alarmMuted && this.state.widgets.some((w) => w.alarm);
  }

  /** Media plays or an alarm beeps: sound the VAD could take for the user. */
  get hush() {
    return this.mediaPlaying || this.beeping;
  }

  /** Something started or stopped playing media (the page tells). */
  setMedia(playing) {
    if (playing === this.mediaPlaying) return;
    this.mediaPlaying = playing;
    this.soundChanged();
  }

  /** The threshold follows; a listening window that was open (it would hear the sound) closes, an utterance goes on. */
  soundChanged() {
    this.detector.threshold = this.wakeThreshold();
    if (this.hush && this.armed && !this.streaming) this.disarm();
  }

  /** The user wants to say something: the beep of the alarm widgets stops (the widgets stay). */
  muteAlarm() {
    if (this.state.alarmMuted || !this.state.widgets.some((w) => w.alarm)) return;
    this.set({ alarmMuted: true });
    this.soundChanged();
  }

  /** The widgets changed: an alarm widget that is shown beeps again, and with none left the mute is over. */
  setWidgets(widgets, fresh = false) {
    const alarm = widgets.some((w) => w.alarm);
    const alarmMuted = alarm && !fresh ? this.state.alarmMuted : false;
    this.set({ widgets, alarmMuted });
    this.soundChanged();
  }

  /** The widgets whose media needs a touch to start. */
  setMediaBlocked(ids) {
    this.set({ mediaBlocked: ids });
  }

  /** Pauses the media: the user wants to say something. */
  pauseMedia() {
    if (!this.mediaPlaying) return;
    this.io.pauseMedia?.();
    this.setMedia(false);
  }

  // ---- the link ---------------------------------------------------------------------------

  /** The socket's status changed. */
  onLink(link, text = "") {
    if (link === "online") {
      this.set({ link, linkText: "" });
      return;
    }
    // Whatever was going on is lost with the connection.
    this.stopEverything();
    this.set({ link, linkText: text, phase: "idle", listenKind: null, question: null, approval: null, notice: "", tool: "" });
  }

  stopEverything() {
    this.clearTimers();
    this.armed = false;
    this.streaming = false;
    this.muted = false;
    this.preroll = [];
    this.prerollSamples = 0;
    this.epoch++;
    this.resetAnswer();
    this.io.player.clear();
  }

  clearTimers() {
    for (const name of ["timer", "maxTimer", "questionTimer"]) {
      this.timers.clearTimeout(this[name]);
      this[name] = null;
    }
  }

  // ---- messages of the server ---------------------------------------------------------------

  handleMessage(message) {
    switch (message.type) {
      case "ready":
        this.io.player.init(message.tts_sample_rate);
        // The server sends the widgets again right after `ready`.
        this.set({ agent: message.agent || "", device: message.device || "", widgets: [], alarmMuted: false, mediaHosts: message.media_hosts || [], ...this.offset(message) });
        break;
      case "widget":
        this.setWidgets(upsert(this.state.widgets, { id: message.id, html: message.html || "", alarm: !!message.alarm }), !!message.alarm);
        this.set(this.offset(message));
        break;
      case "widget_remove":
        this.setWidgets(this.state.widgets.filter((w) => w.id !== message.id));
        break;
      case "transcript":
        this.muted = false;
        this.set({ transcript: message.text || "" });
        break;
      case "text":
        if (this.muted) break;
        this.heard = true;
        this.set({ answer: this.state.answer + (message.text || "") });
        break;
      case "tool":
        if (this.muted || message.agent) break; // a subagent's call is not what the screen shows
        this.set({ tool: message.status === "running" ? message.title || message.name || "" : "" });
        break;
      case "question":
        this.onQuestion(message);
        break;
      case "approval":
        if (message.status) this.set({ approval: this.state.approval?.id === message.id ? null : this.state.approval });
        else this.set({ approval: { id: message.id, name: message.name, title: message.title, args: message.args } });
        break;
      case "audio_start":
        if (this.muted) break;
        this.audioOpen = true;
        this.heard = true;
        if (this.state.phase === "thinking") this.set({ phase: "speaking", tool: "" });
        break;
      case "audio_end":
        if (this.muted) break;
        this.audioOpen = false;
        this.io.player.flush();
        break;
      case "done":
        this.muted = false;
        this.doneReceived = true;
        this.set({ tool: "" });
        this.maybeFinish();
        break;
      case "note":
        if (message.text === "stopped") {
          this.muted = false;
          if (!this.armed && !this.streaming) this.set({ phase: "idle", tool: "" });
        } else {
          this.set({ notice: message.text || "" });
        }
        break;
      case "error":
        this.set({ notice: message.text || "error" });
        break;
      default:
        break;
    }
  }

  /** The clock offset a message with the server's `now` tells (nothing if it has none). */
  offset(message) {
    return typeof message.now === "number" ? { clockOffset: message.now - Date.now() } : {};
  }

  /** A touch on a button of a widget. */
  widgetEvent(id, action) {
    if (this.state.link === "online") this.io.send(protocol.widgetEvent(id, action));
  }

  /** Binary frame: PCM16 of the spoken answer. */
  handleAudio(buffer) {
    if (this.muted) return;
    const samples = this.unpacker.push(buffer);
    if (!samples.length) return;
    this.io.player.push(samples);
    this.heard = true;
    if (this.state.phase === "thinking") this.set({ phase: "speaking", tool: "" });
  }

  onQuestion(message) {
    if (message.status) {
      if (this.state.question?.id === message.id) this.set({ question: null });
      return;
    }
    this.set({ question: { id: message.id, text: message.text || "", options: message.options || [] } });
    // The question is spoken; then the page listens. If nothing is spoken, listen anyway.
    this.timers.clearTimeout(this.questionTimer);
    this.questionTimer = this.timers.setTimeout(() => this.maybeAskListen(), this.config.questionWaitMs);
  }

  /** The player ran dry. */
  onDrained() {
    this.maybeFinish();
    this.maybeAskListen();
  }

  maybeAskListen() {
    const { question, approval, phase } = this.state;
    if (!question || approval || this.audioOpen || this.io.player.busy || this.armed || this.streaming) return;
    if (phase === "listening") return;
    this.arm("question", this.config.questionMs);
  }

  /** `done` came and the speech has been played: listen for a follow-up without wake word. */
  maybeFinish() {
    if (!this.doneReceived || this.audioOpen || this.io.player.busy) return;
    const heard = this.heard;
    this.resetAnswer();
    if (this.state.question || this.armed || this.streaming) return;
    if (heard && !this.hush) this.arm("followup", this.config.followUpMs);
    else this.set({ phase: "idle", tool: "" });
  }

  // ---- listening ----------------------------------------------------------------------------

  /** Waits for speech for `ms`; the utterance starts when the VAD hears it. */
  arm(kind, ms) {
    this.pauseMedia();
    this.clearTimers();
    this.io.player.resume?.();
    this.armed = true;
    this.streaming = false;
    this.preroll = [];
    this.prerollSamples = 0;
    this.slicerVad.reset();
    this.endpointer.reset();
    this.vad?.reset();
    const epoch = ++this.epoch;
    this.vadChain = Promise.resolve();
    this.set({ phase: "listening", listenKind: kind, speech: false });
    this.timer = this.timers.setTimeout(() => {
      if (this.epoch === epoch && this.armed && !this.streaming) this.disarm();
    }, ms);
    // Without a voice activity detector there is nothing to wait for: stream until a tap.
    if (!this.vad) this.beginUtterance();
  }

  disarm() {
    this.clearTimers();
    this.armed = false;
    this.streaming = false;
    this.epoch++;
    this.preroll = [];
    this.prerollSamples = 0;
    this.set({ phase: this.state.question ? "thinking" : "idle", listenKind: null, speech: false });
  }

  beginUtterance() {
    this.clearTimers();
    this.streaming = true;
    this.resetAnswer();
    this.io.send(protocol.start());
    for (const chunk of this.preroll) this.io.sendAudio(pcm16ToBytes(chunk));
    this.preroll = [];
    this.prerollSamples = 0;
    this.set({ transcript: "", answer: "", notice: "", tool: "", speech: true });
    const epoch = this.epoch;
    this.maxTimer = this.timers.setTimeout(() => {
      if (this.epoch === epoch && this.streaming) this.finishUtterance();
    }, this.config.maxUtteranceMs);
  }

  finishUtterance() {
    if (!this.streaming) return;
    this.clearTimers();
    this.streaming = false;
    this.armed = false;
    this.epoch++;
    this.io.send(protocol.end());
    // A voice answer to a question closes its dialog (the server does not say so).
    this.set({ phase: "thinking", listenKind: null, speech: false, question: null });
  }

  /** The user (or the wake word) interrupts what the agent does. */
  cancelAnswer() {
    this.io.send(protocol.cancel());
    this.io.player.clear();
    this.unpacker = new PcmUnpacker();
    this.muted = true;
    this.resetAnswer();
    this.set({ question: null, approval: null, tool: "" });
  }

  busyAnswering() {
    const { phase, question, approval } = this.state;
    return phase === "thinking" || phase === "speaking" || !!question || !!approval;
  }

  // ---- touch ----------------------------------------------------------------------------------

  /** The big button. */
  pttTap() {
    const { phase } = this.state;
    if (this.state.link !== "online") return;
    this.muteAlarm();
    if (phase === "listening") {
      if (this.streaming) this.finishUtterance();
      else this.disarm();
    } else if (phase === "thinking" || phase === "speaking") {
      this.cancelAnswer();
      this.disarm();
    } else {
      this.arm("tap", this.config.tapTimeoutMs);
    }
  }

  /** A word of the wake model was heard. */
  onWake(score) {
    this.set({ wakeScore: score });
    if (this.state.link !== "online") return;
    this.muteAlarm();
    if (this.busyAnswering()) this.cancelAnswer();
    this.arm("wake", this.config.wakeTimeoutMs);
  }

  answerQuestion(text) {
    const question = this.state.question;
    if (!question) return;
    this.io.send(protocol.answer(question.id, text));
    this.timers.clearTimeout(this.questionTimer);
    if (this.armed) this.disarm();
    this.set({ question: null, phase: "thinking" });
  }

  decide(allow) {
    const approval = this.state.approval;
    if (!approval) return;
    this.io.send(protocol.approve(approval.id, allow));
    this.set({ approval: null });
  }

  // ---- microphone -------------------------------------------------------------------------------

  /** 40 ms of the microphone as PCM16 at 16 kHz. */
  onMic(chunk) {
    const online = this.state.link === "online";
    const level = rms(chunk);
    if (this.state.phase === "listening") this.set({ level });
    else if (this.state.level !== 0) this.set({ level: 0 });
    if (!online) return;

    if (this.streaming) {
      this.io.sendAudio(pcm16ToBytes(chunk));
    } else if (this.armed) {
      this.preroll.push(chunk);
      this.prerollSamples += chunk.length;
      while (this.prerollSamples - this.preroll[0].length >= this.config.prerollMs * SAMPLES_PER_MS) {
        this.prerollSamples -= this.preroll.shift().length;
      }
    }

    if (this.armed && this.vad && (this.streaming || !this.hush)) {
      const epoch = this.epoch;
      for (const frame of this.slicerVad.push(chunk)) this.vadChain = this.vadChain.then(() => this.runVad(frame, epoch));
    }

    this.listenForBarge(chunk);

    const wakeOn = !!this.wake && !this.armed && !this.streaming;
    if (wakeOn && !this.wakeWasOn) {
      this.wake.reset();
      this.detector.reset();
      this.slicerWake.reset();
    }
    this.wakeWasOn = wakeOn;
    if (wakeOn) {
      for (const frame of this.slicerWake.push(chunk)) {
        if (this.wakeBacklog > 10) continue; // the CPU is behind: skip rather than lag
        this.wakeBacklog++;
        this.wakeChain = this.wakeChain.then(() => this.runWake(frame));
      }
    }
  }

  /** While the voice speaks, speech of the user (not just the wake word) interrupts it. */
  listenForBarge(chunk) {
    const on = this.config.bargeIn && !!this.vad && !this.hush && this.state.phase === "speaking" && !this.armed && !this.streaming;
    if (!on) {
      if (this.bargeWasOn) {
        this.bargeWasOn = false;
        this.bargeBuf = [];
        this.bargeSamples = 0;
      }
      return;
    }
    if (!this.bargeWasOn) {
      this.bargeWasOn = true;
      this.bargeEndpointer.reset();
      this.slicerBarge.reset();
      this.vad.reset();
    }
    // Keep the last moments, so that the first word is not cut off.
    this.bargeBuf.push(chunk);
    this.bargeSamples += chunk.length;
    while (this.bargeSamples - this.bargeBuf[0].length >= this.config.prerollMs * SAMPLES_PER_MS) {
      this.bargeSamples -= this.bargeBuf.shift().length;
    }
    const epoch = this.epoch;
    for (const frame of this.slicerBarge.push(chunk)) this.vadChain = this.vadChain.then(() => this.runBarge(frame, epoch));
  }

  async runBarge(frame, epoch) {
    if (epoch !== this.epoch || !this.vad || this.state.phase !== "speaking") return;
    let probability;
    try {
      probability = await this.vad.process(pcm16ToFloat(frame));
    } catch {
      return;
    }
    if (epoch !== this.epoch || this.state.phase !== "speaking") return;
    if (this.bargeEndpointer.update(probability) === "start") this.bargeIn();
  }

  /** The user speaks over the voice: stop it and take what is being said as the next utterance. */
  bargeIn() {
    const heard = this.bargeBuf;
    this.bargeBuf = [];
    this.bargeSamples = 0;
    this.bargeWasOn = false;
    this.cancelAnswer();
    this.arm("barge", this.config.wakeTimeoutMs);
    this.preroll = heard;
    this.prerollSamples = heard.reduce((n, c) => n + c.length, 0);
    this.endpointer.speaking = true; // the utterance has begun: the VAD now waits for its end
    this.endpointer.quiet = 0;
    this.beginUtterance();
  }

  async runVad(frame, epoch) {
    if (epoch !== this.epoch || !this.vad) return;
    let probability;
    try {
      probability = await this.vad.process(pcm16ToFloat(frame));
    } catch (error) {
      this.set({ notice: `voice activity detection: ${error.message || error}`, vad: "error" });
      return;
    }
    if (epoch !== this.epoch) return;
    const event = this.endpointer.update(probability);
    if (event === "start" && this.armed && !this.streaming && !this.hush) this.beginUtterance();
    else if (event === "end" && this.streaming) this.finishUtterance();
  }

  async runWake(frame) {
    try {
      const score = await this.wake.process(frame);
      if (this.detector.update(score) && this.state.link === "online") this.onWake(score);
      else this.set({ wakeScore: score });
    } catch (error) {
      this.wake = null;
      this.set({ notice: `wake word: ${error.message || error}`, wake: "error" });
    } finally {
      this.wakeBacklog--;
    }
  }
}
