// Plays a stream through a WebRTC connection of the page with itself, into an <audio> element.
//
// Why: the browser's echo cancellation (getUserMedia `echoCancellation`) only removes from the
// microphone what it knows is being played. Audio that WebAudio sends straight to the speakers
// is not reliably among it, so the microphone hears the voice and the page takes it for the
// user. Audio that arrives over WebRTC and plays in a media element is the case echo
// cancellation was built for (calls), so it becomes the reference and is cancelled.
//
// Both peers live in this page; candidates go straight from one to the other, nothing leaves
// the machine. Opus is asked for a high bitrate so the voice doesn't sound like a phone call.

const OPUS = "maxaveragebitrate=128000;stereo=0;useinbandfec=1;usedtx=0";

/** `sdp` with the Opus parameters above on the Opus payload (the sender encodes by them). */
export function tuneOpus(sdp) {
  const match = sdp.match(/a=rtpmap:(\d+) opus\/48000[^\r\n]*/i);
  if (!match) return sdp;
  const pt = match[1];
  const fmtp = new RegExp(`a=fmtp:${pt} ([^\\r\\n]*)`);
  if (fmtp.test(sdp)) {
    return sdp.replace(fmtp, (_, params) => {
      const kept = params.split(";").filter((p) => p && !/^(maxaveragebitrate|stereo|useinbandfec|usedtx)=/.test(p));
      return `a=fmtp:${pt} ${[...kept, OPUS].join(";")}`;
    });
  }
  return sdp.replace(match[0], `${match[0]}\r\na=fmtp:${pt} ${OPUS}`);
}

function withTimeout(promise, ms, what) {
  let timer;
  const timeout = new Promise((_, reject) => (timer = setTimeout(() => reject(new Error(`${what} timed out`)), ms)));
  return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
}

/**
 * Sends `stream` through a local WebRTC loopback and plays what comes out in an audio element.
 * Resolves to `{ audio, close() }` once it is connected; rejects (and cleans up) if WebRTC is
 * missing or doesn't connect within `timeoutMs`, so the caller can play the stream directly.
 */
export async function loopback(stream, {
  Peer = globalThis.RTCPeerConnection,
  createAudio = () => new Audio(),
  timeoutMs = 3000,
} = {}) {
  if (!Peer) throw new Error("no WebRTC");
  const send = new Peer();
  const receive = new Peer();
  let audio = null;
  const close = () => {
    send.close();
    receive.close();
    if (audio) {
      audio.pause?.();
      audio.srcObject = null;
    }
  };
  try {
    send.onicecandidate = ({ candidate }) => candidate && receive.addIceCandidate(candidate).catch(() => {});
    receive.onicecandidate = ({ candidate }) => candidate && send.addIceCandidate(candidate).catch(() => {});
    const arrived = new Promise((resolve) => {
      receive.ontrack = (event) => resolve(event.streams?.[0] ?? new MediaStream([event.track]));
    });
    const connected = new Promise((resolve, reject) => {
      receive.onconnectionstatechange = () => {
        if (receive.connectionState === "connected") resolve();
        if (receive.connectionState === "failed") reject(new Error("WebRTC loopback failed"));
      };
    });
    for (const track of stream.getTracks()) send.addTrack(track, stream);

    const offer = await send.createOffer();
    await send.setLocalDescription(offer);
    await receive.setRemoteDescription(offer);
    const answer = await receive.createAnswer();
    await receive.setLocalDescription(answer);
    // The sender encodes by the parameters of the answer it gets.
    await send.setRemoteDescription({ type: "answer", sdp: tuneOpus(answer.sdp) });

    const remote = await withTimeout(arrived, timeoutMs, "WebRTC track");
    await withTimeout(connected, timeoutMs, "WebRTC connection");
    audio = createAudio();
    audio.autoplay = true;
    audio.srcObject = remote;
    audio.play?.()?.catch(() => {}); // blocked until a touch: `resume` tries again
    return { audio, close };
  } catch (error) {
    close();
    throw error;
  }
}
