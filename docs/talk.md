# The `/talk` kiosk page

`/talk` is a full-screen page for a voice device: a Raspberry Pi 5 with a touchscreen, a microphone and a speaker, running Chromium in kiosk mode. minagent runs on another machine; the Pi only shows the page. The wake word and the voice activity detection run in the browser (WebAssembly, no cloud); speech to text, the agent and text to speech run on the server (see [voice-plan.md](voice-plan.md) for the protocol of `/api/talk`).

The page needs no admin login. It asks once for a **device token** and then talks to `/api/talk` only; the rest of the API stays behind the password.

## What the page does

- **Idle:** a big clock and the date. The wake word is listened for locally (default "hey jarvis").
- **Listening:** after the wake word, a tap on the big button, a follow-up window after an answer, or after the agent asked a question. The level ring moves with the microphone. Nothing is sent to the server until the voice activity detector (Silero VAD) hears speech; the half second before is sent too, so the first word is not cut. When you stop speaking (0.8 s of silence) the utterance ends. An utterance is cut off after 30 s.
- **Thinking / speaking:** the transcript, the tool being run and the answer text appear on screen; the answer is played sentence by sentence without gaps.
- **Barge-in:** saying the wake word while the agent thinks or speaks stops it (`cancel`, playback is flushed) and starts listening; the **Stop** button does the same without listening.
- **Follow-up:** for 5 s after an answer (10 s after a question) the page listens without wake word.
- **Questions** (`ask_user`) are spoken and shown as a dialog with the options as big buttons; speaking the answer works too. **Approvals** are a dialog with Allow and Deny, never decided by voice.
- **Settings (the gear):** wake word model (`hey jarvis`, `alexa`, `hey mycroft`, `hey rhasspy`), sensitivity threshold with a live score, and **Unpair**.
- **Connection:** a dot shows the state; if it is lost the page reconnects with a growing wait (1 s up to 30 s) and has a Retry button. If the server refuses the token the page returns to the pairing screen.

## Pairing

1. In the admin UI open **Devices** (🎙), create a device for an agent and copy its token (it is shown once).
2. On the Pi open `http://<server>:8080/talk` (or the HTTPS address, below). Type the token in the big input field (the on-screen keyboard of Raspberry Pi OS or `wvkbd`/Squeekboard opens by itself on touch) and press Pair.
3. The token is kept in the browser's `localStorage`. **Unpair** (settings) or a refused token removes it. Renewing or deleting the device in the admin UI disconnects the screen, which then asks for the new token.

## Raspberry Pi 5 setup

Hardware:

- Raspberry Pi 5 (4 GB is enough) with the official 27 W supply and a touchscreen (the official Touch Display 2, or any HDMI/DSI touch panel).
- A **USB conference speakerphone with hardware echo cancellation** (Jabra Speak, Anker PowerConf, eMeet, ...), used as microphone and speaker. It keeps the agent's own voice out of the microphone, which makes barge-in by wake word work. The page also asks Chromium for software echo cancellation, noise suppression and automatic gain, but a speakerphone is much better. Select it as the default input and output in Raspberry Pi OS (PipeWire).

Software (Raspberry Pi OS with desktop, 64-bit, Bookworm or later, Wayland or X11):

```sh
sudo apt update && sudo apt install -y chromium-browser   # `chromium` on newer releases
```

A secure context is required for the microphone (`getUserMedia`): `localhost` is one, a plain `http://<server>:8080` is not. There are two ways.

