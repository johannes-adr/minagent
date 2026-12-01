//! A speech-to-speech model over a WebSocket, in one of two protocols ([`Backend`]):
//!
//! - GPT-Live (`wss://api.openai.com/v1/live/sessions`, models `gpt-live-*`): everything that needs
//!   facts, tools or the user's data is delegated to the agent through one function, `ask_agent`
//!   (delegation type `responses`: a backend model decides when to call it, and its call arrives
//!   as an event). There is no event that marks the end of a turn.
//! - The Realtime API (`wss://api.openai.com/v1/realtime`, models `gpt-realtime-*`, also the cheaper
//!   `-mini` ones): the speech model itself calls `ask_agent`; server-side voice detection ends turns.
//!
//! - Gemini Live (`wss://generativelanguage.googleapis.com/ws/…BidiGenerateContent`, models
//!   `gemini-*`): like the Realtime API the model calls `ask_agent` itself; its JSON messages have no
//!   `type` but one key each (`setupComplete`, `serverContent`, `toolCall`), and may arrive as binary frames.
//!
//! The rest of the program sees only [`Live`] and [`LiveEvent`], the same for both.
//!
//! One session is one open WebSocket. Audio goes in as base64 PCM16 and comes out the same way
//! at [`RATE`]; what the user said and what the model says arrive as transcript fragments.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures::{SinkExt, StreamExt};
use rig_core::serde_json::{self, Value, json};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

/// The sample rate of the audio in both directions (the session has one format).
pub const RATE: u32 = 24_000;
/// Used when the profile names no model (on an OpenAI connection).
pub const MODEL: &str = "gpt-live-1.1";
/// Used when the profile names no model on a Gemini connection.
pub const GEMINI_MODEL: &str = "gemini-3.8-live";
pub const VOICE: &str = "marin";
pub const GEMINI_VOICE: &str = "Kore";
/// Gemini Live (the key goes in the `x-goog-api-key` header, not in the address).
pub const GEMINI_URL: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
/// The model behind the live voice that decides when to call `ask_agent`.
pub const DELEGATE_MODEL: &str = "gpt-6-luna";
/// The model that transcribes the user's speech in the Realtime API (GPT-Live does it itself).
pub const TRANSCRIPTION_MODEL: &str = "gpt-4o-mini-transcribe";
const START_TIMEOUT: Duration = Duration::from_secs(15);

/// The name of the one function the live model calls.
pub const ASK_AGENT: &str = "ask_agent";

/// Which protocol a model speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// GPT-Live: `/v1/live/sessions`.
    Live,
    /// The Realtime API: `/v1/realtime`.
    Realtime,
    /// Google's Gemini Live API.
    Gemini,
}

impl Backend {
    /// `gpt-live-*` models are GPT-Live, `gemini-*` models Gemini Live; every other model is a Realtime API model.
    pub fn for_model(model: &str) -> Self {
        if model.starts_with("gpt-live") {
            Backend::Live
        } else if model.starts_with("gemini") {
            Backend::Gemini
        } else {
            Backend::Realtime
        }
    }

    /// The voice when the profile names none.
    pub fn default_voice(self) -> &'static str {
        match self {
            Backend::Gemini => GEMINI_VOICE,
            _ => VOICE,
        }
    }

    /// The path below the API's base (`…/v1`).
    pub fn path(self) -> &'static str {
        match self {
            Backend::Live => "live/sessions",
            Backend::Realtime => "realtime",
            Backend::Gemini => "",
        }
    }

    /// Whether this server message says the session is ready.
    fn is_ready(self, event: &Value) -> bool {
        match self {
            Backend::Live => event["type"] == "session.started",
            Backend::Realtime => event["type"] == "session.updated",
            Backend::Gemini => event.get("setupComplete").is_some(),
        }
    }
}

/// What a live session is opened with.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveConfig {
    pub backend: Backend,
    /// The full address, including `?model=` for the Realtime API.
    pub url: String,
    pub key: Option<String>,
    pub model: String,
    pub voice: String,
    pub language: Option<String>,
    pub delegate_model: String,
}

/// What a session reports.
#[derive(Clone, Debug, PartialEq)]
pub enum LiveEvent {
    /// A fragment of what the user said.
    Heard(String),
    /// A fragment of what the model says.
    Said(String),
    /// Audio of the model's voice at [`RATE`].
    Audio(Vec<i16>),
    /// The model delegated a task; the answer goes back with [`Live::result`].
    Ask { call_id: String, task: String, delegation: Option<String> },
    Error(String),
    /// The session ended (the reason, if the server said one).
    Closed(String),
}

