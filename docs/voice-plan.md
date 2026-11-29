# Agents, connections and voice (`/talk`): plan

Status: phases 1 and 2 are implemented (see "Phase 1: as built" and "Phase 2: as built"), phase 3 is planned. Phases are implemented in order; each ends green (`cargo test`, `npm run build` in `web/`).

Goal: several agents with their own instructions, tools, skills and models; one of them can be spoken to from a Raspberry Pi with a screen (Chromium kiosk) as an Alexa replacement. minagent runs on a server, not on the Pi. Wake word runs locally in the browser; STT, LLM and TTS run at a provider (OpenAI first), behind interfaces so that others can be added.

## Phase 1: connections, agent profiles, parallel sessions

### Connections

A connection is access to a provider: kind, base URL, key. Stored in `connections.json` next to `config.json` (`write_private`, mode 0600), edited on the settings page; keys are never sent back to the page (like `secret` settings today).

```json
{"connections": {
  "openai": {"kind": "openai", "base_url": null, "api_key": "sk-…"},
  "local":  {"kind": "ollama", "base_url": "http://gpu:11434"}
}}
```

- Kinds: `openai`, `anthropic`, `ollama` (the backends `config.rs` has today). `openai` also means "OpenAI-compatible" with a `base_url`.
- The existing `LLM_BACKEND`/`LLM_MODEL`/`*_API_KEY` settings form the implicit connection `default`, so existing setups keep working unchanged.
- A model reference is `<connection>/<model>`, e.g. `openai/gpt-5.5-mini`; `default` alone means the configured backend and model.
- `Config::model()` becomes `model_for(&ModelRef)`.

### Agent profiles

`agents/<name>/AGENT.md`, frontmatter plus instructions, loaded like skills (`tools/skills/mod.rs` is the model; reuse its frontmatter parser). Fields follow Claude Code's subagent format where they overlap:

```yaml
---
name: haushalt                # [a-z0-9-_], = directory name
description: Voice assistant for shopping lists, calendar, lights
llm: openai/gpt-5.5-mini      # optional, default: default
tools: [execute_javascript, use_skill, ask_user]   # optional, default: all
skills: [paperless]           # optional allowlist, default: the configured ones
hosts: [paperless.local]      # optional execute_javascript hosts
writes: approve               # deny | approve | allow, as for hooks
# voice settings, used from phase 2 on:
stt: openai/gpt-4o-mini-transcribe
tts: openai/gpt-4o-mini-tts
voice: alloy
language: de
---
You are the household assistant. …
```

- System prompt = base preamble + global `AGENTS.md` + the body of `AGENT.md` + date.
- An implicit agent `default` (no file) is what the app does today.
- The files page can edit `agents/` (like `skills/`).
- Invalid profiles produce warnings like skills do, they don't stop the program.

### Scoping

- **Chat:** a new chat picks an agent (header menu); the session JSON stores `agent`. Old sessions have none and get `default`.
- **Hooks:** a hook gets optional `agent`. Its `tools`, `skills`, `hosts` narrow the agent's (intersection); without `agent` it behaves as today.
- **Subagents:** the `agent` tool gets an optional `agent` parameter; the system prompt lists the names and descriptions of the agents (like skills). Subagents still can't nest.

### Parallel sessions

Today one worker (`frontend/web.rs` `worker`) runs chat prompts and webhook runs one after another. Replace it with a session manager: one task per active conversation, a limit (`AGENT_MAX_PARALLEL`, default 4), the web chat and each talk device as their own conversations, hook runs in their own queue. Approvals and questions are already addressed by id; keep it that way.

### Phase 1: as built

Where the implementation chose a simpler or different way than the text above:

