//! Voice devices talking to an agent: `GET /api/talk` is a WebSocket a device (a Raspberry Pi
//! with a screen, say) opens with its device token. It sends microphone audio as binary
//! frames and gets the agent's answer as text events and spoken audio.
//!
//! Client to server, JSON text frames: `hello` (first, with the device token and the rate of
//! its audio), `start` (an utterance begins; binary PCM16 mono frames follow), `end` (it
//! ended: the transcript is made and the agent answers), `cancel` (stop the answer, drop what
//! is queued), `answer` (to a `question`) and `approve` (to an `approval`).
//!
//! Server to client: `ready`, `transcript`, `text` (answer fragments), `tool` and `subagent`
//! (as the chat shows them), `question` (`ask_user`: it is spoken, too, and the next
//! utterance is the answer), `approval` (a touch dialog; never decided by voice),
//! `audio_start`, binary PCM16 frames at `tts_sample_rate`, `audio_end`, `note`, `error`, and
//! `done` after every answer that was not cancelled (an `error` may come before it).
//!
//! Every device has a conversation of its own, in parallel to the chat and the webhook runs
//! (it takes one of the `AGENT_MAX_PARALLEL` slots while the agent works). It continues for
//! `AGENT_TALK_IDLE_MINUTES` after the last answer, also across reconnects, and is saved like
//! a chat, titled `talk: <device>`.

use super::manager::Manager;
use super::web::{append, clip_args, context_event, event_json, random_token, tool_event};
use super::{Event, Frontend, Question, ToolCall};
use crate::config::DEFAULT_TALK_IDLE_MINUTES;
use crate::devices::{Device, Devices};
use crate::factory::Factory;
use crate::harness::Session;
use crate::sessions::{Choices, Store};
use crate::voice::audio::Unpacker;
use crate::voice::speaker::{self, Speak, Spoken};
use crate::voice::{SttEvent, SttStream, Voice, VoiceProvider};
use axum::extract::ws::{Message, WebSocket};
use futures::future::BoxFuture;
use futures::stream::SplitSink;
use futures::{SinkExt, StreamExt};
use rig_core::serde_json::{self, Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;

/// How long a new connection may take to say hello.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the user has to decide on an approval or answer a question.
const PATIENCE: Duration = Duration::from_secs(120);
/// The largest message accepted (audio frames are a few kilobytes).
pub const MAX_MESSAGE: usize = 1 << 20;
/// The rates a client may send audio at.
const RATES: std::ops::RangeInclusive<u64> = 8_000..=48_000;
const DEFAULT_RATE: u32 = 16_000;

/// Added to the system prompt of a talk conversation.
const VOICE_NOTE: &str = "\n\n# Voice\n\nThe user speaks to you through a microphone and your answer is read aloud by a \
speech synthesizer. Answer briefly, in plain short sentences. Use no markdown, no lists or tables, no code blocks and no \
emojis. Write numbers, dates, times and units the way they are spoken. If you need to ask the user something, keep the \
question short.";

/// What goes to the device.
#[derive(Debug)]
pub enum Out {
    Json(Value),
    /// PCM16 little-endian at the TTS rate, sent as a binary frame.
    Audio(Vec<u8>),
}

/// What a conversation reports to and asks of its device: a [`Frontend`] whose events go to
/// the connected device (if any) and into the log that is saved as the session.
#[derive(Default)]
struct Hub {
    /// The connection that is there now, and which one it is.
    sink: Mutex<(u64, Option<mpsc::UnboundedSender<Out>>)>,
    /// Where the current answer's text goes to be spoken.
    deltas: Mutex<Option<mpsc::UnboundedSender<Speak>>>,
    log: Mutex<Vec<Value>>,
    context: Mutex<Option<Value>>,
    approvals: Mutex<HashMap<String, oneshot::Sender<bool>>>,
    questions: Mutex<HashMap<String, oneshot::Sender<String>>>,
}

impl Hub {
    fn send_out(&self, out: Out) {
        if let Some(sink) = &self.sink.lock().unwrap().1 {
            let _ = sink.send(out);
        }
    }

    /// Sends `event` to the device.
    fn send(&self, event: Value) {
        self.send_out(Out::Json(event));
    }

    /// Adds `event` to the session's transcript only.
    fn record(&self, event: &Value) {
        append(&mut self.log.lock().unwrap(), event);
    }

    /// Records `event` and sends it.
    fn push(&self, event: Value) {
        self.record(&event);
        self.send(event);
    }

    fn speak(&self, what: Speak) {
        if let Some(deltas) = &*self.deltas.lock().unwrap() {
            let _ = deltas.send(what);
        }
    }

    fn set_deltas(&self, deltas: Option<mpsc::UnboundedSender<Speak>>) {
        *self.deltas.lock().unwrap() = deltas;
    }

    /// Makes `tx` the connection that gets everything from now on; the previous one ends.
    fn attach(&self, tx: mpsc::UnboundedSender<Out>) -> u64 {
        let mut sink = self.sink.lock().unwrap();
        sink.0 += 1;
        sink.1 = Some(tx);
        sink.0
    }

    /// Lets go of connection `generation`, unless another one has taken over.
    fn detach(&self, generation: u64) {
        let mut sink = self.sink.lock().unwrap();
        if sink.0 == generation {
            sink.1 = None;
        }
    }

    fn connected(&self) -> bool {
        self.sink.lock().unwrap().1.as_ref().is_some_and(|s| !s.is_closed())
    }

    /// Starts a new transcript.
    fn reset(&self, log: Vec<Value>) {
        *self.log.lock().unwrap() = log;
        *self.context.lock().unwrap() = None;
        self.approvals.lock().unwrap().clear();
        self.questions.lock().unwrap().clear();
    }

    fn snapshot(&self) -> (Vec<Value>, Option<Value>) {
        (self.log.lock().unwrap().clone(), self.context.lock().unwrap().clone())
    }

    /// The id of the question the agent waits for an answer to, if there is one.
    fn pending_question(&self) -> Option<String> {
        self.questions.lock().unwrap().keys().next().cloned()
    }

    fn answer_question(&self, id: &str, answer: &str) -> bool {
        let reply = self.questions.lock().unwrap().remove(id);
        let sent = reply.is_some_and(|reply| reply.send(answer.to_owned()).is_ok());
        if sent {
            self.record(&json!({"type": "question", "id": id, "status": "answered", "answer": answer}));
        }
        sent
    }

    fn answer_approval(&self, id: &str, allow: bool) -> bool {
        let reply = self.approvals.lock().unwrap().remove(id);
        reply.is_some_and(|reply| reply.send(allow).is_ok())
    }

    /// The prompt that asked is gone: unanswered approvals and questions are cancelled.
    fn cancel_pending(&self) {
        let approvals: Vec<String> = self.approvals.lock().unwrap().drain().map(|(id, _)| id).collect();
        let questions: Vec<String> = self.questions.lock().unwrap().drain().map(|(id, _)| id).collect();
        for id in approvals {
            self.record(&json!({"type": "tool", "id": id, "status": "cancelled"}));
            self.send(json!({"type": "approval", "id": id, "status": "cancelled"}));
        }
        for id in questions {
            self.push(json!({"type": "question", "id": id, "status": "cancelled"}));
        }
    }

    /// What the speaker produced, as the device gets it.
    fn send_spoken(&self, spoken: Spoken) {
        match spoken {
            Spoken::Start(seq) => self.send(json!({"type": "audio_start", "seq": seq})),
            Spoken::Audio(bytes) => self.send_out(Out::Audio(bytes)),
            Spoken::End(seq) => self.send(json!({"type": "audio_end", "seq": seq})),
            Spoken::Error(error) => self.send(json!({"type": "error", "text": format!("speech: {error}")})),
        }
    }
}

/// The [`Frontend`] of a talk conversation.
struct TalkFrontend(Arc<Hub>);

impl Frontend for TalkFrontend {
    fn emit(&self, event: Event) {
        let hub = &self.0;
        match event {
            Event::Context(usage) => *hub.context.lock().unwrap() = Some(context_event(usage)),
            // The device shows the answer, not the thinking; a subagent's text is not spoken.
            Event::Reasoning(_) | Event::Sub { .. } => {}
            Event::Text(text) => {
                hub.push(json!({"type": "text", "text": text}));
                hub.speak(Speak::Text(text));
            }
            Event::ToolStarted(call) => {
                // What was said before the call is spoken now, not after the tool is done.
                hub.speak(Speak::Flush);
                hub.push(tool_event(&call, "running"));
            }
            other => {
                if let Some(json) = event_json(other) {
                    hub.push(json);
                }
            }
        }
    }

    fn approve(&self, call: &ToolCall) -> BoxFuture<'static, bool> {
        let hub = self.0.clone();
        let (reply, answer) = oneshot::channel();
        hub.approvals.lock().unwrap().insert(call.id.clone(), reply);
        hub.record(&tool_event(call, "pending"));
        hub.send(json!({
            "type": "approval",
            "id": call.id,
            "name": call.name,
            "title": call.title,
            "args": clip_args(&call.args),
        }));
        let id = call.id.clone();
        Box::pin(async move {
            let allowed = tokio::time::timeout(PATIENCE, answer).await == Ok(Ok(true));
            // Still there: nobody decided in time.
            if hub.approvals.lock().unwrap().remove(&id).is_some() {
                hub.record(&json!({"type": "tool", "id": id, "status": "cancelled"}));
                hub.send(json!({"type": "approval", "id": id, "status": "cancelled"}));
            }
            allowed
        })
    }

    fn ask(&self, question: &Question) -> BoxFuture<'static, Option<String>> {
        let hub = self.0.clone();
        let (reply, answer) = oneshot::channel();
        hub.questions.lock().unwrap().insert(question.id.clone(), reply);
        let mut event = json!({
            "type": "question",
            "id": question.id,
            "text": question.question,
            "options": question.options,
        });
        hub.send(event.clone());
        event["status"] = json!("pending");
        event["question"] = json!(question.question);
        hub.record(&event);
        // The question is spoken, and the device listens for the answer.
        hub.speak(Speak::Flush);
        hub.speak(Speak::Text(question.question.clone()));
        hub.speak(Speak::Flush);
        let id = question.id.clone();
        Box::pin(async move {
            let answer = tokio::time::timeout(PATIENCE, answer).await.ok().and_then(Result::ok);
            if hub.questions.lock().unwrap().remove(&id).is_some() {
                hub.push(json!({"type": "question", "id": id, "status": "cancelled"}));
            }
            answer
        })
    }
}

