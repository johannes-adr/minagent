# Realtime voice mode (speech-to-speech): spec

Status: not planned yet; to do once the cascaded pipeline of [voice-plan.md](voice-plan.md) works and lower latency is wanted.

## Idea

Instead of STT → agent LLM → TTS, a speech-to-speech model (OpenAI Realtime API, e.g. GPT-Realtime-2; later Gemini Live) holds the spoken conversation. It does **not** replace the agent: it is a voice front end that delegates every real task to the minagent agent through one tool. Small talk and short answers come immediately; tasks get a spoken "one moment" and then the agent's result.

```
Pi ──PCM──▶ minagent /api/talk ──▶ RealtimeVoice session (provider WebSocket)
                                       │ function call ask_agent(task)
                                       ▼
                                 agent Session (tools, skills, approvals, its own LLM)
                                       │ report
Pi ◀──PCM── minagent ◀── realtime audio ◀┘ function result
```

The Pi and the `/api/talk` protocol stay the same; only the server side changes. A device or agent chooses the mode: `voice_mode: cascade | realtime` in `AGENT.md`, plus `realtime: <connection>/<model>` and `voice`.

## Interface

```rust
#[async_trait]
pub trait RealtimeVoice: Send + Sync {
    async fn open(&self, opts: RealtimeOptions) -> Result<Box<dyn RealtimeSession>, String>;
}

pub struct RealtimeOptions {
    pub instructions: String,      // voice persona + delegation rules (below)
    pub voice: String,
    pub language: Option<String>,
    pub tools: Vec<ToolSpec>,      // ask_agent, optionally cancel_task
    pub input_rate: u32,           // the session resamples to what the provider wants
}

#[async_trait]
pub trait RealtimeSession: Send {
    async fn push_audio(&mut self, pcm: &[i16]) -> Result<(), String>;
    async fn commit(&mut self) -> Result<(), String>;          // client VAD end (if server VAD is off)
    async fn cancel_response(&mut self) -> Result<(), String>; // barge-in
    async fn tool_result(&mut self, call_id: &str, output: &str) -> Result<(), String>;
    async fn say(&mut self, text: &str) -> Result<(), String>; // speak a message the server injects (e.g. an approval result)
    async fn next(&mut self) -> Option<RealtimeEvent>;
}

pub enum RealtimeEvent {
    UserTranscript { text: String, is_final: bool },
    AssistantTranscript(String),  // text of what is being spoken, for the screen and the saved session
    Audio(Pcm),
    AudioDone,
    ToolCall { call_id: String, name: String, args: Value },
    SpeechStarted,                // provider VAD: the user talks (barge-in)
    Error(String),
}
```

First implementation: OpenAI Realtime over a server-side WebSocket (the key stays on the server; no ephemeral tokens in the browser). Turn detection: provider's server or semantic VAD, so the client's VAD only gates the microphone.

## Delegation

Tools offered to the realtime model:

- `ask_agent(task: string)`: runs `task` as a prompt in the agent's session (same history across turns of a talk conversation). Returns the agent's final answer.
- `cancel_task()`: stops the running agent prompt.

Instructions (core):

> You are the voice of the assistant "<agent name>". For anything that needs facts, the user's data, actions, tools or more than general knowledge, call `ask_agent` with a complete description of the task in the user's words; never invent results. Before a call that may take time, say a short sentence like "Moment, ich schaue nach." Speak the agent's result briefly and naturally. Small talk, greetings and clarifying questions you handle yourself.

- While `ask_agent` runs, the agent's `ask_user` questions and approvals are sent to the screen as in cascade mode; a question can also be passed to the realtime model with `say` and its spoken answer routed back as the answer.
- Approvals stay touch only, never by voice.
- Long tasks: if the agent takes longer than ~20 s, the tool returns "still working" and the result is injected later with `say` (needs a timeout and a pending-task slot).

## History and storage

- The provider holds the realtime conversation; minagent mirrors it: user transcripts and assistant transcripts are saved with the talk session, plus the agent's own session as today.
- Realtime sessions have a maximum length at the provider: on expiry, open a new one seeded with a short summary of the mirrored transcript.

## Risks and checks before building

- The realtime model may answer on its own instead of delegating. Measure with a set of test utterances (facts about the user's data, actions) how often it calls `ask_agent`; tighten instructions or force a tool call for certain intents.
- Cost per minute is usually much higher than the cascade; add a usage display and a per-device limit.
- Only realtime providers work for the voice part; the agent's own LLM stays freely chosen.
- Echo: the provider's VAD hears the speaker unless the device cancels echo; keep the hardware recommendation.

## Done when

- A device in `realtime` mode answers small talk in well under the cascade's latency, delegates data and action requests reliably, shows approvals on the screen, supports barge-in, and its conversations appear in the session list like other talks.