- **Code:** `connections.rs` (connections, `ModelRef`), `agents.rs` (profiles, prompt composition), `factory.rs` (`Factory::setup(agent)` makes the model, system prompt, tools and script settings of an agent from the current configuration; phase 2's talk sessions should get theirs from it), `frontend/manager.rs` (slots and the webhook queue). `Config::model()` is replaced by `Config::model_for(&ModelRef)` (and `model_for_unchecked`, for the web UI without a key).
- **Frontmatter:** `tools`, `skills` and `hosts` are read as `[a, b]`, as a block list or comma separated (Claude Code's form); the scalar reader of the skills is reused. Unknown fields are ignored. A profile named `default` replaces the implicit agent.
- **Tools:** an agent's `tools` are intersected with `AGENT_TOOLS` (the configuration can only restrict). They are the *default* of the agent's chats: the Tools and Skills menus of a chat can still switch others on, as they can against `AGENT_TOOLS` today. Hooks and subagents of another agent are bound: a hook gets what hook and agent both allow, a named subagent only what its caller has too.
- **Hosts and writes:** a profile with `hosts` or `writes` gives the agent its own script settings (hosts default to `AGENT_JS_ALLOWED_HOSTS`). Scripts may only reach those hosts; `writes: approve` (default) asks the user per call like the configured setting does, `allow` skips the question, `deny` refuses. A call to a host that is not listed is first asked about and then refused with the list of allowed hosts. For a hook the stricter of the hook's and the agent's mode applies.
- **Model:** `AGENT_CONTEXT_WINDOW` and the thinking levels belong to the configured model only; an agent with another `llm` uses the catalog's window and shows no thinking slider.
- **Parallelism:** the web page still shows one chat at a time (a second chat working in the background would need a page with several live sessions; phase 3 does not need it, each device being a conversation of its own). The chat, and later each talk device, take a slot with `Manager::slot`; webhook runs wait in their queue for a free slot, run as tasks of their own and never take the last of the `AGENT_MAX_PARALLEL` slots when there are several, so the chat is never starved. The number is applied at start. `agent --web` refuses to update while runs are queued or working.
- **Sessions:** the JSON has `agent` (the name; absent in older files means `default`). A session whose agent was deleted continues with `default` and says so. A new chat picks the agent through `POST /api/session {"agent"}`; the header menu uses it.
- **API added:** `GET /api/agents`, `GET /api/connections`, `POST /api/connections/save` and `/delete`; hooks have `agent`; the files API has the root `agents`; `GET /api/sessions` lists `running` as a list of session ids. The TUI and ACP take `--agent <name>`.

## Phase 2: voice providers and `/api/talk`

### Interfaces (`src/voice/`)

All streaming. Internal audio: PCM16 mono little-endian; the sample rate travels with the data; adapters resample.

```rust
#[async_trait]
pub trait SpeechToText: Send + Sync {
    async fn open(&self, opts: SttOptions) -> Result<Box<dyn SttStream>, String>;
}
#[async_trait]
pub trait SttStream: Send {
    async fn push(&mut self, pcm: &[i16]) -> Result<(), String>;
    /// End of the utterance (client VAD or a stop): the final transcript follows.
    async fn finish(&mut self) -> Result<(), String>;
    async fn next(&mut self) -> Option<SttEvent>; // Partial(String) | Final(String) | Error(String)
}
#[async_trait]
pub trait TextToSpeech: Send + Sync {
    async fn speak(&self, text: &str, opts: &TtsOptions) -> Result<BoxStream<'static, Result<Pcm, String>>, String>;
}
```

- Implementation 1: **OpenAI-compatible** (`openai` connections): STT via `/v1/audio/transcriptions`, TTS via `/v1/audio/speech` with `response_format: pcm`, streamed body. This also covers local servers such as Speaches or LocalAI.
- STT without input streaming: a `Buffered` adapter collects `push` and transcribes on `finish`. Streaming STT (OpenAI realtime transcription over WebSocket) is a second implementation of the same trait and can come later; the pipeline doesn't change.
- New providers (ElevenLabs, Deepgram, …) are one file each implementing a trait plus a connection kind.

### Pipeline

```
browser ──PCM──▶ SttStream ──Final──▶ Session::prompt (agent) ──Text deltas──▶ SentenceSplitter
                                                                                   │ sentence
browser ◀──PCM── ordered TTS queue (sentence n+1 synthesized while n plays) ◀──────┘
```

- `SentenceSplitter`: cuts at `.`, `!`, `?`, `:` and new lines (not inside numbers like `3.5` or abbreviations like `z. B.`), the first chunk also at a comma after ~40 characters, to start speaking early. Markdown is removed before TTS (lists, `**`, code, links → their text).
- Text the agent writes before a tool call is spoken right away.
- Cancel (barge-in or stop button): stop the prompt (`commit_stopped`), drop queued TTS, tell the client to flush playback.
- In voice mode the system prompt gets a note: answer briefly, plain sentences, no markdown, no tables, numbers and dates as they are spoken.
- A voice conversation continues for `AGENT_TALK_IDLE_MINUTES` (default 5) after the last answer; then the next utterance starts a new session. Talk sessions are saved like chats (title `talk: <device>`).

### `/api/talk` WebSocket

Authenticated by a **device token** (not the admin password): created on the web UI (new page "Devices"), bound to one agent, stored as a hash like hook tokens, shown once. The kiosk sends it in the first message, not in the URL. A device token gives access to `/api/talk` only.

Client → server (JSON text frames; audio as binary frames, PCM16 mono 16 kHz):
- `{"type":"hello","token":"…","sample_rate":16000}`
- `{"type":"start"}` utterance begins (after wake word or push-to-talk), followed by binary audio frames
- `{"type":"end"}` client VAD detected the end of speech
- `{"type":"cancel"}` barge-in / stop
- `{"type":"answer","id":"…","text":"…"}` / `{"type":"approve","id":"…","allow":true}`

Server → client:
- `{"type":"ready","agent":"haushalt","tts_sample_rate":24000}`
- `{"type":"transcript","text":"…","final":bool}`
- `{"type":"text","text":"…"}` answer delta (for the screen)
- `{"type":"tool","…"}` tool card events as the chat sends them
- `{"type":"question","id":"…","text":"…"}` `ask_user`: the client speaks it and listens again without wake word
- `{"type":"approval","id":"…",…}` shown as a touch dialog
- `{"type":"audio_start","seq":n}`, binary PCM frames, `{"type":"audio_end","seq":n}`
- `{"type":"done"}` answer finished (client may listen briefly for a follow-up), `{"type":"error","text":"…"}`

### Phase 2: as built

Where the implementation differs from or adds to the text above:

- **Code:** `src/voice/` (`mod.rs` traits and the provider choice, `audio.rs` PCM, WAV, resampler, `buffered.rs`, `openai.rs`, `text.rs` splitter and cleaner, `speaker.rs` the ordered TTS queue, `mock.rs` for tests), `src/devices.rs` (`devices.json`), `src/frontend/talk.rs` (the WebSocket, conversations, `Talk`). `hooks::hash` and `hooks::token_matches` are shared by hook and device tokens.
- **Traits:** written with `BoxFuture` (as `Frontend` does) instead of `async_trait`, which the project does not use. `TextToSpeech` has `sample_rate()` (what `ready` reports; chunks carry their rate and the speaker resamples when they differ); `SttOptions` carries the rate of the pushed audio, so `push` takes samples only. `Buffered<T>` wraps a small `Transcribe` trait (WAV in, text out), which is all a provider that transcribes recordings has to implement. `Resampler` is linear interpolation without a filter, with state across chunks.
- **Providers:** a provider is chosen from the kind of the connection in `voice::stt_for` / `tts_for`; only `openai` has speech so far (other kinds say so). The connection's base URL includes the version, like the SDKs' (`https://api.openai.com/v1` is the default, a local server is `http://host:8000/v1`); an `openai` connection without a key works if it has a base URL. Without `stt`/`tts` in the profile the agent uses the connection `default` (so the configured backend must be `openai`), the models `gpt-4o-mini-transcribe` and `gpt-4o-mini-tts` and the voice `alloy`; `language` is only the STT hint. Settings are read when a device connects.
- **Splitter:** besides the spec's rules: `3. Mai` (a number and a dot before a lowercase word or a month) and single letters (`z. B.`, `i. d. R.`) go on, fenced code blocks are dropped, and `finish()` also serves as the flush before a tool call (the next chunk may again end at an early comma). The cleaner drops bare web addresses, reads table rows as comma separated cells and keeps the underscores of `snake_case`.
- **Pipeline:** every sentence is synthesized in a task of its own; at most two are in flight (the one being sent and the next), and cancelling drops the tasks. A sentence that cannot be synthesized gives an `error` event (`speech: ...`) and no audio; the answer goes on. `audio_start` is sent with the first audio of a sentence, so `seq` counts the sentences that were heard, from 1.
- **Protocol additions** (the messages of the spec are as written): `ready` also has `device`; `question` has `options`; `approval` has `name`, `title`, `args`; `tool` and `subagent` events are the chat's; `note` carries hints (`waiting for a free slot ...`, `stopped`). Every answer that is not cancelled ends with exactly one `done`, and an `error` (speech to text failed, no such agent, a sentence could not be spoken) may come before it. A cancelled answer ends with the note `stopped`, without `done`. An `error` is also the reply to a message that makes no sense (bad JSON, `end` without `start`, an unknown `answer` or `approve` id). A refused `hello` gets an `error` and the socket is closed; no hello within 10 seconds closes it too. A question or approval nobody decides within two minutes is cancelled (`{"type":"question"|"approval","id","status":"cancelled"}`, which is also how a cancel withdraws them).
- **Questions:** the server also speaks the question (TTS, like any text), and an utterance that starts while a question waits is that question's answer, not a new prompt and not a barge-in; `{"type":"answer"}` does the same by text. Any other `start` while an answer is being made stops it (barge-in), so a client need not send `cancel` first.
- **Conversations:** one per device, kept in memory by device name, so a device that reconnects within `AGENT_TALK_IDLE_MINUTES` (default 5, read at each utterance) continues. A new session is made on the first utterance, when the idle time has passed or the device's agent changed; it is written to `sessions/` at once (title event `talk: <device>`) and after every answer, also a cancelled one. The agent's system prompt gets a short voice note. The conversation holds one of the `AGENT_MAX_PARALLEL` slots only while the agent works, not while the audio is still being sent; a talk waits for a free slot like the chat does. Talk sessions are not marked as running in the chat's session list.
- **Devices:** `GET /api/devices`, `POST /api/devices/save` (`{name, agent}`, the token comes back once), `/api/devices/token` (renew) and `/api/devices/delete`, all behind the login; renewing or deleting disconnects the device, and a device is checked again at every `start`. The page is `/devices` (header button).
- **Tests** use `voice::mock` (scripted transcripts, audio that encodes what was spoken) and a local axum server standing in for OpenAI; nothing reaches the network. The existing web test that expected the question id `q0` now reads the id from the event (ids count up over the process).
- **Open:** no streaming STT yet (`Partial` exists in the interface but nothing produces it), no per-device usage limit, `reasoning` is not sent to devices, the hello token is not rate limited (it is 128 random bits), and a realtime mode would replace `utterance`/`answer` in `talk.rs` behind the same protocol (`Connection::end` is where an utterance is handed over).

## Phase 3: `/talk` page

Svelte page in `web/` at `/talk`, full screen, touch friendly, works without admin login (device token pairing: enter the token once, kept in `localStorage`).

- States: idle (clock), listening, thinking, speaking; transcript and answer text; touch dialogs for approvals and questions; a big push-to-talk button.
- Wake word: openWakeWord ONNX models via `onnxruntime-web` (WASM), pretrained English model (`hey_jarvis`, selectable in settings of the page). Model and WASM files are bundled into `web/dist` (no CDN) so the binary works offline.
- VAD: Silero VAD (`@ricky0123/vad-web` or the same onnxruntime) ends the utterance.
- `getUserMedia({audio: {echoCancellation: true, noiseSuppression: true, autoGainControl: true}})`; a USB conference speakerphone with hardware echo cancellation is recommended.
- Playback: AudioWorklet that queues PCM chunks gaplessly; wake word or a touch during playback sends `cancel` and flushes.

Pi setup (documented in `docs/talk.md`): Raspberry Pi 5, Chromium
`--kiosk --use-fake-ui-for-media-stream --autoplay-policy=no-user-gesture-required`, and since minagent is not on the Pi, a secure context: HTTPS via a reverse proxy, or in the LAN `--unsafely-treat-insecure-origin-as-secure=http://<server>:8080`.

## Later

- Realtime speech-to-speech mode: [realtime.md](realtime.md).