/// An open session: commands go in through it, [`LiveEvent`]s come out of the receiver that
/// [`open`] returned with it. Dropping it ends the connection.
pub struct Live {
    backend: Backend,
    /// Gemini only: the function is declared non-blocking, so the model keeps talking while the agent works.
    non_blocking: bool,
    commands: mpsc::UnboundedSender<Value>,
    task: JoinHandle<()>,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The instructions of the live voice: its role, and when to delegate.
pub fn instructions(agent: &str, language: Option<&str>) -> String {
    let language = language.map_or_else(String::new, |l| format!(" Always speak the language with the code `{l}`, short sentences included, unless the user speaks another."));
    format!(
        "You are the voice of the assistant \"{agent}\". Speak briefly, in plain short sentences, the way people talk: \
no lists, no markdown, no emojis.{language} For anything that needs facts, the user's data, actions, tools or more \
than general knowledge, call `{ASK_AGENT}` with a complete description of the task in the user's words; never invent \
results. Before a call that may take time, say in a few words of the user's language that you are looking it up \
(in your own words, not always the same). Then say the result \
briefly and naturally. Greetings, small talk and clarifying questions you handle yourself."
    )
}

/// The `session.start` event.
fn start_event(config: &LiveConfig, instructions: &str) -> Value {
    json!({
        "type": "session.start",
        "session": {
            "model": config.model,
            "instructions": instructions,
            "audio": {"format": {"type": "audio/pcm", "rate": RATE}, "output": {"voice": config.voice}},
            "delegation": {
                "type": "responses",
                "responses": {
                    "model": config.delegate_model,
                    "instructions": format!("Call `{ASK_AGENT}` for every task that is not small talk. Do not answer such tasks yourself."),
                    "tools": [{
                        "type": "function",
                        "name": ASK_AGENT,
                        "description": "Gives a task to the assistant, which has the user's data and tools, and returns its answer.",
                        "parameters": {
                            "type": "object",
                            "properties": {"task": {"type": "string", "description": "The complete task in the user's words."}},
                            "required": ["task"],
                            "additionalProperties": false,
                        },
                        "strict": true,
                    }],
                    "tool_choice": "auto",
                },
            },
        },
    })
}

/// The Realtime API's `session.update`: the same role as [`start_event`].
fn update_event(config: &LiveConfig, instructions: &str) -> Value {
    json!({
        "type": "session.update",
        "session": {
            "type": "realtime",
            "model": config.model,
            "instructions": instructions,
            "output_modalities": ["audio"],
            "audio": {
                "input": {
                    "format": {"type": "audio/pcm", "rate": RATE},
                    "transcription": {"model": TRANSCRIPTION_MODEL},
                    "turn_detection": {"type": "server_vad"},
                },
                "output": {"format": {"type": "audio/pcm", "rate": RATE}, "voice": config.voice},
            },
            "tools": [{
                "type": "function",
                "name": ASK_AGENT,
                "description": "Gives a task to the assistant, which has the user's data and tools, and returns its answer.",
                "parameters": {
                    "type": "object",
                    "properties": {"task": {"type": "string", "description": "The complete task in the user's words."}},
                    "required": ["task"],
                },
            }],
            "tool_choice": "auto",
        },
    })
}

/// Whether a Gemini model takes non-blocking function calls (`gemini-3.1-flash-live-preview` does not).
fn gemini_non_blocking(model: &str) -> bool {
    model.starts_with("gemini-3.8") || model.starts_with("gemini-2.5")
}

/// Gemini Live's `setup`: the same role as [`start_event`].
fn setup_event(config: &LiveConfig, instructions: &str) -> Value {
    let mut declaration = json!({
        "name": ASK_AGENT,
        "description": "Gives a task to the assistant, which has the user's data and tools, and returns its answer.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"task": {"type": "STRING", "description": "The complete task in the user's words."}},
            "required": ["task"],
        },
    });
    if gemini_non_blocking(&config.model) {
        declaration["behavior"] = json!("NON_BLOCKING");
    }
    json!({"setup": {
        "model": format!("models/{}", config.model),
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "speechConfig": {"voiceConfig": {"prebuiltVoiceConfig": {"voiceName": config.voice}}},
        },
        "systemInstruction": {"parts": [{"text": instructions}]},
        "tools": [{"functionDeclarations": [declaration]}],
        "inputAudioTranscription": {},
        "outputAudioTranscription": {},
    }})
}