/// The conversation of a device: what it reports to, and the agent's session once one runs.
struct Conversation {
    frontend: Arc<TalkFrontend>,
    /// Held while an answer is being made.
    state: tokio::sync::Mutex<Option<State>>,
}

struct State {
    session: Session,
    id: String,
    agent: String,
    /// When the last answer ended.
    last: Instant,
}

impl Conversation {
    fn new() -> Arc<Self> {
        Arc::new(Self { frontend: Arc::new(TalkFrontend(Arc::default())), state: tokio::sync::Mutex::new(None) })
    }

    fn hub(&self) -> &Hub {
        &self.frontend.0
    }
}

/// The devices and what they say to the agents.
pub struct Talk {
    devices: Mutex<Devices>,
    factory: Arc<Factory>,
    store: Store,
    manager: Arc<Manager>,
    voice: RwLock<Arc<dyn VoiceProvider>>,
    conversations: Mutex<HashMap<String, Arc<Conversation>>>,
    /// Called when a session was saved, so that the pages reload their lists.
    changed: Arc<dyn Fn() + Send + Sync>,
}

impl Talk {
    pub fn new(
        devices: Devices,
        factory: Arc<Factory>,
        store: Store,
        manager: Arc<Manager>,
        voice: Arc<dyn VoiceProvider>,
        changed: Arc<dyn Fn() + Send + Sync>,
    ) -> Arc<Self> {
        Arc::new(Self {
            devices: Mutex::new(devices),
            factory,
            store,
            manager,
            voice: RwLock::new(voice),
            conversations: Mutex::default(),
            changed,
        })
    }

    /// Uses `voice` instead of the configured providers (tests).
    #[cfg(test)]
    pub fn set_voice(&self, voice: Arc<dyn VoiceProvider>) {
        *self.voice.write().unwrap() = voice;
    }

    /// The devices for the page, without their tokens.
    pub fn list(&self) -> Vec<Value> {
        let conversations = self.conversations.lock().unwrap();
        let devices = self.devices.lock().unwrap();
        devices
            .list()
            .iter()
            .map(|device| {
                let mut value = device.to_public();
                value["connected"] = json!(conversations.get(&device.name).is_some_and(|c| c.hub().connected()));
                value
            })
            .collect()
    }

    /// Adds a device talking to `agent`; its token, which is not kept anywhere, is returned.
    pub fn create(&self, name: &str, agent: &str) -> Result<(Value, String), String> {
        let token = random_token().map_err(|e| e.to_string())?;
        let device = self.devices.lock().unwrap().create(name, agent, &token)?;
        Ok((device.to_public(), token))
    }

