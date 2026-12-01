import { describe, expect, it, vi } from "vitest";
import { loopback, tuneOpus } from "./loopback.js";
import { Player } from "./player.js";

const SDP = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111 63\r\na=rtpmap:111 opus/48000/2\r\na=fmtp:111 minptime=10;useinbandfec=0\r\na=rtpmap:63 red/48000/2\r\n";

describe("tuneOpus", () => {
  it("sets the Opus parameters on the Opus payload and keeps the others", () => {
    const out = tuneOpus(SDP);
    expect(out).toContain("a=fmtp:111 minptime=10;maxaveragebitrate=128000;stereo=0;useinbandfec=1;usedtx=0");
    expect(out).toContain("a=rtpmap:63 red/48000/2");
  });

  it("adds an fmtp line when there is none, and leaves SDP without Opus alone", () => {
    const bare = "a=rtpmap:96 opus/48000/2\r\n";
    expect(tuneOpus(bare)).toBe("a=rtpmap:96 opus/48000/2\r\na=fmtp:96 maxaveragebitrate=128000;stereo=0;useinbandfec=1;usedtx=0\r\n");
    expect(tuneOpus("a=rtpmap:0 PCMU/8000\r\n")).toBe("a=rtpmap:0 PCMU/8000\r\n");
  });
});

/** Two fake peers that connect to each other like the real ones do. */
function fakePeers({ fail = false } = {}) {
  const all = [];
  class Peer {
    constructor() {
      this.tracks = [];
      this.closed = false;
      this.connectionState = "new";
      all.push(this);
    }
    addTrack(track, stream) { this.tracks.push([track, stream]); }
    async createOffer() { return { type: "offer", sdp: SDP }; }
    async createAnswer() { return { type: "answer", sdp: SDP }; }
    async setLocalDescription(d) { this.local = d; }
    async setRemoteDescription(d) {
      this.remote = d;
      if (d.type === "answer") {
        const [send, receive] = all;
        queueMicrotask(() => {
          const [track, stream] = send.tracks[0];
          receive.ontrack?.({ track, streams: [stream] });
          receive.connectionState = fail ? "failed" : "connected";
          receive.onconnectionstatechange?.();
        });
      }
    }
    async addIceCandidate() {}
    close() { this.closed = true; }
  }
  return { Peer, all };
}

const stream = { getTracks: () => ["track"] };
const fakeAudio = () => ({ play: vi.fn(() => Promise.resolve()), pause: vi.fn(), srcObject: null, paused: true });

describe("loopback", () => {
  it("sends the stream to itself and plays what arrives in an audio element", async () => {
    const { Peer, all } = fakePeers();
    const audio = fakeAudio();
    const loop = await loopback(stream, { Peer, createAudio: () => audio });
    expect(all).toHaveLength(2);
    expect(audio.srcObject).toBe(stream);
    expect(audio.play).toHaveBeenCalled();
    // The sender gets the tuned answer, so it encodes Opus at a high bitrate.
    expect(all[0].remote.sdp).toContain("maxaveragebitrate=128000");
    loop.close();
    expect(all.every((p) => p.closed)).toBe(true);
    expect(audio.srcObject).toBe(null);
  });

  it("rejects and cleans up when WebRTC is missing or fails", async () => {
    await expect(loopback(stream, { Peer: undefined })).rejects.toThrow("no WebRTC");
    const { Peer, all } = fakePeers({ fail: true });
    await expect(loopback(stream, { Peer, createAudio: fakeAudio })).rejects.toThrow("failed");
    expect(all.every((p) => p.closed)).toBe(true);
  });
});

describe("player output", () => {
  const context = () => {
    const destination = { name: "speakers" };
    return {
      destination,
      state: "running",
      audioWorklet: { addModule: async () => {} },
      createMediaStreamDestination: () => ({ stream: "pcm-stream" }),
      close: async () => {},
    };
  };

  it("plays through the loopback when it connects, else directly", async () => {
    const modes = [];
    const close = vi.fn();
    const player = new Player({ createContext: context, workletUrl: "x", loopback: async (s) => ({ audio: { stream: s }, close }), onMode: (m) => modes.push(m) });
    const ctx = context();
    player.context = ctx;
    expect(await player.output(ctx)).toEqual({ stream: "pcm-stream" });
    player.close();
    expect(close).toHaveBeenCalled();

    const broken = new Player({ createContext: context, workletUrl: "x", loopback: async () => { throw new Error("no"); }, onMode: (m) => modes.push(m) });
    const other = context();
    broken.context = other;
    expect(await broken.output(other)).toBe(other.destination);
    const none = new Player({ createContext: context, workletUrl: "x", onMode: (m) => modes.push(m) });
    expect(await none.output(other)).toBe(other.destination);
    expect(modes).toEqual(["loopback", "direct", "direct"]);
  });
});