/// Connects, starts a session and waits until the server accepts it.
pub async fn open(config: &LiveConfig, instructions: &str) -> Result<(Live, mpsc::UnboundedReceiver<LiveEvent>), String> {
    let mut request = config.url.as_str().into_client_request().map_err(|e| format!("live url {}: {e}", config.url))?;
    if let Some(key) = &config.key {
        let (name, text) = match config.backend {
            Backend::Gemini => ("x-goog-api-key", key.clone()),
            _ => ("authorization", format!("Bearer {key}")),
        };
        let value = text.parse().map_err(|_| "the API key is not a valid header value".to_owned())?;
        request.headers_mut().insert(name, value);
    }
    let (mut socket, _) = tokio::time::timeout(START_TIMEOUT, tokio_tungstenite::connect_async(request))
        .await
        .map_err(|_| "the live session did not connect in time".to_owned())?
        .map_err(|e| format!("could not connect to the live model: {e}"))?;
    socket
        .send(Message::Text(
            match config.backend {
                Backend::Live => start_event(config, instructions),
                Backend::Realtime => update_event(config, instructions),
                Backend::Gemini => setup_event(config, instructions),
            }
            .to_string()
            .into(),
        ))
        .await
        .map_err(|e| format!("could not start the live session: {e}"))?;
    // Nothing may be sent before the server says it started.
    let started = tokio::time::timeout(START_TIMEOUT, async {
        loop {
            match socket.next().await {
                Some(Ok(message @ (Message::Text(_) | Message::Binary(_)))) => {
                    let event: Value = serde_json::from_slice(&message.into_data()).unwrap_or_default();
                    if config.backend.is_ready(&event) {
                        return Ok(());
                    }
                    if event["type"] == "error" {
                        return Err(error_text(&event));
                    }
                }
                Some(Ok(Message::Close(frame))) => {
                    let reason = frame.map(|f| f.reason.to_string()).filter(|r| !r.is_empty());
                    return Err(reason.unwrap_or_else(|| "the live session was closed while starting".to_owned()));
                }
                None => return Err("the live session was closed while starting".to_owned()),
                Some(Err(e)) => return Err(e.to_string()),
                Some(Ok(_)) => {}
            }
        }
    })
    .await
    .map_err(|_| "the live session did not start in time".to_owned())?;
    started?;
    let (commands, outgoing) = mpsc::unbounded_channel();
    let (events_tx, events) = mpsc::unbounded_channel();
    let task = tokio::spawn(pump(config.backend, socket, outgoing, events_tx));
    let non_blocking = config.backend == Backend::Gemini && gemini_non_blocking(&config.model);
    Ok((Live { backend: config.backend, non_blocking, commands, task }, events))
}