    /// Gives a device a new token; the connection that uses the old one ends.
    pub fn renew(&self, name: &str) -> Result<String, String> {
        let token = random_token().map_err(|e| e.to_string())?;
        self.devices.lock().unwrap().renew(name, &token)?;
        self.disconnect(name);
        Ok(token)
    }

    pub fn remove(&self, name: &str) -> Result<(), String> {
        self.devices.lock().unwrap().remove(name)?;
        self.disconnect(name);
        self.conversations.lock().unwrap().remove(name);
        Ok(())
    }

    /// Ends the connection of a device (its answer in progress is stopped with it).
    fn disconnect(&self, name: &str) {
        if let Some(conversation) = self.conversations.lock().unwrap().get(name) {
            *conversation.hub().sink.lock().unwrap() = (0, None);
        }
    }

    /// The device `token` belongs to.
    pub(super) fn authenticate(&self, token: &str) -> Option<Device> {
        self.devices.lock().unwrap().find(token).cloned()
    }

    fn conversation(&self, device: &str) -> Arc<Conversation> {
        self.conversations.lock().unwrap().entry(device.to_owned()).or_insert_with(Conversation::new).clone()
    }

    fn voice(&self, agent: &str) -> Result<Voice, String> {
        let provider = self.voice.read().unwrap().clone();
        provider.voice(agent)
    }

    /// Serves one connection until it ends.
    pub async fn serve(self: Arc<Self>, mut socket: WebSocket) {
        let connection = match tokio::time::timeout(HELLO_TIMEOUT, self.hello(&mut socket)).await {
            Ok(Ok(connection)) => connection,
            Ok(Err(error)) => return reject(socket, &error).await,
            Err(_) => return reject(socket, "no hello within 10 seconds").await,
        };
        let (sink, stream) = socket.split();
        let (tx, rx) = mpsc::unbounded_channel();
        let writer = tokio::spawn(write_loop(sink, rx));
        let generation = connection.hub().attach(tx);
        connection.hub().send(json!({
            "type": "ready",
            "agent": connection.device.agent,
            "device": connection.device.name,
            "tts_sample_rate": connection.voice.tts.sample_rate(),
        }));
        let conversation = connection.conversation.clone();
        connection.run(stream, writer).await;
        conversation.hub().detach(generation);
    }

    /// Reads the first message and opens the connection it asks for.
    async fn hello(self: &Arc<Self>, socket: &mut WebSocket) -> Result<Connection, String> {
        let first = loop {
            match socket.recv().await {
                Some(Ok(Message::Text(text))) => break text,
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(_)) => return Err("the first message must be a hello".into()),
                _ => return Err("closed".into()),
            }
        };
        let hello: Value = serde_json::from_str(first.as_str()).map_err(|_| "the hello is not JSON")?;
        if hello["type"] != "hello" {
            return Err("the first message must be a hello".into());
        }
        let device = self
            .authenticate(hello["token"].as_str().unwrap_or_default())
            .ok_or("unknown device token")?;
        let rate = match hello["sample_rate"].as_u64() {
            None => DEFAULT_RATE,
            Some(rate) if RATES.contains(&rate) => rate as u32,
            Some(rate) => return Err(format!("sample_rate {rate} is not between 8000 and 48000")),
        };
        if !self.factory.agents().knows(&device.agent) {
            return Err(format!("the agent {} of this device does not exist", device.agent));
        }
        let voice = self.voice(&device.agent)?;
        Ok(Connection {
            talk: self.clone(),
            conversation: self.conversation(&device.name),
            token: hello["token"].as_str().unwrap_or_default().to_owned(),
            device,
            voice,
            rate,
            listening: None,
            jobs: Vec::new(),
        })
    }

    /// A new session of the device's agent, with the voice note, saved at once so that its id is taken.
    fn begin(&self, conversation: &Conversation, device: &Device) -> Result<State, String> {
        let mut setup = self.factory.setup(&device.agent)?;
        setup.preamble.push_str(VOICE_NOTE);
        let session = Session::from_setup(setup, conversation.frontend.clone());
        let id = self.store.new_id();
        let log = vec![json!({"type": "title", "text": format!("talk: {}", device.name)})];
        conversation.hub().reset(log.clone());
        self.store
            .save(&id, &[], &log, None, &Choices::for_agent(&device.agent), None)
            .map_err(|e| format!("could not save session {id}: {e}"))?;
        (self.changed)();
        Ok(State { session, id, agent: device.agent.clone(), last: Instant::now() })
    }

    /// How long a conversation continues after its last answer.
    fn idle(&self) -> Duration {
        self.factory.config().talk_idle().unwrap_or(Duration::from_secs(DEFAULT_TALK_IDLE_MINUTES * 60))
    }
}

/// Tells the client why it is turned away, and closes.
async fn reject(mut socket: WebSocket, error: &str) {
    let _ = socket.send(Message::Text(json!({"type": "error", "text": error}).to_string().into())).await;
    let _ = socket.send(Message::Close(None)).await;
}

/// Sends what the conversation reports; ends with the connection.
async fn write_loop(mut sink: SplitSink<WebSocket, Message>, mut rx: mpsc::UnboundedReceiver<Out>) {
    while let Some(out) = rx.recv().await {
        let message = match out {
            Out::Json(value) => Message::Text(value.to_string().into()),
            Out::Audio(bytes) => Message::Binary(bytes.into()),
        };
        if sink.send(message).await.is_err() {
            return;
        }
    }
    let _ = sink.close().await;
}

/// An utterance being heard.
struct Listening {
    stt: Box<dyn SttStream>,
    unpacker: Unpacker,
}

/// An utterance being transcribed and answered.
struct Job {
    cancel: Arc<Notify>,
    handle: JoinHandle<()>,
}

/// One open connection of a device.
struct Connection {
    talk: Arc<Talk>,
    conversation: Arc<Conversation>,
    device: Device,
    token: String,
    voice: Voice,
    /// The rate of the audio the client sends.
    rate: u32,
    listening: Option<Listening>,
    jobs: Vec<Job>,
}

impl Connection {
    async fn run(mut self, mut stream: futures::stream::SplitStream<WebSocket>, mut writer: JoinHandle<()>) {
        loop {
            let message = tokio::select! {
                message = stream.next() => message,
                // The writer ends when the device went away or another connection took over.
                _ = &mut writer => None,
            };
            match message {
                Some(Ok(Message::Text(text))) => {
                    if !self.text(text.as_str()).await {
                        break;
                    }
                }
                Some(Ok(Message::Binary(bytes))) => self.audio(&bytes).await,
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
            }
        }
        // The answer in progress stops with its listener.
        self.cancel_jobs();
        writer.abort();
    }