**A. HTTPS reverse proxy in front of minagent** (recommended). With [Caddy](https://caddyserver.com) on the server and a name that resolves in your LAN (Caddy makes a certificate from its own CA for `tls internal`; install its root certificate on the Pi: `caddy trust` on the server, then copy `/var/lib/caddy/.local/share/caddy/pki/authorities/local/root.crt` to the Pi and `sudo cp root.crt /usr/local/share/ca-certificates/ && sudo update-ca-certificates`; Chromium on Linux also has its own store: Settings, Privacy and security, Security, Manage certificates, Authorities, Import). For a public name Caddy gets a Let's Encrypt certificate by itself and you need none of this.

```caddyfile
agent.example.lan {
    tls internal
    reverse_proxy 127.0.0.1:8080
}
```

WebSockets (`/api/talk`) and server-sent events pass through `reverse_proxy` without further settings. Then the address is `https://agent.example.lan/talk`.

**B. A Chromium flag, for a trusted LAN:** treat the plain HTTP address as secure. No certificates, but anyone on the network can read the traffic, including the device token and the audio.

```
--unsafely-treat-insecure-origin-as-secure=http://<server>:8080
```

Autostart Chromium in kiosk mode. With the default labwc/Wayland session of Raspberry Pi OS, add to `~/.config/labwc/autostart` (on X11/LXDE use `~/.config/lxsession/LXDE-pi/autostart` with `@` in front of the line):

```sh
chromium-browser --kiosk --noerrdialogs --disable-infobars --check-for-update-interval=31536000 \
  --use-fake-ui-for-media-stream --autoplay-policy=no-user-gesture-required \
  --user-data-dir=/home/pi/kiosk-profile \
  https://agent.example.lan/talk &
```

(for option B add `--unsafely-treat-insecure-origin-as-secure=http://<server>:8080` and use that address). What the flags do:

- `--kiosk` full screen without browser chrome.
- `--use-fake-ui-for-media-stream` grants the microphone without the permission prompt ("fake UI" means the prompt is skipped, the real microphone is used).
- `--autoplay-policy=no-user-gesture-required` lets the page play the answer without a touch first (after a reboot nobody has touched the page yet).
- `--user-data-dir` keeps the profile (and the paired token) in a fixed place.

Also in Raspberry Pi OS: disable screen blanking (`raspi-config`, Display options, Screen Blanking: off) and hide the mouse cursor (`unclutter` on X11; labwc hides it for touch by itself). Reboot and the clock should appear within a few seconds; the first start loads about 23 MB of models and the WebAssembly runtime from your server, later starts use the browser cache.

## Wake word models and licenses

The page uses the pretrained English models of [openWakeWord](https://github.com/dscripka/openWakeWord) (`hey_jarvis`, `alexa`, `hey_mycroft`, `hey_rhasspy`) and Silero VAD v5, run by [onnxruntime-web](https://www.npmjs.com/package/onnxruntime-web) (MIT) in single-threaded WebAssembly. The models are taken from the npm packages `openwakeword-wasm-browser` (MIT; only its model files are used) and `@ricky0123/vad-web` (ISC; only the Silero file). openWakeWord's code is Apache-2.0, **its pretrained models are licensed CC BY-NC-SA 4.0: not for commercial use.** Check that before using it in a product; custom models for other words can be trained with openWakeWord and added to `web/scripts/fetch-models.mjs`.

`npm run fetch-models` (run automatically before `npm run build` and `npm run dev`) copies the model files from `web/node_modules` into `web/public/talk-assets/`, from where Vite puts them into `web/dist` and the binary embeds them: the kiosk loads nothing from a CDN and works on a LAN without internet. If a file is missing the script says so; the page itself shows "Wake word model not loaded" (the push-to-talk button keeps working) and falls back to a simple volume threshold when the VAD model is missing.

## Development

`cd web && npm install && npm run dev` serves the pages with hot reload and forwards `/api` (including the WebSocket) to a running `agent --web` (`AGENT_URL`, default `http://127.0.0.1:8080`); the kiosk page is `http://localhost:5173/talk.html` (`localhost` is a secure context). `npm test` runs the unit tests (vitest): PCM conversion and resampling, the playback queue, the endpointer, the reconnecting socket, the state machine of the page (`controller.js`, with fakes for socket, player and models) and, when the models are present, the real wake word and VAD models on a recorded clip. To try the page without a microphone, Chromium can play a file as microphone: `--use-fake-device-for-media-stream --use-file-for-fake-audio-capture=clip.wav`.

## Troubleshooting

- **"Microphone not available"** on the page: not a secure context (see above), no microphone, or the permission was denied (without `--use-fake-ui-for-media-stream` Chromium asks once).
- **No sound:** check the default output device; the page plays at the speech rate of the server (24 kHz for OpenAI) and Chromium resamples.
- **The agent hears itself / the wake word triggers during answers:** use a speakerphone with echo cancellation, lower the volume, or raise the threshold in the settings.
- **The wake word triggers too rarely or too often:** the settings show the live score; lower the threshold for more triggers.
- **`error` text on the screen:** it comes from the server (for example a missing API key for speech to text); see the server's connections and the agent's `stt`/`tts` settings.