fn error_text(event: &Value) -> String {
    let error = &event["error"];
    let message = error["message"].as_str().unwrap_or("unknown error");
    match error["code"].as_str() {
        Some(code) => format!("{message} ({code})"),
        None => message.to_owned(),
    }
}

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Moves commands to the socket and its events to the receiver, until either ends.
async fn pump(backend: Backend, mut socket: Socket, mut outgoing: mpsc::UnboundedReceiver<Value>, events: mpsc::UnboundedSender<LiveEvent>) {
    let mut delegation: Option<String> = None;
    loop {
        tokio::select! {
            command = outgoing.recv() => {
                let Some(command) = command else { break };
                if backend != Backend::Live && command["type"] == "session.close" {
                    // These APIs have no close event: closing the socket ends the session.
                    let _ = socket.send(Message::Close(None)).await;
                    let _ = events.send(LiveEvent::Closed("close_requested".into()));
                    return;
                }
                if socket.send(Message::Text(command.to_string().into())).await.is_err() {
                    let _ = events.send(LiveEvent::Closed("connection_lost".into()));
                    return;
                }
            }
            message = socket.next() => match message {
                Some(Ok(message @ (Message::Text(_) | Message::Binary(_)))) => {
                    let Ok(event) = serde_json::from_slice::<Value>(&message.into_data()) else { continue };
                    let translated = match backend {
                        Backend::Live => translate(&event, &mut delegation),
                        Backend::Realtime => translate_realtime(&event),
                        Backend::Gemini => translate_gemini(&event),
                    };
                    for event in translated {
                        if events.send(event).is_err() {
                            return;
                        }
                    }
                }
                Some(Ok(Message::Ping(payload))) => {
                    let _ = socket.send(Message::Pong(payload)).await;
                }
                Some(Ok(Message::Close(_))) | None => {
                    let _ = events.send(LiveEvent::Closed("connection_lost".into()));
                    return;
                }
                Some(Err(e)) => {
                    let _ = events.send(LiveEvent::Closed(e.to_string()));
                    return;
                }
                Some(Ok(_)) => {}
            },
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}

/// What a Gemini Live server message means to us.
fn translate_gemini(message: &Value) -> Vec<LiveEvent> {
    let mut events = Vec::new();
    let content = &message["serverContent"];
    let text = |value: &Value| value["text"].as_str().filter(|t| !t.is_empty()).map(str::to_owned);
    events.extend(text(&content["inputTranscription"]).map(LiveEvent::Heard));
    events.extend(text(&content["outputTranscription"]).map(LiveEvent::Said));
    for part in content["modelTurn"]["parts"].as_array().into_iter().flatten() {
        let bytes = STANDARD.decode(part["inlineData"]["data"].as_str().unwrap_or_default()).unwrap_or_default();
        let samples = super::audio::samples_from_le(&bytes);
        if !samples.is_empty() {
            events.push(LiveEvent::Audio(samples));
        }
    }
    for call in message["toolCall"]["functionCalls"].as_array().into_iter().flatten() {
        if call["name"] == ASK_AGENT {
            let call_id = call["id"].as_str().unwrap_or_default().to_owned();
            let task = call["args"]["task"].as_str().unwrap_or_default().trim().to_owned();
            events.push(LiveEvent::Ask { call_id, task, delegation: None });
        }
    }
    if let Some(error) = message.get("error") {
        events.push(LiveEvent::Error(error["message"].as_str().unwrap_or("unknown error").to_owned()));
    }
    events
}

/// What a Realtime API server event means to us.
fn translate_realtime(event: &Value) -> Vec<LiveEvent> {
    let text = |key: &str| event[key].as_str().filter(|t| !t.is_empty()).map(str::to_owned);
    match event["type"].as_str().unwrap_or_default() {
        "conversation.item.input_audio_transcription.delta" => text("delta").map(LiveEvent::Heard).into_iter().collect(),
        "response.output_audio_transcript.delta" => text("delta").map(LiveEvent::Said).into_iter().collect(),
        "response.output_audio.delta" => {
            let bytes = STANDARD.decode(event["delta"].as_str().unwrap_or_default()).unwrap_or_default();
            let samples = super::audio::samples_from_le(&bytes);
            if samples.is_empty() { vec![] } else { vec![LiveEvent::Audio(samples)] }
        }
        "response.function_call_arguments.done" if event["name"] == ASK_AGENT => {
            let call_id = event["call_id"].as_str().unwrap_or_default().to_owned();
            let arguments: Value = serde_json::from_str(event["arguments"].as_str().unwrap_or("{}")).unwrap_or_default();
            let task = arguments["task"].as_str().unwrap_or_default().trim().to_owned();
            vec![LiveEvent::Ask { call_id, task, delegation: None }]
        }
        "error" => vec![LiveEvent::Error(error_text(event))],
        _ => vec![],
    }
}

/// What a GPT-Live server event means to us.
fn translate(event: &Value, delegation: &mut Option<String>) -> Vec<LiveEvent> {
    let text = |key: &str| event[key].as_str().filter(|t| !t.is_empty()).map(str::to_owned);
    match event["type"].as_str().unwrap_or_default() {
        "session.input_transcript.delta" => text("delta").map(LiveEvent::Heard).into_iter().collect(),
        "session.output_transcript.delta" => text("delta").map(LiveEvent::Said).into_iter().collect(),
        "session.output_audio.delta" => {
            let bytes = STANDARD.decode(event["delta"].as_str().unwrap_or_default()).unwrap_or_default();
            let samples = super::audio::samples_from_le(&bytes);
            if samples.is_empty() { vec![] } else { vec![LiveEvent::Audio(samples)] }
        }
        "session.delegation.created" => {
            *delegation = event["delegation"]["id"].as_str().map(str::to_owned);
            vec![]
        }
        "response.event" => {
            let inner = &event["event"];
            let item = &inner["item"];
            if inner["type"] != "response.output_item.done" || item["type"] != "function_call" || item["name"] != ASK_AGENT {
                return vec![];
            }
            let call_id = item["call_id"].as_str().unwrap_or_default().to_owned();
            let arguments: Value = serde_json::from_str(item["arguments"].as_str().unwrap_or("{}")).unwrap_or_default();
            let task = arguments["task"].as_str().unwrap_or_default().trim().to_owned();
            let delegation = event["delegation_id"].as_str().map(str::to_owned).or_else(|| delegation.clone());
            vec![LiveEvent::Ask { call_id, task, delegation }]
        }
        "error" => vec![LiveEvent::Error(error_text(event))],
        "session.closed" => vec![LiveEvent::Closed(event["reason"].as_str().unwrap_or("closed").to_owned())],
        _ => vec![],
    }
}

impl Live {
    fn send(&self, command: Value) -> Result<(), String> {
        self.commands.send(command).map_err(|_| "the live session is closed".to_owned())
    }

    /// Microphone audio at [`RATE`].
    pub fn audio(&self, samples: &[i16]) -> Result<(), String> {
        let encoded = STANDARD.encode(super::audio::samples_to_le(samples));
        match self.backend {
            Backend::Live => self.send(json!({"type": "session.input_audio.append", "audio": encoded})),
            Backend::Realtime => self.send(json!({"type": "input_audio_buffer.append", "audio": encoded})),
            Backend::Gemini => self.send(json!({"realtimeInput": {"audio": {"data": encoded, "mimeType": format!("audio/pcm;rate={RATE}")}}})),
        }
    }

    /// The agent's answer to a delegated task; the model speaks it.
    pub fn result(&self, call_id: &str, output: &str) -> Result<(), String> {
        if self.backend == Backend::Gemini {
            // A non-blocking call says how the answer is told: at once, even over the model's own speech.
            let response = if self.non_blocking { json!({"result": output, "scheduling": "INTERRUPT"}) } else { json!({"output": output}) };
            return self.send(json!({"toolResponse": {"functionResponses": [{"id": call_id, "name": ASK_AGENT, "response": response}]}}));
        }
        let item = if self.backend == Backend::Live { "response.item.create" } else { "conversation.item.create" };
        self.send(json!({
            "type": item,
            "item": {"type": "function_call_output", "call_id": call_id, "output": output},
        }))?;
        self.send(json!({"type": "response.create"}))
    }

    /// Has the model say `text` (paraphrased) as part of the delegation `delegation`.
    pub fn say(&self, delegation: Option<&str>, text: &str) -> Result<(), String> {
        match self.backend {
            Backend::Live => self.send(json!({"type": "session.commentary.append", "delegation_id": delegation, "content": text})),
            Backend::Realtime => self.send(json!({
                "type": "response.create",
                "response": {"instructions": format!("Tell the user this briefly, in your own words: {text}")},
            })),
            Backend::Gemini => self.send(json!({"realtimeInput": {"text": format!("(System) Tell the user this briefly, in your own words: {text}")}})),
        }
    }

    /// A trusted instruction; GPT-Live can be interrupted this way (the docs say it can interrupt
    /// speech in progress, there is no cancel event). The Realtime API cancels the response instead.
    pub fn instruct(&self, text: &str) -> Result<(), String> {
        match self.backend {
            Backend::Live => self.send(json!({"type": "session.instructions.append", "delegation_id": null, "content": text})),
            Backend::Realtime => self.send(json!({"type": "response.cancel"})),
            // Gemini Live stops speaking by itself when the user talks.
            Backend::Gemini => Ok(()),
        }
    }

    /// Asks the server to end the session.
    pub fn close(&self) {
        let _ = self.send(json!({"type": "session.close"}));
    }
}

#[cfg(test)]
pub mod mock {
    //! A scripted live server for tests: it records what clients send and plays events.

    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_hdr_async;

    /// What the server saw, and what it should say.
    #[derive(Default)]
    pub struct Script {
        /// Every JSON message a client sent, in order, and the authorization header of each connection.
        pub received: Mutex<Vec<Value>>,
        pub auth: Mutex<Vec<Option<String>>>,
        /// Events sent in answer to the n-th `session.input_audio.append`, counted from 1.
        pub on_audio: Mutex<Vec<(usize, Vec<Value>)>>,
        /// Events sent when the result of a function call arrives (`response.create`).
        pub on_result: Mutex<Vec<Value>>,
        /// An error for `session.start` instead of `session.started`.
        pub reject: Mutex<Option<String>>,
    }

    /// Serves `script` on a local port; the URL to open.
    pub async fn serve(script: Arc<Script>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/v1/live/sessions", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let script = script.clone();
                tokio::spawn(async move {
                    let seen = script.clone();
                    let callback = move |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
                                         response: tokio_tungstenite::tungstenite::handshake::server::Response| {
                        let auth = request.headers().get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned);
                        seen.auth.lock().unwrap().push(auth);
                        Ok(response)
                    };
                    let Ok(mut socket) = accept_hdr_async(stream, callback).await else { return };
                    let mut audio = 0;
                    while let Some(Ok(message)) = socket.next().await {
                        let Message::Text(text) = message else { continue };
                        let event: Value = serde_json::from_str(text.as_str()).unwrap();
                        script.received.lock().unwrap().push(event.clone());
                        let mut replies: Vec<Value> = Vec::new();
                        match event["type"].as_str().unwrap() {
                            "session.start" => match script.reject.lock().unwrap().clone() {
                                Some(message) => replies.push(json!({"type": "error", "error": {"code": "bad", "message": message}})),
                                None => replies.push(json!({"type": "session.started", "session": {"id": "live_1", "status": "active"}})),
                            },
                            "session.input_audio.append" => {
                                audio += 1;
                                for (n, events) in script.on_audio.lock().unwrap().iter() {
                                    if *n == audio {
                                        replies.extend(events.clone());
                                    }
                                }
                            }
                            "response.create" => replies.extend(script.on_result.lock().unwrap().clone()),
                            "session.close" => {
                                let _ = socket.send(Message::Text(json!({"type": "session.closed", "reason": "close_requested"}).to_string().into())).await;
                                return;
                            }
                            _ => {}
                        }
                        for reply in replies {
                            if socket.send(Message::Text(reply.to_string().into())).await.is_err() {
                                return;
                            }
                        }
                    }
                });
            }
        });
        url
    }

    pub fn audio_event(samples: &[i16]) -> Value {
        json!({"type": "session.output_audio.delta", "delta": STANDARD.encode(super::super::audio::samples_to_le(samples))})
    }

    pub fn ask_event(call_id: &str, task: &str) -> Value {
        json!({
            "type": "response.event",
            "delegation_id": "del_1",
            "event": {"type": "response.output_item.done", "item": {
                "type": "function_call", "call_id": call_id, "name": ASK_AGENT, "arguments": json!({"task": task}).to_string(),
            }},
        })
    }

    pub fn config(url: String) -> LiveConfig {
        LiveConfig {
            backend: Backend::Live,
            url,
            key: Some("sk-test".into()),
            model: MODEL.into(),
            voice: "marin".into(),
            language: Some("de".into()),
            delegate_model: DELEGATE_MODEL.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mock::*;
    use super::*;
    use std::sync::Arc;

    async fn next(events: &mut mpsc::UnboundedReceiver<LiveEvent>) -> LiveEvent {
        tokio::time::timeout(Duration::from_secs(5), events.recv()).await.expect("quiet").expect("closed")
    }

    #[tokio::test]
    async fn a_session_starts_with_voice_instructions_and_the_delegation_function() {
        let script = Arc::new(Script::default());
        let url = serve(script.clone()).await;
        let (_live, _events) = open(&config(url), "Be nice.").await.unwrap();
        assert_eq!(script.auth.lock().unwrap()[0].as_deref(), Some("Bearer sk-test"));
        let start = script.received.lock().unwrap()[0].clone();
        let session = &start["session"];
        assert_eq!(start["type"], "session.start");
        assert_eq!(session["model"], "gpt-live-1.1");
        assert_eq!(session["instructions"], "Be nice.");
        assert_eq!(session["audio"], json!({"format": {"type": "audio/pcm", "rate": 24000}, "output": {"voice": "marin"}}));
        let responses = &session["delegation"]["responses"];
        assert_eq!((session["delegation"]["type"].as_str(), responses["model"].as_str()), (Some("responses"), Some("gpt-6-luna")));
        assert_eq!(responses["tools"][0]["name"], "ask_agent");
    }

    fn realtime_live() -> (Live, mpsc::UnboundedReceiver<Value>) {
        let (commands, sent) = mpsc::unbounded_channel();
        (Live { backend: Backend::Realtime, non_blocking: false, commands, task: tokio::spawn(async {}) }, sent)
    }

    #[test]
    fn the_backend_follows_the_model() {
        assert_eq!(Backend::for_model("gpt-live-1.1"), Backend::Live);
        assert_eq!(Backend::for_model("gpt-realtime-2.1-mini"), Backend::Realtime);
        assert_eq!(Backend::for_model("gpt-realtime"), Backend::Realtime);
    }

    #[test]
    fn a_realtime_session_is_configured_with_voice_transcription_and_the_function() {
        let mut config = config("ws://x".into());
        config.backend = Backend::Realtime;
        config.model = "gpt-realtime-2.1-mini".into();
        let update = update_event(&config, "Be nice.");
        let session = &update["session"];
        assert_eq!(update["type"], "session.update");
        assert_eq!((session["model"].as_str(), session["instructions"].as_str()), (Some("gpt-realtime-2.1-mini"), Some("Be nice.")));
        assert_eq!(session["audio"]["output"]["voice"], "marin");
        assert_eq!(session["audio"]["input"]["format"], json!({"type": "audio/pcm", "rate": 24000}));
        assert_eq!(session["tools"][0]["name"], "ask_agent");
    }

    #[test]
    fn realtime_events_are_translated() {
        let audio = STANDARD.encode(super::super::audio::samples_to_le(&[1, -2, 3]));
        let seen = |event: Value| translate_realtime(&event);
        assert_eq!(seen(json!({"type": "conversation.item.input_audio_transcription.delta", "delta": "Hallo"})), [LiveEvent::Heard("Hallo".into())]);
        assert_eq!(seen(json!({"type": "response.output_audio_transcript.delta", "delta": "Gleich."})), [LiveEvent::Said("Gleich.".into())]);
        assert_eq!(seen(json!({"type": "response.output_audio.delta", "delta": audio})), [LiveEvent::Audio(vec![1, -2, 3])]);
        assert_eq!(
            seen(json!({"type": "response.function_call_arguments.done", "name": "ask_agent", "call_id": "c1", "arguments": "{\"task\":\" Wetter? \"}"})),
            [LiveEvent::Ask { call_id: "c1".into(), task: "Wetter?".into(), delegation: None }]
        );
        assert!(seen(json!({"type": "response.function_call_arguments.done", "name": "other", "call_id": "c2", "arguments": "{}"})).is_empty());
        assert_eq!(seen(json!({"type": "error", "error": {"code": "x", "message": "oops"}})), [LiveEvent::Error("oops (x)".into())]);
        assert!(seen(json!({"type": "response.done"})).is_empty());
    }

    #[test]
    fn gemini_is_configured_and_its_messages_are_translated() {
        assert_eq!(Backend::for_model("gemini-3.1-flash-live"), Backend::Gemini);
        let mut config = config("ws://x".into());
        config.backend = Backend::Gemini;
        config.model = "gemini-3.1-flash-live".into();
        config.voice = "Puck".into();
        let setup = &setup_event(&config, "Be nice.")["setup"];
        assert_eq!(setup["model"], "models/gemini-3.1-flash-live");
        assert_eq!(setup["systemInstruction"]["parts"][0]["text"], "Be nice.");
        assert_eq!(setup["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"], "Puck");
        assert_eq!(setup["tools"][0]["functionDeclarations"][0]["name"], "ask_agent");
        assert!(Backend::Gemini.is_ready(&json!({"setupComplete": {}})) && !Backend::Gemini.is_ready(&json!({})));
        let audio = STANDARD.encode(super::super::audio::samples_to_le(&[1, -2, 3]));
        let events = translate_gemini(&json!({"serverContent": {
            "inputTranscription": {"text": "Hallo"},
            "outputTranscription": {"text": "Gleich."},
            "modelTurn": {"parts": [{"inlineData": {"mimeType": "audio/pcm;rate=24000", "data": audio}}]},
        }}));
        assert_eq!(events, [LiveEvent::Heard("Hallo".into()), LiveEvent::Said("Gleich.".into()), LiveEvent::Audio(vec![1, -2, 3])]);
        let call = translate_gemini(&json!({"toolCall": {"functionCalls": [{"id": "f1", "name": "ask_agent", "args": {"task": " Wetter? "}}]}}));
        assert_eq!(call, [LiveEvent::Ask { call_id: "f1".into(), task: "Wetter?".into(), delegation: None }]);
        assert!(translate_gemini(&json!({"serverContent": {"turnComplete": true}})).is_empty());
    }

    #[tokio::test]
    async fn gemini_commands_use_realtime_input_and_tool_response() {
        let (commands, mut sent) = mpsc::unbounded_channel();
        let live = Live { backend: Backend::Gemini, non_blocking: false, commands, task: tokio::spawn(async {}) };
        live.audio(&[5, 6]).unwrap();
        let audio = sent.recv().await.unwrap();
        assert_eq!(audio["realtimeInput"]["audio"]["mimeType"], "audio/pcm;rate=24000");
        assert_eq!(STANDARD.decode(audio["realtimeInput"]["audio"]["data"].as_str().unwrap()).unwrap(), [5, 0, 6, 0]);
        live.result("f1", "Drei.").unwrap();
        assert_eq!(
            sent.recv().await.unwrap(),
            json!({"toolResponse": {"functionResponses": [{"id": "f1", "name": "ask_agent", "response": {"output": "Drei."}}]}})
        );
        live.instruct("stop").unwrap();
        assert!(sent.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_gemini_model_with_async_calls_declares_the_function_non_blocking() {
        assert!(gemini_non_blocking("gemini-3.8-live") && gemini_non_blocking("gemini-3.8-live-extended-thinking"));
        assert!(!gemini_non_blocking("gemini-3.1-flash-live-preview"));
        let mut config = config("ws://x".into());
        config.backend = Backend::Gemini;
        config.model = "gemini-3.8-live".into();
        let declaration = &setup_event(&config, "x")["setup"]["tools"][0]["functionDeclarations"][0];
        assert_eq!(declaration["behavior"], "NON_BLOCKING");
        config.model = "gemini-3.1-flash-live-preview".into();
        assert!(setup_event(&config, "x")["setup"]["tools"][0]["functionDeclarations"][0].get("behavior").is_none());
        let (commands, mut sent) = mpsc::unbounded_channel();
        let live = Live { backend: Backend::Gemini, non_blocking: true, commands, task: tokio::spawn(async {}) };
        live.result("f1", "Drei.").unwrap();
        assert_eq!(
            sent.recv().await.unwrap()["toolResponse"]["functionResponses"][0]["response"],
            json!({"result": "Drei.", "scheduling": "INTERRUPT"})
        );
    }

    #[tokio::test]
    async fn realtime_commands_use_the_realtime_events() {
        let (live, mut sent) = realtime_live();
        live.audio(&[5, 6]).unwrap();
        let append = sent.recv().await.unwrap();
        assert_eq!(append["type"], "input_audio_buffer.append");
        assert_eq!(STANDARD.decode(append["audio"].as_str().unwrap()).unwrap(), [5, 0, 6, 0]);
        live.result("c1", "Drei.").unwrap();
        assert_eq!(sent.recv().await.unwrap(), json!({"type": "conversation.item.create", "item": {"type": "function_call_output", "call_id": "c1", "output": "Drei."}}));
        assert_eq!(sent.recv().await.unwrap(), json!({"type": "response.create"}));
        live.say(None, "Moment").unwrap();
        let say = sent.recv().await.unwrap();
        assert_eq!(say["type"], "response.create");
        assert!(say["response"]["instructions"].as_str().unwrap().contains("Moment"));
        live.instruct("stop").unwrap();
        assert_eq!(sent.recv().await.unwrap(), json!({"type": "response.cancel"}));
    }

    #[tokio::test]
    async fn a_refused_start_is_an_error_with_the_servers_message() {
        let script = Arc::new(Script::default());
        *script.reject.lock().unwrap() = Some("Unknown model".into());
        let url = serve(script).await;
        let Err(error) = open(&config(url), "x").await else { panic!("expected an error") };
        assert!(error.contains("Unknown model") && error.contains("bad"), "{error}");
        let Err(error) = open(&config("ws://127.0.0.1:1/v1/live/sessions".into()), "x").await else { panic!("expected an error") };
        assert!(error.contains("could not connect"), "{error}");
    }

    #[tokio::test]
    async fn audio_goes_in_as_base64_and_events_come_out_translated() {
        let script = Arc::new(Script::default());
        script.on_audio.lock().unwrap().push((
            1,
            vec![
                json!({"type": "session.input_transcript.delta", "delta": "Wie spät "}),
                json!({"type": "session.input_transcript.delta", "delta": ""}),
                json!({"type": "session.output_transcript.delta", "delta": "Gleich."}),
                audio_event(&[1, -2, 3]),
                json!({"type": "session.delegation.created", "delegation": {"id": "del_9", "target": "responses"}}),
                json!({"type": "response.event", "event": {"type": "response.completed"}}),
                json!({"type": "error", "error": {"code": "x", "message": "oops"}}),
                json!({"type": "session.usage.updated"}),
            ],
        ));
        let url = serve(script.clone()).await;
        let (live, mut events) = open(&config(url), "x").await.unwrap();
        live.audio(&[5, 6]).unwrap();
        assert_eq!(next(&mut events).await, LiveEvent::Heard("Wie spät ".into()));
        assert_eq!(next(&mut events).await, LiveEvent::Said("Gleich.".into()));
        assert_eq!(next(&mut events).await, LiveEvent::Audio(vec![1, -2, 3]));
        assert_eq!(next(&mut events).await, LiveEvent::Error("oops (x)".into()));
        let sent = script.received.lock().unwrap().iter().find(|e| e["type"] == "session.input_audio.append").cloned().unwrap();
        assert_eq!(STANDARD.decode(sent["audio"].as_str().unwrap()).unwrap(), [5, 0, 6, 0]);
    }

    #[tokio::test]
    async fn a_delegated_task_is_answered_with_the_function_output() {
        let script = Arc::new(Script::default());
        script.on_audio.lock().unwrap().push((1, vec![ask_event("call_7", "Wie viele Rechnungen sind offen?")]));
        script.on_result.lock().unwrap().push(json!({"type": "session.output_transcript.delta", "delta": "Drei."}));
        let url = serve(script.clone()).await;
        let (live, mut events) = open(&config(url), "x").await.unwrap();
        live.audio(&[1]).unwrap();
        let LiveEvent::Ask { call_id, task, delegation } = next(&mut events).await else { panic!("no ask") };
        assert_eq!((call_id.as_str(), task.as_str(), delegation.as_deref()), ("call_7", "Wie viele Rechnungen sind offen?", Some("del_1")));
        live.result(&call_id, "Drei offene Rechnungen.").unwrap();
        assert_eq!(next(&mut events).await, LiveEvent::Said("Drei.".into()));
        let received = script.received.lock().unwrap().clone();
        let item = received.iter().find(|e| e["type"] == "response.item.create").unwrap();
        assert_eq!(item["item"], json!({"type": "function_call_output", "call_id": "call_7", "output": "Drei offene Rechnungen."}));
        assert!(received.iter().any(|e| e["type"] == "response.create"));
        live.close();
        assert_eq!(next(&mut events).await, LiveEvent::Closed("close_requested".into()));
    }
}

/// Against the real service: `OPENAI_API_KEY=… LIVE_TEST_PCM=question.pcm cargo test real_service -- --ignored --nocapture`
/// (the file is raw PCM16 mono at 24 kHz with a spoken question).
#[cfg(test)]
mod real {
    use super::*;

    #[tokio::test]
    #[ignore = "needs an API key and costs money"]
    async fn real_service() {
        let key = std::env::var("OPENAI_API_KEY").expect("OPENAI_API_KEY");
        let pcm = std::fs::read(std::env::var("LIVE_TEST_PCM").expect("LIVE_TEST_PCM")).unwrap();
        let config = LiveConfig {
            backend: Backend::Live,
            url: "wss://api.openai.com/v1/live/sessions".into(),
            key: Some(key),
            model: MODEL.into(),
            voice: VOICE.into(),
            language: Some("de".into()),
            delegate_model: DELEGATE_MODEL.into(),
        };
        let (live, mut events) = open(&config, &instructions("default", Some("de"))).await.expect("session start");
        eprintln!("session started");
        let samples = super::super::audio::samples_from_le(&pcm);
        for chunk in samples.chunks(2400) {
            live.audio(chunk).unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        for _ in 0..15 {
            live.audio(&[0; 2400]).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let (mut heard, mut said, mut answered) = (String::new(), String::new(), false);
        let start = tokio::time::Instant::now();
        let deadline = start + Duration::from_secs(30);
        while let Ok(Some(event)) = tokio::time::timeout_at(deadline, events.recv()).await {
            let at = start.elapsed().as_millis();
            match event {
                LiveEvent::Heard(t) => heard.push_str(&t),
                LiveEvent::Said(t) => {
                    eprintln!("{at} said {t:?}");
                    said.push_str(&t)
                }
                LiveEvent::Audio(s) => {
                    let peak = s.iter().map(|x| x.unsigned_abs()).max().unwrap_or(0);
                    eprintln!("{at} audio n={} peak={peak}", s.len());
                }
                LiveEvent::Ask { call_id, task, delegation } => {
                    eprintln!("{at} ASK {task:?} {delegation:?}");
                    live.result(&call_id, "Es gibt drei offene Rechnungen.").unwrap();
                    answered = true;
                }
                LiveEvent::Error(e) => eprintln!("{at} ERROR {e}"),
                LiveEvent::Closed(r) => {
                    eprintln!("{at} CLOSED {r}");
                    break;
                }
            }
        }
        eprintln!("heard: {heard:?}\nsaid: {said:?}\nanswered: {answered}");
        live.close();
    }
}
