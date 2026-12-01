# The `/talk` kiosk page

`/talk` is a full-screen page for a voice device: a Raspberry Pi 5 with a touchscreen, a microphone and a speaker, running Chromium in kiosk mode. minagent runs on another machine; the Pi only shows the page. The wake word and the voice activity detection run in the browser (WebAssembly, no cloud); the live voice model (GPT-Live) and the agent run on the server (see [voice-plan.md](voice-plan.md) for the protocol of `/api/talk`).

The page needs no admin login. It asks once for a **device token** and then talks to `/api/talk` only; the rest of the API stays behind the password.

## What the page does

- **Idle:** a big clock and the date. The wake word is listened for locally (default "hey jarvis").
- **Listening:** after the wake word, a tap on the big button, a follow-up window after an answer, or after the agent asked a question. The level ring moves with the microphone. Nothing is sent to the server until the voice activity detector (Silero VAD) hears speech; the half second before is sent too, so the first word is not cut. When you stop speaking (0.8 s of silence) the utterance ends. An utterance is cut off after 30 s.
- **Thinking / speaking:** the transcript, the tool being run and the words of the voice appear on screen; the voice plays as it is generated.
- **Barge-in:** saying the wake word while the agent thinks or speaks stops it (`cancel`, playback is flushed) and starts listening; the **Stop** button does the same without listening. Speaking over the voice does it too (on by default, switch off in the page's settings where the microphone hears the voice despite echo cancellation).
- **Follow-up:** for 3 s after an answer (6 s after a question) the page listens without wake word.
- **Questions** (`ask_user`) are spoken and shown as a dialog with the options as big buttons; speaking the answer works too. **Approvals** are a dialog with Allow and Deny, never decided by voice.
- **Settings (the gear):** wake word model (`hey jarvis`, `alexa`, `hey mycroft`, `hey rhasspy`), sensitivity threshold with a live score, and **Unpair**.
- **Connection:** a dot shows the state; if it is lost the page reconnects with a growing wait (1 s up to 30 s) and has a Retry button. If the server refuses the token the page returns to the pairing screen.

## Widgets (timers, alarms, reminders)

Scripts can show small pieces of plain HTML on the page, below the answer: a countdown, an alarm time, a reminder with a button. The server and the page do not know what they are for; timers, alarms and reminders are the built-in skills `timers-alarms` and `reminders` (list them in the agent's `skills:`), which use two globals of `execute_javascript`, `schedule` (call a skill function later, see [its README](../src/tools/execute_javascript/README.md)) and `device` (`say`, `show`, `hide`, `list`).

- The page sanitizes the HTML with a small whitelist (`div p span h1-h3 ul ol li strong em br time button`; the attributes `data-countdown`, `data-clock`, `datetime`, `data-action`): no scripts, styles, links or event handlers. Everything is inserted unstyled and gets neutral CSS.
- Three generic conventions give it life: `<time data-countdown="ISO or epoch ms">` counts down (`mm:ss`, `h:mm:ss`) with the server's clock (every `widget` message carries `now`, so a Pi with a wrong clock still counts right); `<time data-clock="ISO">` shows `HH:MM` (with the weekday if it is not today); `<button data-action="x">` sends `widget_event` to the server, which calls the function the widget's `on` names for `x`.
- A widget with `alarm: true` makes the page play a looping beep (WebAudio, no file) until the widget is removed or replaced. The page needs the autoplay flag of the setup below, or a touch, to be allowed to make sound.
- **Media:** `<video data-src="https://host/file.mp4" data-on-ended="close"></video>` (and `<audio>`, `<img>`) is the one thing a widget loads from outside, and only if its host is in the setting `talk.media_hosts` (`AGENT_TALK_MEDIA_HOSTS`, empty by default). The server sends the list with `ready` and `device.show` refuses a widget with another host (the error names the setting); the page drops such tags as well. The page makes the real element itself: a widget with a video fills almost the whole screen; it plays with sound, `playsinline`, and the page shows a big play button if the browser refuses autoplay. A tap on the video toggles play and pause. The video waits while the voice is still thinking or speaking (so that it does not talk over the voice's announcement). `data-on-ended="x"` sends `widget_event` `{id, action: "x"}` when it ends, like a button. Showing the same widget id again does not restart a video whose `data-src` did not change.
- **Images:** `<img data-src="https://host/picture.jpg">` follows the same host rule; the page turns it into an `<img>` of at most half the screen height.
- **`init.js`:** the user's own module next to `settings.json` (copy `init.example.js`; it is outside `work/`, so the model's scripts can't change it, and git ignores it). Whenever a device connects, the server calls its `ready({}, { device })`, with the hosts of `javascript.allowed_hosts` (writes included: it is the user's own code); nobody is asked and the model is not involved. It may show widgets and plan calls of its own functions (`schedule.call({ module: "init.js", fn, ... })`), which keep these rights. It runs on every reconnect, so it should not plan a job twice (check `schedule.list({ module: "init.js" })`). The example shows a picture frame of a public iCloud album (skill `icloud-album`, link in `work/.icloudalbum`) and the widget "Demnächst" with the next appointments of the iCloud calendars (skill `icloud-calendar`) and the coming reminders.
- **While media plays** the page does not start utterances: no voice activity detection, no barge-in, no follow-up window, so the newscaster's voice is never taken for the user's and no microphone audio is sent. The **wake word stays on** with a threshold 0.15 higher (`MEDIA_THRESHOLD_BOOST` in `controller.js`); when it fires (or the talk button is touched) the media is paused and the page listens as usual. The media stays paused after the answer; a tap on it resumes. A pause by the user is respected: a widget shown again does not start it.
- `device.say(text)` has the live voice say it if a live session is open (it is closed after 10 s without an utterance), otherwise the page shows it as a note. The widgets are the reliable part of an alarm.
- Widgets are kept in the server's memory per device and sent again after a reconnect; a server restart forgets them, the scheduled jobs (`schedules/` next to the settings file) stay.
- The times scripts give as local times use the `timezone` setting (an IANA name, default the system's), and every task the voice hands to the agent starts with the current local time, because the model can not know it.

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

`cd web && npm install && npm run dev` serves the pages with hot reload and forwards `/api` (including the WebSocket) to a running `agent --web` (`AGENT_URL`, default `http://127.0.0.1:8080`); the kiosk page is `http://localhost:5173/talk.html` (`localhost` is a secure context). `npm test` runs the unit tests (vitest): PCM conversion and resampling, the playback queue, the endpointer, the reconnecting socket, the state machine of the page (`controller.js`, with fakes for socket, player and models) and, when the models are present, the real wake word and VAD models on a recorded clip. `talk.html?mock` shows the kiosk without a server, with made-up state and widgets (`?mock=speaking`, `?mock=photo`, ...; a bar at the top or ← → switch scenes, `h` hides the bar): for working on the look. To try the page without a microphone, Chromium can play a file as microphone: `--use-fake-device-for-media-stream --use-file-for-fake-audio-capture=clip.wav`.

## Troubleshooting

- **"Microphone not available"** on the page: not a secure context (see above), no microphone, or the permission was denied (without `--use-fake-ui-for-media-stream` Chromium asks once).
- **No sound:** check the default output device; the page plays at the rate of the voice (24 kHz) and Chromium resamples.
- **The agent hears itself / the wake word triggers during answers:** use a speakerphone with echo cancellation, lower the volume, or raise the threshold in the settings.
- **The wake word triggers too rarely or too often:** the settings show the live score; lower the threshold for more triggers.
- **`error` text on the screen:** it comes from the server (for example a missing API key for the live voice); see the server's connections and the agent's `live` setting.
