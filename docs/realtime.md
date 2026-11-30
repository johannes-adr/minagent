# Live voice (speech to speech): as built

`/api/talk` is served by GPT-Live (`src/voice/live.rs`, `src/frontend/talk.rs`), which replaced the cascade of speech to text, agent and text to speech. The device protocol of [voice-plan.md](voice-plan.md) and the `/talk` page did not change.

```
Pi ──PCM──▶ minagent /api/talk ──▶ GPT-Live session (WebSocket, wss://api.openai.com/v1/live/sessions)
                                      │ function call ask_agent(task)   (delegation type "responses")
                                      ▼
                                agent Session (tools, skills, approvals, its own LLM)
                                      │ answer
Pi ◀──PCM── minagent ◀── voice audio ◀┘ function result, said in the voice's own words
```

## How it works

- One live session per connection, opened with the first utterance and closed after 10 s without an utterance or a task (the next utterance opens a new one; it is billed while open) (`session.start`: model `gpt-live-1.1`, voice from the profile, PCM16 at 24 kHz, delegation `responses` with the one function `ask_agent` and the backend model `gpt-6-luna`). The key stays on the server. Client audio is resampled from the device's rate to 24 kHz.
- GPT-Live finds the end of a turn from the audio itself and has no commit event, so after `end` 0.9 s of silence is sent.
- The backend model calls `ask_agent(task)`; minagent runs the task as a prompt in the device's conversation (same history, tools, approvals, `AGENT_MAX_PARALLEL` slot) and returns the agent's text as the function output (`response.item.create` + `response.create`). The voice says it briefly.
- `ask_user` questions go to the screen and to the voice (`session.commentary.append` with the delegation id); the next thing the user says is the answer (or a tap). Approvals stay touch only.
- The live API has no end-of-response event: a turn is over (`audio_end`, `done`) when 1.5 s pass with nothing heard or said and no task runs. An utterance nothing reacts to ends after 8 s with an empty transcript.
- Barge-in: a new `start` or `cancel` stops the agent's task (unless it waits for an answer), closes the audio and drops the voice's output until the user speaks. The model's own interruption handling is not controlled; there is no cancel event in GPT-Live.
- The session saved as `talk: <device>` holds what was heard and said and the agent's own history.
- Scripts can have the voice say something later: `device.say(text)` (and a scheduled call of a skill function) goes through `Live::say` like an `ask_user` question, so the model words it itself; without an open live session the device only shows it as a note. Every task the voice hands over starts with `[Local time now: ...]` (`AGENT_TIMEZONE`). Widgets and the alarm beep are described in [talk.md](talk.md).

## Checked against the live service

A run of `cargo test real_service -- --ignored --nocapture` (needs `OPENAI_API_KEY` and `LIVE_TEST_PCM`, a raw PCM16 24 kHz file with a spoken question) showed: `session.start` with `gpt-live-1.1` and the backend model `gpt-6-luna` is accepted; the question was transcribed; the voice said "ok, I'll look" and called `ask_agent` with a task that rewords the question; the function output was spoken. The backend model name differs between OpenAI's pages (`gpt-6-luna`, `gpt-5.6-luna`), so it is a constant (`DELEGATE_MODEL`).

## Not verified

Turn detection settings and a cancel event are not documented, so barge-in relies on the model's own handling; how reliably the model delegates data requests instead of answering itself; the cost per minute (the session is billed while it is open: the session closes with the connection, so a kiosk page that stays connected keeps it open).


## Backends

The model name in the profile's `live:` picks the protocol (`Backend::for_model` in `src/voice/live.rs`); the rest of the program sees only `Live` and `LiveEvent`.

| Model | Backend | Address | Delegation |
|---|---|---|---|
| `gpt-live-*` | GPT-Live | `/v1/live/sessions` | OpenAI's `delegation` (backend model `gpt-6-luna`) |
| `gpt-realtime-*` (incl. `-mini`) | Realtime API | `/v1/realtime?model=…` | the speech model calls `ask_agent` itself |
| `gemini-*` | Gemini Live | `…BidiGenerateContent`, key in `x-goog-api-key` | the model calls `ask_agent` itself |

Differences that matter: GPT-Live and the Realtime API have no common events (`session.*` vs `input_audio_buffer.*`, `response.*`); Gemini's messages have no `type` and may arrive as binary frames. The Realtime API and Gemini end turns by their own voice detection (the 0.9 s of silence after `end` still helps); `Live::say` becomes a `response.create` with instructions (Realtime) or a text input (Gemini); interrupting (`Live::instruct`) cancels the response (Realtime) or does nothing (Gemini stops by itself when the user talks). A Gemini voice name (default `Kore`, a female voice) replaces `marin`.

Gemini: `gemini-3.8-live` takes non-blocking function calls, so `ask_agent` is declared `behavior: NON_BLOCKING` and the answer goes back with `scheduling: INTERRUPT` (the model keeps talking while the agent works and tells the answer at once); `gemini-3.1-flash-live-preview` is synchronous only and waits in silence. `gemini-3.8-live-extended-thinking` needs async (docs); it is treated like 3.8 here.

**Not verified against the real services:** only GPT-Live was (see above). The Realtime API and Gemini Live code follows their documented protocols and is covered by unit tests of the messages, not by a run against the services; the Gemini model names (3.1 Flash Live and newer) are taken as given.