    fn hub(&self) -> &Hub {
        self.conversation.hub()
    }

    fn error(&self, text: impl Into<String>) {
        self.hub().send(json!({"type": "error", "text": text.into()}));
    }

    /// Handles a JSON message; `false` ends the connection.
    async fn text(&mut self, text: &str) -> bool {
        let Ok(message) = serde_json::from_str::<Value>(text) else {
            self.error("the message is not JSON");
            return true;
        };
        match message["type"].as_str().unwrap_or_default() {
            "start" => return self.start().await,
            "end" => self.end(),
            "cancel" => self.cancel(),
            "answer" => {
                let (id, answer) = (message["id"].as_str().unwrap_or_default(), message["text"].as_str().unwrap_or_default().trim());
                if answer.is_empty() || !self.hub().answer_question(id, answer) {
                    self.error("no question with this id is waiting");
                }
            }
            "approve" => {
                if !self.hub().answer_approval(message["id"].as_str().unwrap_or_default(), message["allow"] == true) {
                    self.error("no approval with this id is waiting");
                }
            }
            "hello" => self.error("hello was sent already"),
            other => self.error(format!("unknown message type {other:?}")),
        }
        true
    }

    /// Whether the device may still talk (it can be deleted, or get a new token, meanwhile).
    fn allowed(&self) -> bool {
        self.talk.authenticate(&self.token).is_some_and(|d| d.name == self.device.name)
    }

    /// An utterance begins. It stops the answer in progress (barge-in), unless the agent waits
    /// for an answer to its question: this utterance is that answer.
    async fn start(&mut self) -> bool {
        if !self.allowed() {
            self.error("this device was removed or has a new token");
            return false;
        }
        if self.hub().pending_question().is_none() {
            self.cancel_jobs();
        }
        let options = crate::voice::SttOptions { sample_rate: self.rate, ..self.voice.stt_options.clone() };
        match self.voice.stt.open(options).await {
            Ok(stt) => self.listening = Some(Listening { stt, unpacker: Unpacker::default() }),
            Err(error) => {
                self.listening = None;
                self.error(format!("speech to text: {error}"));
            }
        }
        true
    }

    async fn audio(&mut self, bytes: &[u8]) {
        let Some(listening) = &mut self.listening else {
            return;
        };
        let samples = listening.unpacker.push(bytes);
        if let Err(error) = listening.stt.push(&samples).await {
            self.listening = None;
            self.error(format!("speech to text: {error}"));
        }
    }

    /// The utterance ended: a task transcribes it and gives the text to the agent.
    fn end(&mut self) {
        let Some(Listening { stt, .. }) = self.listening.take() else {
            self.error("no utterance was started");
            return;
        };
        self.jobs.retain(|job| !job.handle.is_finished());
        let cancel = Arc::new(Notify::new());
        let ctx = Ctx {
            talk: self.talk.clone(),
            conversation: self.conversation.clone(),
            device: self.device.clone(),
            voice: self.voice.clone(),
        };
        let handle = tokio::spawn(utterance(ctx, stt, cancel.clone()));
        self.jobs.push(Job { cancel, handle });
    }

    fn cancel(&mut self) {
        self.listening = None;
        self.cancel_jobs();
    }

    fn cancel_jobs(&mut self) {
        for job in self.jobs.drain(..) {
            job.cancel.notify_one();
        }
    }
}

/// What an utterance's task needs.
struct Ctx {
    talk: Arc<Talk>,
    conversation: Arc<Conversation>,
    device: Device,
    voice: Voice,
}

/// The transcript of `stt` once its utterance ended; partial ones are sent on the way.
async fn transcribe(mut stt: Box<dyn SttStream>, hub: &Hub) -> Result<String, String> {
    stt.finish().await?;
    loop {
        match stt.next().await {
            Some(SttEvent::Partial(text)) => hub.send(json!({"type": "transcript", "text": text, "final": false})),
            Some(SttEvent::Final(text)) => return Ok(text),
            Some(SttEvent::Error(error)) => return Err(error),
            None => return Err("no transcript came".into()),
        }
    }
}

/// Transcribes an utterance and answers it: as the answer to the agent's question if one
/// waits, else as a prompt.
async fn utterance(ctx: Ctx, stt: Box<dyn SttStream>, cancel: Arc<Notify>) {
    let hub = ctx.conversation.hub();
    let text = tokio::select! {
        text = transcribe(stt, hub) => text,
        _ = cancel.notified() => return,
    };
    let text = match text {
        Ok(text) => text,
        Err(error) => {
            hub.send(json!({"type": "error", "text": format!("speech to text: {error}")}));
            return hub.send(json!({"type": "done"}));
        }
    };
    hub.send(json!({"type": "transcript", "text": text, "final": true}));
    if text.is_empty() {
        return hub.send(json!({"type": "done"}));
    }
    if let Some(id) = hub.pending_question() {
        // The running answer goes on with it, and ends with its own `done`.
        hub.answer_question(&id, &text);
        return;
    }
    answer(&ctx, text, &cancel).await;
}

/// Runs `text` as the next prompt of the device's conversation and speaks the answer.
async fn answer(ctx: &Ctx, text: String, cancel: &Notify) {
    let (talk, hub) = (&ctx.talk, ctx.conversation.hub());
    let mut guard = tokio::select! {
        guard = ctx.conversation.state.lock() => guard,
        _ = cancel.notified() => return,
    };
    let current = guard.as_ref().is_some_and(|s| s.agent == ctx.device.agent && s.last.elapsed() <= talk.idle());
    if !current {
        match talk.begin(&ctx.conversation, &ctx.device) {
            Ok(state) => *guard = Some(state),
            Err(error) => {
                hub.send(json!({"type": "error", "text": error}));
                return hub.send(json!({"type": "done"}));
            }
        }
    }
    let Some(state) = guard.as_mut() else {
        return;
    };
    hub.record(&json!({"type": "user", "text": text}));
    let waiting = || hub.send(json!({"type": "note", "text": "waiting for a free slot: other conversations are working"}));
    let slot = tokio::select! {
        slot = talk.manager.slot(waiting) => slot,
        _ = cancel.notified() => None,
    };
    let Some(slot) = slot else {
        state.session.commit_stopped();
        return stopped(talk, state, hub);
    };

    let (deltas, spoken) = mpsc::unbounded_channel();
    hub.set_deltas(Some(deltas));
    let speaker = speaker::speak(spoken, ctx.voice.tts.clone(), ctx.voice.tts_options.clone(), |s| hub.send_spoken(s));
    let prompt = async {
        let result = state.session.prompt(text).await;
        drop(slot);
        hub.set_deltas(None); // the speaker ends when what is queued is spoken
        result
    };
    let result = tokio::select! {
        (result, ()) = futures::future::join(prompt, speaker) => Some(result),
        _ = cancel.notified() => None,
    };
    hub.set_deltas(None);
    match result {
        Some(result) => {
            state.last = Instant::now();
            if let Err(error) = result {
                hub.push(json!({"type": "error", "text": error}));
            }
            save(talk, state, hub);
            hub.send(json!({"type": "done"}));
        }
        None => {
            state.session.commit_stopped();
            hub.cancel_pending();
            stopped(talk, state, hub);
        }
    }
}

/// The answer was cancelled: the history keeps what was said, the session is saved.
fn stopped(talk: &Talk, state: &mut State, hub: &Hub) {
    state.last = Instant::now();
    hub.push(json!({"type": "note", "text": "stopped"}));
    save(talk, state, hub);
}

fn save(talk: &Talk, state: &State, hub: &Hub) {
    let (log, context) = hub.snapshot();
    let saved = talk.store.save(&state.id, state.session.history(), &log, context.as_ref(), &Choices::for_agent(&state.agent), None);
    match saved {
        Ok(()) => (talk.changed)(),
        Err(error) => hub.push(json!({"type": "error", "text": format!("could not save session {}: {error}", state.id)})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::voice::mock::{MockTts, MockVoice};
    use axum::Router;
    use axum::extract::{State, WebSocketUpgrade};
    use axum::routing::get;
    use rig_core::test_utils::{MockCompletionModel, MockStreamEvent};
    use std::net::SocketAddr;
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::tungstenite::Message as Wire;
    use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

    type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

    /// What the device receives.
    #[derive(Debug)]
    enum Got {
        Json(Value),
        Audio(Vec<u8>),
    }

    impl Got {
        fn kind(&self) -> String {
            match self {
                Got::Json(v) => v["type"].as_str().unwrap_or_default().to_owned(),
                Got::Audio(_) => "audio".to_owned(),
            }
        }
    }

    fn turn(events: Vec<MockStreamEvent>) -> Vec<MockStreamEvent> {
        events.into_iter().chain([MockStreamEvent::final_response_with_total_tokens(1)]).collect()
    }

    fn say(text: &str) -> Vec<MockStreamEvent> {
        turn(vec![MockStreamEvent::text(text)])
    }

    /// A talk endpoint on a mini server, one device `kitchen` with its token.
    struct Rig {
        talk: Arc<Talk>,
        addr: SocketAddr,
        voice: Arc<MockVoice>,
        token: String,
        store: Store,
        manager: Arc<Manager>,
        model: MockCompletionModel,
    }

    async fn rig(turns: Vec<Vec<MockStreamEvent>>, transcripts: &[&str], tts: MockTts, slots: usize) -> Rig {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("agent_talk_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let model = MockCompletionModel::from_stream_turns(turns);
        let config = Config::load_from(&dir.join("config.json")).unwrap();
        let factory = Factory::for_test(config, model.clone().into(), dir.clone());
        let store = Store::new(dir.join("sessions"));
        let manager = Manager::new(factory.clone(), store.clone(), slots);
        let voice = MockVoice::new(transcripts, tts);
        let talk = Talk::new(
            Devices::load(dir.join("devices.json")).unwrap(),
            factory,
            store.clone(),
            manager.clone(),
            voice.clone(),
            Arc::new(|| {}),
        );
        let (_, token) = talk.create("kitchen", "default").unwrap();
        let app = Router::new()
            .route(
                "/api/talk",
                get(|State(talk): State<Arc<Talk>>, ws: WebSocketUpgrade| async move {
                    ws.on_upgrade(move |socket| talk.serve(socket))
                }),
            )
            .with_state(talk.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        Rig { talk, addr, voice, token, store, manager, model }
    }

    async fn open(addr: SocketAddr) -> Ws {
        tokio_tungstenite::connect_async(format!("ws://{addr}/api/talk")).await.unwrap().0
    }

    async fn send(ws: &mut Ws, message: Value) {
        ws.send(Wire::Text(message.to_string().into())).await.unwrap();
    }

    /// The next message; `None` once the server closed the connection.
    async fn get_next(ws: &mut Ws) -> Option<Got> {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("the server went quiet")?;
            match message.ok()? {
                Wire::Text(text) => return Some(Got::Json(serde_json::from_str(text.as_str()).unwrap())),
                Wire::Binary(bytes) => return Some(Got::Audio(bytes.to_vec())),
                Wire::Close(_) => return None,
                _ => {}
            }
        }
    }

    /// Everything up to and including the first message that satisfies `stop`.
    async fn until(ws: &mut Ws, stop: impl Fn(&Got) -> bool) -> Vec<Got> {
        let mut got = Vec::new();
        loop {
            let message = get_next(ws).await.expect("the connection closed early");
            let end = stop(&message);
            got.push(message);
            if end {
                return got;
            }
        }
    }

    fn is(kind: &'static str) -> impl Fn(&Got) -> bool {
        move |got| got.kind() == kind
    }

    /// Opens a connection and says hello; the `ready` message.
    async fn connect(rig: &Rig) -> (Ws, Value) {
        let mut ws = open(rig.addr).await;
        send(&mut ws, json!({"type": "hello", "token": rig.token, "sample_rate": 16000})).await;
        let Some(Got::Json(ready)) = get_next(&mut ws).await else { panic!("no ready") };
        (ws, ready)
    }

    /// An utterance of `frames` frames of 800 samples.
    async fn speak(ws: &mut Ws, frames: usize) {
        send(ws, json!({"type": "start"})).await;
        for _ in 0..frames {
            ws.send(Wire::Binary(crate::voice::audio::samples_to_le(&[7; 800]).into())).await.unwrap();
        }
        send(ws, json!({"type": "end"})).await;
    }

    fn json_of(got: &[Got], kind: &str) -> Vec<Value> {
        got.iter().filter_map(|g| match g { Got::Json(v) if v["type"] == kind => Some(v.clone()), _ => None }).collect()
    }

    fn position(got: &[Got], kind: &str) -> usize {
        got.iter().position(|g| g.kind() == kind).unwrap_or_else(|| panic!("no {kind} in {got:?}"))
    }

    async fn wait_until(what: &str, check: impl Fn() -> bool) {
        for _ in 0..500 {
            if check() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never happened: {what}");
    }

    #[tokio::test]
    async fn an_utterance_goes_to_the_agent_and_the_answer_comes_back_as_text_then_audio_then_done() {
        let turns = vec![turn(vec![MockStreamEvent::text("Es ist sonnig. "), MockStreamEvent::text("Morgen regnet es.")])];
        let rig = rig(turns, &["Wie wird das Wetter?"], MockTts::new(24_000), 4).await;
        let (mut ws, ready) = connect(&rig).await;
        assert_eq!(
            ready,
            json!({"type": "ready", "agent": "default", "device": "kitchen", "tts_sample_rate": 24000})
        );
        speak(&mut ws, 2).await;
        let got = until(&mut ws, is("done")).await;

        // The order: transcript, answer text, then the audio of each sentence, then done.
        let (transcript, text, start, done) = (position(&got, "transcript"), position(&got, "text"), position(&got, "audio_start"), position(&got, "done"));
        assert!(transcript < text && text < start && start < done, "{got:?}");
        assert_eq!(done, got.len() - 1);
        assert_eq!(json_of(&got, "transcript"), [json!({"type": "transcript", "text": "Wie wird das Wetter?", "final": true})]);
        let answer: String = json_of(&got, "text").iter().map(|t| t["text"].as_str().unwrap().to_owned()).collect();
        assert_eq!(answer, "Es ist sonnig. Morgen regnet es.");
        // Two sentences, each as audio_start, two PCM frames, audio_end; the frames say the length of the sentence.
        let audio: Vec<String> = got[start..done]
            .iter()
            .map(|g| match g {
                Got::Json(v) => format!("{} {}", v["type"].as_str().unwrap(), v["seq"]),
                Got::Audio(bytes) => format!("pcm {}", crate::voice::audio::samples_from_le(bytes)[0]),
            })
            .collect();
        assert_eq!(
            audio,
            ["audio_start 1", "pcm 14", "pcm 14", "audio_end 1", "audio_start 2", "pcm 17", "pcm 17", "audio_end 2"]
        );
        // The device's audio reached the transcriber at its rate.
        assert_eq!(*rig.voice.stt.heard.lock().unwrap(), [(1600, 16_000)]);
        // The agent was told it speaks.
        let request = format!("{:?}", rig.model.requests()[0]);
        assert!(request.contains("read aloud") && request.contains("Wie wird das Wetter?"), "{request}");
        // The conversation is a session titled after the device.
        let sessions = rig.store.list();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0]["title"], "talk: kitchen");
        let saved = rig.store.load(sessions[0]["id"].as_str().unwrap()).unwrap();
        assert_eq!(saved.history.len(), 2);
        assert_eq!(saved.choices.agent, "default");
        let kinds: Vec<&str> = saved.log.iter().filter_map(|e| e["type"].as_str()).collect();
        assert_eq!(kinds, ["title", "user", "text"]);
    }

    #[tokio::test]
    async fn a_conversation_continues_until_it_has_been_idle_too_long() {
        let turns = vec![say("Eins."), say("Zwei."), say("Drei.")];
        let rig = rig(turns, &["a", "b", "c"], MockTts::new(24_000), 4).await;
        let (mut ws, _) = connect(&rig).await;
        for _ in 0..2 {
            speak(&mut ws, 1).await;
            until(&mut ws, is("done")).await;
        }
        let sessions = rig.store.list();
        assert_eq!(sessions.len(), 1, "the second utterance continues the first");
        assert_eq!(rig.store.load(sessions[0]["id"].as_str().unwrap()).unwrap().history.len(), 4);
        // The model saw the first exchange when it answered the second.
        assert!(format!("{:?}", rig.model.requests()[1].chat_history).contains("Eins."));
        // A device that comes back later (also on a new connection) starts afresh.
        drop(ws);
        rig.talk.conversation("kitchen").state.lock().await.as_mut().unwrap().last -= Duration::from_secs(3600);
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws, 1).await;
        until(&mut ws, is("done")).await;
        assert_eq!(rig.store.list().len(), 2);
        assert!(!format!("{:?}", rig.model.requests()[2].chat_history).contains("Eins."));
    }

    #[tokio::test]
    async fn a_conversation_survives_a_reconnect_within_the_idle_time() {
        let rig = rig(vec![say("Eins."), say("Zwei.")], &["a", "b"], MockTts::new(24_000), 4).await;
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws, 1).await;
        until(&mut ws, is("done")).await;
        drop(ws);
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws, 1).await;
        until(&mut ws, is("done")).await;
        assert_eq!(rig.store.list().len(), 1);
        assert!(format!("{:?}", rig.model.requests()[1].chat_history).contains("Eins."));
    }

    #[tokio::test]
    async fn cancel_stops_the_agent_and_the_queued_speech() {
        // The answer waits for the user's reply to its question, so it is still working.
        let args = json!({"question": "Welche Farbe?"});
        let turns = vec![turn(vec![MockStreamEvent::tool_call("t1", "ask_user", args)]), say("Danach.")];
        let rig = rig(turns, &["Frag mich was", "Neu"], MockTts::new(24_000), 4).await;
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws, 1).await;
        until(&mut ws, is("question")).await;
        send(&mut ws, json!({"type": "cancel"})).await;
        let got = until(&mut ws, |g| matches!(g, Got::Json(v) if v["type"] == "note")).await;
        // The question is withdrawn and the run is stopped; nothing says `done` for it.
        let cancelled = json_of(&got, "question");
        assert!(cancelled.iter().any(|q| q["status"] == "cancelled"), "{got:?}");
        assert!(matches!(&got[got.len() - 1], Got::Json(v) if v["text"] == "stopped"));
        // The history keeps the prompt with a digest, and the next utterance is a new prompt.
        speak(&mut ws, 1).await;
        let got = until(&mut ws, is("done")).await;
        assert_eq!(json_of(&got, "transcript")[0]["text"], "Neu");
        let history = format!("{:?}", rig.model.requests()[1].chat_history);
        assert!(history.contains("stopped by the user") && history.contains("Frag mich was"), "{history}");
        // The stopped answer was saved with the session.
        let id = rig.store.list()[0]["id"].as_str().unwrap().to_owned();
        assert_eq!(rig.store.list().len(), 1);
        assert!(rig.store.load(&id).unwrap().log.iter().any(|e| e["type"] == "note" && e["text"] == "stopped"));
    }

    #[tokio::test]
    async fn cancel_drops_the_sentences_that_are_still_to_be_synthesized() {
        let mut tts = MockTts::new(24_000);
        tts.slow = vec!["Eins.", "Zwei.", "Drei.", "Vier.", "Fünf."];
        let asked = tts.asked.clone();
        let rig = rig(vec![say("Eins. Zwei. Drei. Vier. Fünf.")], &["x"], tts, 4).await;
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws, 1).await;
        until(&mut ws, is("text")).await;
        send(&mut ws, json!({"type": "cancel"})).await;
        let got = until(&mut ws, |g| matches!(g, Got::Json(v) if v["type"] == "note")).await;
        assert!(got.iter().all(|g| g.kind() != "done"));
        let then = asked.lock().unwrap().len();
        assert!(then < 5, "{then}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(asked.lock().unwrap().len(), then, "synthesis went on after the cancel");
        // Nothing but silence follows (a stray audio_end of a dropped sentence would show here).
        assert!(tokio::time::timeout(Duration::from_millis(100), get_next(&mut ws)).await.is_err());
    }

    #[tokio::test]
    async fn a_question_can_also_be_answered_with_a_text_message() {
        let args = json!({"question": "Welche Farbe?"});
        let turns = vec![turn(vec![MockStreamEvent::tool_call("t1", "ask_user", args)]), say("Gelb also.")];
        let rig = rig(turns, &["Erste Frage"], MockTts::new(24_000), 4).await;
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws, 1).await;
        let asked = until(&mut ws, is("question")).await;
        let id = json_of(&asked, "question")[0]["id"].as_str().unwrap().to_owned();
        send(&mut ws, json!({"type": "answer", "id": id, "text": "gelb"})).await;
        let got = until(&mut ws, is("done")).await;
        assert_eq!(json_of(&got, "text")[0]["text"], "Gelb also.");
        assert!(format!("{:?}", rig.model.requests()[1].chat_history).contains("The user answered: gelb"));
    }

    #[tokio::test]
    async fn speaking_while_the_agent_answers_is_a_barge_in() {
        let mut tts = MockTts::new(24_000);
        tts.slow = vec!["Eins.", "Zwei."];
        let rig = rig(vec![say("Eins. Zwei."), say("Neue Antwort.")], &["Erste Frage", "Zweite Frage"], tts, 4).await;
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws, 1).await;
        until(&mut ws, is("text")).await;
        // No cancel message: a new utterance stops the old answer by itself.
        speak(&mut ws, 1).await;
        let got = until(&mut ws, is("done")).await;
        assert!(json_of(&got, "note").iter().any(|n| n["text"] == "stopped"), "{got:?}");
        assert_eq!(json_of(&got, "transcript")[0]["text"], "Zweite Frage");
        assert_eq!(json_of(&got, "text")[0]["text"], "Neue Antwort.");
        // One session. The first answer was complete when it was stopped (only its speech was
        // cut off), so the history has it whole; the first utterance got no `done`.
        assert_eq!(rig.store.list().len(), 1);
        let history = format!("{:?}", rig.model.requests()[1].chat_history);
        assert!(history.contains("Erste Frage") && history.contains("Eins. Zwei."), "{history}");
    }

    #[tokio::test]
    async fn a_question_is_spoken_and_the_next_utterance_answers_it() {
        let args = json!({"question": "Welche Farbe?", "options": ["rot", "blau"]});
        let turns = vec![turn(vec![MockStreamEvent::tool_call("t1", "ask_user", args)]), say("Blau ist schön.")];
        let rig = rig(turns, &["Mal etwas", "blau"], MockTts::new(24_000), 4).await;
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws, 1).await;
        let got = until(&mut ws, is("audio_end")).await;
        let question = &json_of(&got, "question")[0];
        assert_eq!(question["text"], "Welche Farbe?");
        assert_eq!(question["options"], json!(["rot", "blau"]));
        assert!(position(&got, "question") < position(&got, "audio_start"));
        // The device listens again; what is heard answers the question, and the answer goes on.
        speak(&mut ws, 1).await;
        let got = until(&mut ws, is("done")).await;
        assert_eq!(json_of(&got, "transcript")[0]["text"], "blau");
        assert_eq!(json_of(&got, "text")[0]["text"], "Blau ist schön.");
        assert_eq!(got.iter().filter(|g| g.kind() == "done").count(), 1);
        assert!(format!("{:?}", rig.model.requests()[1].chat_history).contains("The user answered: blau"));
        // Only one session: the answer was no new prompt.
        assert_eq!(rig.store.list().len(), 1);
    }

    #[tokio::test]
    async fn an_approval_waits_for_a_touch_and_a_wrong_id_is_an_error() {
        let args = json!({"command": "echo spoken-approved"});
        let turns = vec![turn(vec![MockStreamEvent::tool_call("t1", "execute", args)]), say("Erledigt.")];
        let rig = rig(turns, &["Mach was"], MockTts::new(24_000), 4).await;
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws, 1).await;
        let got = until(&mut ws, is("approval")).await;
        let approval = got.last().map(|g| match g { Got::Json(v) => v.clone(), _ => unreachable!() }).unwrap();
        assert_eq!((approval["id"].as_str(), approval["name"].as_str()), (Some("t1"), Some("execute")));
        assert!(approval["args"]["command"].as_str().unwrap().contains("spoken-approved"));
        send(&mut ws, json!({"type": "approve", "id": "nope", "allow": true})).await;
        let got = until(&mut ws, is("error")).await;
        assert!(json_of(&got, "error")[0]["text"].as_str().unwrap().contains("approval"));
        send(&mut ws, json!({"type": "approve", "id": "t1", "allow": true})).await;
        let got = until(&mut ws, is("done")).await;
        let finished: Vec<&Value> = got.iter().filter_map(|g| match g { Got::Json(v) if v["type"] == "tool" && v["status"] == "done" => Some(v), _ => None }).collect();
        assert!(finished[0]["output"].as_str().unwrap().contains("spoken-approved"), "{got:?}");
    }

    #[tokio::test]
    async fn a_declined_approval_does_not_run_the_tool() {
        let args = json!({"command": "echo never-printed"});
        let turns = vec![turn(vec![MockStreamEvent::tool_call("t1", "execute", args)]), say("Gut, dann nicht.")];
        let rig = rig(turns, &["Mach was"], MockTts::new(24_000), 4).await;
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws, 1).await;
        until(&mut ws, is("approval")).await;
        send(&mut ws, json!({"type": "approve", "id": "t1", "allow": false})).await;
        let got = until(&mut ws, is("done")).await;
        assert!(json_of(&got, "tool").iter().any(|t| t["status"] == "denied"), "{got:?}");
        assert!(!format!("{got:?}").contains("never-printed\\n"));
    }

    #[tokio::test]
    async fn text_before_a_tool_call_is_spoken_before_the_tool_finishes() {
        let args = json!({"question": "Und?"});
        let turns = vec![
            turn(vec![MockStreamEvent::text("Moment, ich schaue nach"), MockStreamEvent::tool_call("t1", "ask_user", args)]),
            say("Fertig."),
        ];
        let tts = MockTts::new(24_000);
        let asked = tts.asked.clone();
        let rig = rig(turns, &["Hallo"], tts, 4).await;
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws, 1).await;
        until(&mut ws, is("question")).await;
        wait_until("the unfinished sentence is spoken", || asked.lock().unwrap().iter().any(|t| t == "Moment, ich schaue nach")).await;
    }

    #[tokio::test]
    async fn a_failed_synthesis_is_reported_and_the_answer_still_ends() {
        let mut tts = MockTts::new(24_000);
        tts.broken = vec!["Zwei."];
        let rig = rig(vec![say("Eins. Zwei. Drei.")], &["x"], tts, 4).await;
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws, 1).await;
        let got = until(&mut ws, is("done")).await;
        assert!(json_of(&got, "error")[0]["text"].as_str().unwrap().contains("no voice"));
        assert_eq!(json_of(&got, "audio_end").len(), 2);
    }

    #[tokio::test]
    async fn silence_is_answered_with_an_empty_transcript_and_done() {
        let rig = rig(vec![], &[""], MockTts::new(24_000), 4).await;
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws, 1).await;
        let got = until(&mut ws, is("done")).await;
        assert_eq!(json_of(&got, "transcript"), [json!({"type": "transcript", "text": "", "final": true})]);
        assert!(rig.model.requests().is_empty() && rig.store.list().is_empty());
    }

    #[tokio::test]
    async fn the_agent_waits_for_a_free_slot_like_every_conversation() {
        let rig = rig(vec![say("Hallo.")], &["x"], MockTts::new(24_000), 1).await;
        let slot = rig.manager.slot(|| panic!("a slot is free")).await.unwrap();
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws, 1).await;
        let got = until(&mut ws, is("note")).await;
        assert!(json_of(&got, "note")[0]["text"].as_str().unwrap().contains("waiting for a free slot"));
        assert!(rig.model.requests().is_empty());
        drop(slot);
        let got = until(&mut ws, is("done")).await;
        assert_eq!(json_of(&got, "text")[0]["text"], "Hallo.");
    }

    #[tokio::test]
    async fn a_connection_must_say_hello_with_a_device_token_first() {
        let rig = rig(vec![], &[], MockTts::new(24_000), 4).await;
        let reject = |message: Wire| async move {
            let mut ws = open(rig.addr).await;
            ws.send(message).await.unwrap();
            let first = get_next(&mut ws).await;
            let closed = get_next(&mut ws).await.is_none();
            (first, closed)
        };
        let (first, closed) = reject(Wire::Text(json!({"type": "hello", "token": "wrong"}).to_string().into())).await;
        assert!(matches!(&first, Some(Got::Json(v)) if v["type"] == "error" && v["text"] == "unknown device token"), "{first:?}");
        assert!(closed);
        let (first, _) = reject(Wire::Text(json!({"type": "start"}).to_string().into())).await;
        assert!(matches!(&first, Some(Got::Json(v)) if v["text"].as_str().unwrap().contains("hello")), "{first:?}");
        let (first, _) = reject(Wire::Binary(vec![1, 2].into())).await;
        assert!(matches!(&first, Some(Got::Json(v)) if v["type"] == "error"), "{first:?}");
        let (first, _) = reject(Wire::Text("nonsense".into())).await;
        assert!(matches!(&first, Some(Got::Json(v)) if v["type"] == "error"), "{first:?}");
        let body = json!({"type": "hello", "token": rig.token, "sample_rate": 100});
        let (first, _) = reject(Wire::Text(body.to_string().into())).await;
        assert!(matches!(&first, Some(Got::Json(v)) if v["text"].as_str().unwrap().contains("sample_rate")), "{first:?}");
    }

    #[tokio::test]
    async fn bad_messages_are_errors_not_crashes() {
        let rig = rig(vec![say("Hallo.")], &["x"], MockTts::new(24_000), 4).await;
        let (mut ws, _) = connect(&rig).await;
        for message in [Wire::Text("not json".into()), Wire::Text("{}".into()), Wire::Text(json!({"type": "end"}).to_string().into())] {
            ws.send(message).await.unwrap();
            assert_eq!(get_next(&mut ws).await.unwrap().kind(), "error");
        }
        send(&mut ws, json!({"type": "answer", "id": "none", "text": "x"})).await;
        assert_eq!(get_next(&mut ws).await.unwrap().kind(), "error");
        // Audio outside an utterance is ignored, and the connection still works.
        ws.send(Wire::Binary(vec![1, 2, 3].into())).await.unwrap();
        speak(&mut ws, 1).await;
        until(&mut ws, is("done")).await;
    }

    #[tokio::test]
    async fn a_removed_device_is_turned_away_and_a_new_token_ends_the_old_connection() {
        let rig = rig(vec![say("Hallo.")], &["x"], MockTts::new(24_000), 4).await;
        let (mut ws, _) = connect(&rig).await;
        assert_eq!(rig.talk.list()[0]["connected"], true);
        let new_token = rig.talk.renew("kitchen").unwrap();
        assert!(get_next(&mut ws).await.is_none(), "the old connection ends");
        let mut old = open(rig.addr).await;
        send(&mut old, json!({"type": "hello", "token": rig.token})).await;
        assert_eq!(get_next(&mut old).await.unwrap().kind(), "error");
        let mut fresh = open(rig.addr).await;
        send(&mut fresh, json!({"type": "hello", "token": new_token})).await;
        assert_eq!(get_next(&mut fresh).await.unwrap().kind(), "ready");
        rig.talk.remove("kitchen").unwrap();
        assert!(get_next(&mut fresh).await.is_none());
        wait_until("the list is empty", || rig.talk.list().is_empty()).await;
    }

    #[tokio::test]
    async fn a_second_connection_of_a_device_takes_over() {
        let rig = rig(vec![say("Hallo.")], &["x"], MockTts::new(24_000), 4).await;
        let (mut first, _) = connect(&rig).await;
        let (mut second, _) = connect(&rig).await;
        assert!(get_next(&mut first).await.is_none());
        speak(&mut second, 1).await;
        until(&mut second, is("done")).await;
    }
}
