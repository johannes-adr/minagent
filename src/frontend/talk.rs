//! Voice devices talking to an agent: `GET /api/talk` is a WebSocket a device (a Raspberry Pi
//! with a screen, say) opens with its device token. It sends microphone audio as binary
//! frames and gets the answer as text events and spoken audio.
//!
//! The voice is GPT-Live, a speech-to-speech model (see [`crate::voice::live`]): it hears the
//! audio, talks by itself and hands everything that needs facts, tools or the user's data to
//! the device's agent through one function, `ask_agent`. The agent runs in the conversation of
//! the device (its tools, skills and approvals as in the chat); what it answers, the voice
//! says in its own words.
//!
//! Client to server, JSON text frames: `hello` (first, with the device token and the rate of
//! its audio), `start` (an utterance begins; binary PCM16 mono frames follow), `end` (it
//! ended), `cancel` (stop the agent's work, drop what is being said), `answer` (to a
//! `question`), `approve` (to an `approval`) and `widget_event` (`{id, action}`: a touch on a
//! button of a widget, see below).
//!
//! Server to client: `ready` (with `now`, the server's clock in milliseconds), `widget` and
//! `widget_remove` (see below), `transcript` (what the user said; partial ones first, then the
//! final one), `text` (fragments of what the voice says), `tool` and `subagent` (as the chat
//! shows them), `question` (`ask_user`: the voice asks it, and the next utterance is the
//! answer), `approval` (a touch dialog; never decided by voice), `audio_start`, binary PCM16
//! frames at `tts_sample_rate`, `audio_end`, `note`, `error`, and `done` after every turn that
//! was not cancelled (an `error` may come before it). GPT-Live has no event for the end of a
//! turn: a turn is over when nothing was heard or said for a moment and no task is running.
//!
//! Widgets are small pieces of plain HTML that scripts show on the device (`device.show` in
//! `execute_javascript`; the harness does not know what they are for): `widget` is
//! `{id, html, alarm, now}` and shows or replaces the widget `id`, `widget_remove` is `{id}`.
//! The page sanitizes the HTML with a small whitelist (no scripts, styles or links) and gives
//! it minimal CSS; its only behaviour is generic: `<time data-countdown>` counts down to an
//! ISO time or epoch milliseconds (corrected by `now`), `<time data-clock>` shows a time,
//! `<button data-action="x">` sends `widget_event` `{id, action: "x"}`, and `alarm: true`
//! plays a looping beep while the widget is there. The server keeps the active widgets of a
//! device in memory and sends them again after every `ready`; an event runs the function the
//! widget's `on` names for the action, with the rights of the widget (none, unless a
//! scheduled job showed it), and nobody is asked.
//!
//! Media is the one thing that loads from outside: `<video data-src="https://...">` (and
//! `<audio>`) plays if its host is in `talk.media_hosts`, which `ready` carries as `media_hosts`
//! and `device.show` enforces as well. `data-on-ended="x"` sends `widget_event` `{id, action:
//! "x"}` when it ends. While media plays the page does not start utterances (the wake word
//! still works and pauses it); the media's sound never goes to the server.
//!
//! Every device has a conversation of its own, in parallel to the chat and the webhook runs
//! (it takes one of the `max_parallel` slots while the agent works). It continues for
//! `talk.idle_minutes` after the last answer, also across reconnects, and is saved like
//! a chat, titled `talk: <device>`. The live session itself lasts as long as the connection.

use super::manager::Manager;
use super::web::{append, clip_args, context_event, event_json, random_token, tool_event};
use super::{Event, Frontend, Question, ToolCall};
use crate::config::DEFAULT_TALK_IDLE_MINUTES;
use crate::devices::{Device, Devices};
use crate::factory::Factory;
use crate::harness::Session;
use crate::sessions::{Choices, Store};
#[cfg(feature = "javascript")]
use crate::tools::execute_javascript::{Call, DeviceLink, Host, device_ready, invoke_with};
use crate::voice::LiveProvider;
use crate::widgets::{Widget, Widgets};
use crate::voice::audio::{Resampler, Unpacker, samples_to_le};
use crate::voice::live::{self, Live, LiveConfig, LiveEvent};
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
/// A turn is over when this long nothing was heard or said and no task runs.
const SETTLE: Duration = if cfg!(test) { Duration::from_millis(150) } else { Duration::from_millis(1500) };
/// An utterance that got no reaction at all (noise, silence) ends after this long.
const NO_REPLY: Duration = if cfg!(test) { Duration::from_millis(400) } else { Duration::from_secs(8) };
/// The live session is closed after this long without an utterance or a task (it costs money while it is open).
const LIVE_IDLE: Duration = if cfg!(test) { Duration::from_millis(1500) } else { Duration::from_secs(10) };
/// The model finds the end of an utterance by itself, from silence: after `end` this much of it is sent.
const SILENCE_MS: u32 = 900;

/// Added to the system prompt of a talk conversation.
const VOICE_NOTE: &str = "\n\n# Voice\n\nThe user speaks to you through a voice interface: what you answer is relayed to the \
user by a voice that says it in its own words. Answer briefly, in plain short sentences. Use no markdown, no lists or tables, \
no code blocks and no emojis. Write numbers, dates, times and units the way they are spoken. If you need to ask the user \
something, keep the question short.";

/// The server's clock in milliseconds since the epoch.
fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// What an older connection of a device is told when a newer one takes over.
const REPLACED: &str = "this device was opened somewhere else";

/// What goes to the device.
#[derive(Debug)]
pub enum Out {
    Json(Value),
    /// PCM16 little-endian at the voice's rate, sent as a binary frame.
    Audio(Vec<u8>),
}

/// What a conversation reports to and asks of its device: a [`Frontend`] whose events go to
/// the connected device (if any) and into the log that is saved as the session.
#[derive(Default)]
struct Hub {
    /// The connection that is there now, and which one it is.
    sink: Mutex<(u64, Option<mpsc::UnboundedSender<Out>>)>,
    /// Where things the live voice should say go (the connection's relay).
    voice: Mutex<Option<mpsc::UnboundedSender<String>>>,
    /// The text the agent answers with while a task runs.
    collect: Mutex<Option<String>>,
    log: Mutex<Vec<Value>>,
    context: Mutex<Option<Value>>,
    /// What scripts show on the device; it keeps them across connections.
    widgets: Mutex<Widgets>,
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

    /// Has the voice say `text`.
    fn tell(&self, text: String) {
        if let Some(voice) = &*self.voice.lock().unwrap() {
            let _ = voice.send(text);
        }
    }

    /// Has the voice say `text` if a live session is open; otherwise the device shows it as a note.
    #[cfg_attr(not(feature = "javascript"), allow(dead_code))]
    fn say(&self, text: &str) {
        let open = self.voice.lock().unwrap().as_ref().is_some_and(|voice| !voice.is_closed());
        if open {
            self.tell(text.to_owned());
        } else {
            self.push(json!({"type": "note", "text": text}));
        }
    }

    /// Shows `widget` on the device (replacing the one with its id).
    #[cfg_attr(not(feature = "javascript"), allow(dead_code))]
    fn show(&self, widget: Widget) -> Result<(), String> {
        let event = widget.event(now_ms());
        self.widgets.lock().unwrap().put(widget)?;
        self.send(event);
        Ok(())
    }

    /// Removes a widget; whether there was one.
    #[cfg_attr(not(feature = "javascript"), allow(dead_code))]
    fn hide(&self, id: &str) -> bool {
        let removed = self.widgets.lock().unwrap().remove(id);
        if removed {
            self.send(json!({"type": "widget_remove", "id": id}));
        }
        removed
    }

    /// The widgets again, for a device that just connected.
    fn resend_widgets(&self) {
        let now = now_ms();
        for widget in self.widgets.lock().unwrap().list() {
            self.send(widget.event(now));
        }
    }

    fn set_voice(&self, voice: Option<mpsc::UnboundedSender<String>>) {
        *self.voice.lock().unwrap() = voice;
    }

    /// Starts (`Some`) or ends collecting the agent's answer text; what was collected.
    fn set_collect(&self, collect: Option<String>) -> Option<String> {
        std::mem::replace(&mut *self.collect.lock().unwrap(), collect)
    }

    /// Makes `tx` the connection that gets everything from now on; the previous one ends.
    fn attach(&self, tx: mpsc::UnboundedSender<Out>) -> u64 {
        let mut sink = self.sink.lock().unwrap();
        // A device has one connection: the newer one wins. The older page is told so, so that it
        // doesn't connect again and push the newer one out in turn (two open pages would loop).
        if let Some(old) = &sink.1 {
            let _ = old.send(Out::Json(json!({"type": "error", "code": "replaced", "text": REPLACED})));
        }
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
}

/// The [`Frontend`] of a talk conversation.
struct TalkFrontend(Arc<Hub>);

impl Frontend for TalkFrontend {
    fn emit(&self, event: Event) {
        let hub = &self.0;
        match event {
            Event::Context(usage) => *hub.context.lock().unwrap() = Some(context_event(usage)),
            // The device shows what the voice says, not the thinking; a subagent's text is not the answer.
            Event::Reasoning(_) | Event::Sub { .. } => {}
            // The answer goes to the voice as the result of the task, not to the screen.
            Event::Text(text) => {
                if let Some(collected) = &mut *hub.collect.lock().unwrap() {
                    collected.push_str(&text);
                }
            }
            Event::ToolStarted(call) => hub.push(tool_event(&call, "running")),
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
        // The voice asks it, and the device listens for the answer.
        hub.tell(format!("Ask the user this question now: {}", question.question));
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
    /// Held while the agent works on a task.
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
    voice: RwLock<Arc<dyn LiveProvider>>,
    conversations: Mutex<HashMap<String, Arc<Conversation>>>,
    /// Called when a session was saved, so that the pages reload their lists.
    changed: Arc<dyn Fn() + Send + Sync>,
    /// What scripts of the widgets' buttons reach (`schedule`, `device`).
    #[cfg(feature = "javascript")]
    host: Mutex<Option<Arc<Host>>>,
    /// The zone the agent is told the time in.
    #[cfg(feature = "javascript")]
    zone: Mutex<Option<jiff::tz::TimeZone>>,
}

impl Talk {
    pub fn new(
        devices: Devices,
        factory: Arc<Factory>,
        store: Store,
        manager: Arc<Manager>,
        voice: Arc<dyn LiveProvider>,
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
            #[cfg(feature = "javascript")]
            host: Mutex::default(),
            #[cfg(feature = "javascript")]
            zone: Mutex::default(),
        })
    }

    /// Lets the scripts of widgets reach `host`, and tells the agent the time in `zone`.
    #[cfg(feature = "javascript")]
    pub fn set_host(&self, host: Arc<Host>, zone: jiff::tz::TimeZone) {
        *self.host.lock().unwrap() = Some(host);
        *self.zone.lock().unwrap() = Some(zone);
    }

    /// What the agent is told with every task: the local time, which the model can not know.
    fn time_note(&self) -> String {
        #[cfg(feature = "javascript")]
        if let Some(zone) = &*self.zone.lock().unwrap() {
            return format!("[Local time now: {}]\n", crate::schedules::now_line(zone, jiff::Timestamp::now()));
        }
        String::new()
    }

    /// Uses `voice` instead of the configured connections (tests).
    #[cfg(test)]
    pub fn set_voice(&self, voice: Arc<dyn LiveProvider>) {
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

    /// Ends the connection of a device (its work in progress is stopped with it).
    fn disconnect(&self, name: &str) {
        if let Some(conversation) = self.conversations.lock().unwrap().get(name) {
            *conversation.hub().sink.lock().unwrap() = (0, None);
        }
    }

    /// The device `token` belongs to.
    pub(super) fn authenticate(&self, token: &str) -> Option<Device> {
        self.devices.lock().unwrap().find(token).cloned()
    }

    /// The conversation of the device `name`, which must exist.
    #[cfg(feature = "javascript")]
    fn known(&self, name: &str) -> Result<Arc<Conversation>, String> {
        if !self.knows(name) {
            return Err(format!("unknown device {name:?}"));
        }
        Ok(self.conversation(name))
    }

    fn conversation(&self, device: &str) -> Arc<Conversation> {
        self.conversations.lock().unwrap().entry(device.to_owned()).or_insert_with(Conversation::new).clone()
    }

    fn voice(&self, agent: &str) -> Result<LiveConfig, String> {
        let provider = self.voice.read().unwrap().clone();
        provider.live(agent)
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
            "tts_sample_rate": live::RATE,
            "now": now_ms(),
            "media_hosts": self.factory.config().talk_media_hosts(),
        }));
        connection.hub().resend_widgets();
        // The user's init.js may show widgets or plan jobs for the device.
        #[cfg(feature = "javascript")]
        if let Some(host) = self.host.lock().unwrap().clone() {
            let device = connection.device.name.clone();
            tokio::spawn(async move { device_ready(host, &device).await });
        }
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
        let config = self.voice(&device.agent)?;
        Ok(Connection {
            talk: self.clone(),
            conversation: self.conversation(&device.name),
            token: hello["token"].as_str().unwrap_or_default().to_owned(),
            device,
            config,
            rate,
            run: None,
            utterance: None,
        })
    }

    /// A new session of the device's agent, with the voice note, saved at once so that its id is taken.
    fn begin(&self, conversation: &Conversation, device: &Device) -> Result<State, String> {
        let mut setup = self.factory.setup(&device.agent)?;
        setup.tools = setup.tools.with_device(&device.name);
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

    /// Whether `state` is the conversation the device continues.
    fn continues(&self, state: &Option<State>, device: &Device) -> bool {
        state.as_ref().is_some_and(|s| s.agent == device.agent && s.last.elapsed() <= self.idle())
    }
}

/// Calls the function of `widget` that answers `action`, with the widget's rights.
#[cfg(feature = "javascript")]
async fn run_widget(talk: &Talk, device: &str, widget: &Widget, action: &str) -> Result<(), String> {
    let (module, function) = widget.handler(action).ok_or("the widget has no such action")?;
    let call = Call {
        module: module.to_owned(),
        function: function.to_owned(),
        args: widget.args.clone(),
        context: json!({"id": widget.id, "device": device, "action": action}),
        device: Some(device.to_owned()),
        rights: widget.rights.clone(),
    };
    let host = talk.host.lock().unwrap().clone();
    let output = invoke_with(host, call).await;
    if output.starts_with("ok") {
        return Ok(());
    }
    let reason = output.split_once("stderr:\n").map_or(output.as_str(), |(_, rest)| rest).lines().next().unwrap_or_default();
    Err(format!("the action {action} of the widget {} failed: {}", widget.id, reason.chars().take(200).collect::<String>()))
}

#[cfg(not(feature = "javascript"))]
async fn run_widget(_: &Talk, _: &str, _: &Widget, _: &str) -> Result<(), String> {
    Err("this build has no scripts".into())
}

/// What scripts do on the devices: the conversation of a device keeps its widgets and says things.
#[cfg(feature = "javascript")]
impl DeviceLink for Talk {
    fn knows(&self, device: &str) -> bool {
        self.devices.lock().unwrap().get(device).is_some()
    }

    fn only(&self) -> Option<String> {
        match self.devices.lock().unwrap().list() {
            [device] => Some(device.name.clone()),
            _ => None,
        }
    }

    fn say(&self, device: &str, text: &str) -> Result<(), String> {
        self.known(device)?.hub().say(text);
        Ok(())
    }

    fn show(&self, device: &str, widget: Widget) -> Result<(), String> {
        let conversation = self.known(device)?;
        // The page refuses media on other hosts anyway; this tells the script why nothing plays.
        crate::widgets::check_media(&widget.html, &self.factory.config().talk_media_hosts())?;
        conversation.hub().show(widget)
    }

    fn hide(&self, device: &str, id: &str) -> Result<bool, String> {
        Ok(self.known(device)?.hub().hide(id))
    }

    fn widgets(&self, device: &str) -> Result<Vec<Widget>, String> {
        Ok(self.known(device)?.hub().widgets.lock().unwrap().list())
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

/// What the connection tells its relay.
enum Control {
    /// The user starts to speak or the work was cancelled: what is being said is dropped.
    Barge,
    /// The utterance ended.
    End,
    /// A delegated task finished.
    Done,
}

/// A delegated task being worked on.
struct Job {
    cancel: Arc<Notify>,
    handle: JoinHandle<()>,
}

type Jobs = Arc<Mutex<Vec<Job>>>;

/// The open live session of a connection and the task that relays between it and the device.
struct Run {
    live: Arc<Live>,
    ctl: mpsc::UnboundedSender<Control>,
    relay: JoinHandle<()>,
    jobs: Jobs,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.relay.abort();
    }
}

/// An utterance being sent to the live session.
struct Utterance {
    unpacker: Unpacker,
    resampler: Resampler,
}

/// One open connection of a device.
struct Connection {
    talk: Arc<Talk>,
    conversation: Arc<Conversation>,
    device: Device,
    token: String,
    config: LiveConfig,
    /// The rate of the audio the client sends.
    rate: u32,
    /// Opened with the first utterance.
    run: Option<Run>,
    utterance: Option<Utterance>,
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
                Some(Ok(Message::Binary(bytes))) => self.audio(&bytes),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
            }
        }
        // The work in progress stops with its listener.
        self.cancel_jobs();
        if let Some(run) = &self.run {
            run.live.close();
        }
        self.conversation.hub().set_voice(None);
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
            "widget_event" => self.widget_event(&message),
            "hello" => self.error("hello was sent already"),
            other => self.error(format!("unknown message type {other:?}")),
        }
        true
    }

    /// A touch on a button of a widget: calls the function its `on` names for the action.
    fn widget_event(&self, message: &Value) {
        let (id, action) = (message["id"].as_str().unwrap_or_default(), message["action"].as_str().unwrap_or_default());
        let Some(widget) = self.hub().widgets.lock().unwrap().get(id).cloned() else {
            return self.error("no widget with this id is shown");
        };
        if widget.handler(action).is_none() {
            return self.error(format!("the widget {id} has no action {action:?}"));
        }
        let (talk, conversation, device, action) = (self.talk.clone(), self.conversation.clone(), self.device.name.clone(), action.to_owned());
        tokio::spawn(async move {
            if let Err(error) = run_widget(&talk, &device, &widget, &action).await {
                conversation.hub().send(json!({"type": "error", "text": error}));
            }
        });
    }

    /// Whether the device may still talk (it can be deleted, or get a new token, meanwhile).
    fn allowed(&self) -> bool {
        self.talk.authenticate(&self.token).is_some_and(|d| d.name == self.device.name)
    }

    /// The live session, opened if it is not (or no longer).
    async fn open_run(&mut self) -> Result<(), String> {
        if self.run.as_ref().is_some_and(|run| !run.relay.is_finished()) {
            return Ok(());
        }
        self.run = None;
        let instructions = live::instructions(&self.device.agent, self.config.language.as_deref());
        let (session, events) = live::open(&self.config, &instructions).await?;
        let (ctl, ctl_rx) = mpsc::unbounded_channel();
        let (say, say_rx) = mpsc::unbounded_channel();
        self.hub().set_voice(Some(say));
        let (live, jobs) = (Arc::new(session), Jobs::default());
        let relay = Relay {
            ctx: Ctx { talk: self.talk.clone(), conversation: self.conversation.clone(), device: self.device.clone() },
            live: live.clone(),
            ctl: ctl.clone(),
            jobs: jobs.clone(),
            turn: Turn::default(),
            asks: 0,
            discard: false,
            waiting: None,
            delegation: None,
            seq: 0,
            last: Instant::now(),
            idle_out: false,
        };
        let relay = tokio::spawn(relay.run(events, ctl_rx, say_rx));
        self.run = Some(Run { live, ctl, relay, jobs });
        Ok(())
    }

    /// An utterance begins. It drops what the voice is saying (barge-in) and stops the agent's
    /// work, unless the agent waits for an answer to its question: this utterance is that answer.
    async fn start(&mut self) -> bool {
        if !self.allowed() {
            self.error("this device was removed or has a new token");
            return false;
        }
        if self.hub().pending_question().is_none() {
            self.cancel_jobs();
        }
        if let Err(error) = self.open_run().await {
            self.utterance = None;
            self.error(format!("live voice: {error}"));
            return true;
        }
        if let Some(run) = &self.run {
            let _ = run.ctl.send(Control::Barge);
        }
        self.utterance = Some(Utterance { unpacker: Unpacker::default(), resampler: Resampler::new(self.rate, live::RATE) });
        true
    }

    fn audio(&mut self, bytes: &[u8]) {
        let (Some(utterance), Some(run)) = (&mut self.utterance, &self.run) else {
            return;
        };
        let samples = utterance.resampler.process(&utterance.unpacker.push(bytes));
        if samples.is_empty() {
            return;
        }
        if let Err(error) = run.live.audio(&samples) {
            self.utterance = None;
            self.error(format!("live voice: {error}"));
        }
    }

    /// The utterance ended: some silence tells the model so.
    fn end(&mut self) {
        let Some(run) = self.run.as_ref().filter(|_| self.utterance.take().is_some()) else {
            self.error("no utterance was started");
            return;
        };
        let silence = vec![0; (live::RATE * SILENCE_MS / 1000) as usize];
        if let Err(error) = run.live.audio(&silence) {
            self.error(format!("live voice: {error}"));
            return;
        }
        let _ = run.ctl.send(Control::End);
    }

    fn cancel(&mut self) {
        self.utterance = None;
        self.cancel_jobs();
        if let Some(run) = &self.run {
            let _ = run.ctl.send(Control::Barge);
        }
    }

    fn cancel_jobs(&mut self) {
        if let Some(run) = &self.run {
            for job in run.jobs.lock().unwrap().drain(..) {
                job.cancel.notify_one();
            }
        }
    }
}

/// What a connection's tasks need.
#[derive(Clone)]
struct Ctx {
    talk: Arc<Talk>,
    conversation: Arc<Conversation>,
    device: Device,
}

/// What happened in the turn that is going on.
#[derive(Default)]
struct Turn {
    /// What the user said, and what the voice said.
    heard: String,
    said: String,
    /// The user's words were reported (when the voice began to answer).
    flushed: bool,
    /// Anything happened.
    active: bool,
    audio_open: bool,
}

/// Turns the events of the live session into what the device gets, and starts the agent's
/// work when the voice delegates a task.
struct Relay {
    ctx: Ctx,
    live: Arc<Live>,
    ctl: mpsc::UnboundedSender<Control>,
    jobs: Jobs,
    turn: Turn,
    /// Delegated tasks that have not finished.
    asks: usize,
    /// Audio and words of an answer the user interrupted are dropped until they speak.
    discard: bool,
    /// When the utterance ended and nothing happened yet.
    waiting: Option<Instant>,
    /// The latest delegation, for what the voice should say about it.
    delegation: Option<String>,
    /// Counts the audio segments of the device.
    seq: u64,
    /// When something was last heard or said (the voice streams silence all the time).
    last: Instant,
    /// The session was idle for too long and is being closed.
    idle_out: bool,
}

impl Relay {
    fn hub(&self) -> &Hub {
        self.ctx.conversation.hub()
    }

    async fn run(
        mut self,
        mut events: mpsc::UnboundedReceiver<LiveEvent>,
        mut ctl: mpsc::UnboundedReceiver<Control>,
        mut say: mpsc::UnboundedReceiver<String>,
    ) {
        loop {
            let wait = self.timeout();
            tokio::select! {
                event = events.recv() => match event {
                    Some(event) => self.event(event),
                    None => break,
                },
                Some(control) = ctl.recv() => self.control(control),
                Some(text) = say.recv() => {
                    let _ = self.live.say(self.delegation.as_deref(), &text);
                }
                _ = tokio::time::sleep(wait.unwrap_or(Duration::from_secs(3600))), if wait.is_some() => self.timed_out(),
            }
            if self.idle_out {
                break;
            }
        }
        self.settle(false);
    }

    /// How long until the turn is over, if it can be.
    fn timeout(&self) -> Option<Duration> {
        if self.turn.active {
            return (self.asks == 0).then(|| SETTLE.saturating_sub(self.last.elapsed()));
        }
        match self.waiting {
            Some(at) => Some(NO_REPLY.saturating_sub(at.elapsed())),
            None if self.asks == 0 => Some(LIVE_IDLE.saturating_sub(self.last.elapsed())),
            None => None,
        }
    }

    fn control(&mut self, control: Control) {
        self.last = Instant::now();
        match control {
            Control::Barge => {
                // The voice is told to stop; what it already generated is dropped here.
                if self.turn.audio_open {
                    let _ = self.live.instruct("The user interrupted you. Stop speaking now and listen to the user.");
                }
                self.discard = true;
                self.settle(false);
            }
            Control::End => self.waiting = Some(Instant::now()),
            Control::Done => self.asks = self.asks.saturating_sub(1),
        }
    }

    fn timed_out(&mut self) {
        if self.turn.active {
            return self.settle(true);
        }
        if self.waiting.is_none() {
            // Nothing for a long time: the next utterance opens a new session.
            self.idle_out = true;
            self.hub().set_voice(None);
            self.live.close();
            return;
        }
        // An utterance that nothing reacted to.
        self.waiting = None;
        self.hub().send(json!({"type": "transcript", "text": "", "final": true}));
        self.hub().send(json!({"type": "done"}));
    }

    fn event(&mut self, event: LiveEvent) {
        match event {
            LiveEvent::Heard(delta) => {
                // New words after the voice answered: that turn is over.
                if self.turn.flushed {
                    self.settle(true);
                }
                self.discard = false;
                self.begin_turn();
                self.turn.heard.push_str(&delta);
                self.hub().send(json!({"type": "transcript", "text": self.turn.heard, "final": false}));
            }
            LiveEvent::Said(delta) if !self.discard => {
                self.responded();
                self.turn.said.push_str(&delta);
                self.hub().send(json!({"type": "text", "text": delta}));
            }
            // Silence is what the voice streams between its words: it goes on while the voice
            // speaks, but is neither a reason to start a turn nor to keep one open.
            LiveEvent::Audio(samples) if !self.discard && !self.turn.audio_open && is_silence(&samples) => {}
            LiveEvent::Audio(samples) if !self.discard => {
                if !is_silence(&samples) {
                    self.responded();
                }
                if !self.turn.audio_open {
                    self.turn.audio_open = true;
                    self.seq += 1;
                    self.hub().send(json!({"type": "audio_start", "seq": self.seq}));
                }
                self.hub().send_out(Out::Audio(samples_to_le(&samples)));
            }
            LiveEvent::Said(_) | LiveEvent::Audio(_) => {}
            LiveEvent::Ask { call_id, task, delegation } => {
                self.responded();
                self.asks += 1;
                if delegation.is_some() {
                    self.delegation = delegation;
                }
                let cancel = Arc::new(Notify::new());
                let handle = tokio::spawn(delegate(self.ctx.clone(), self.live.clone(), self.ctl.clone(), call_id, task, cancel.clone()));
                let mut jobs = self.jobs.lock().unwrap();
                jobs.retain(|job| !job.handle.is_finished());
                jobs.push(Job { cancel, handle });
            }
            LiveEvent::Error(error) => self.hub().send(json!({"type": "error", "text": format!("live voice: {error}")})),
            LiveEvent::Closed(reason) => {
                self.settle(true);
                if reason != "close_requested" {
                    self.hub().send(json!({"type": "error", "text": format!("the live session ended: {reason}")}));
                    self.hub().send(json!({"type": "done"}));
                }
            }
        }
    }

    fn begin_turn(&mut self) {
        self.last = Instant::now();
        self.waiting = None;
        self.turn.active = true;
    }

    /// The voice reacts: what the user said is final now.
    fn responded(&mut self) {
        self.begin_turn();
        self.flush_user();
    }

    /// Reports what the user said, makes sure the conversation is there to record it in, and
    /// takes it as the answer to the agent's question if one waits.
    fn flush_user(&mut self) {
        let text = self.turn.heard.trim().to_owned();
        if self.turn.flushed || text.is_empty() {
            return;
        }
        self.turn.flushed = true;
        let hub = self.hub();
        hub.send(json!({"type": "transcript", "text": text, "final": true}));
        {
            // A task that works holds the state, and its conversation is the current one.
            let Ok(mut state) = self.ctx.conversation.state.try_lock() else {
                return self.record_user(&text);
            };
            if !self.ctx.talk.continues(&state, &self.ctx.device) {
                match self.ctx.talk.begin(&self.ctx.conversation, &self.ctx.device) {
                    Ok(begun) => *state = Some(begun),
                    Err(error) => hub.send(json!({"type": "error", "text": error})),
                }
            }
        }
        self.record_user(&text);
    }

    fn record_user(&self, text: &str) {
        let hub = self.hub();
        hub.record(&json!({"type": "user", "text": text}));
        if let Some(id) = hub.pending_question() {
            hub.answer_question(&id, text);
        }
    }

    /// Ends the turn: what was said is recorded, the audio is closed and `done` is sent.
    fn settle(&mut self, done: bool) {
        if !self.turn.active {
            return;
        }
        self.flush_user();
        let turn = std::mem::take(&mut self.turn);
        let hub = self.hub();
        if turn.audio_open {
            hub.send(json!({"type": "audio_end", "seq": self.seq}));
        }
        if !turn.said.trim().is_empty() {
            hub.record(&json!({"type": "text", "text": turn.said}));
        }
        if let Ok(state) = self.ctx.conversation.state.try_lock()
            && let Some(state) = state.as_ref()
        {
            save(&self.ctx.talk, state, hub);
        }
        if done {
            hub.send(json!({"type": "done"}));
        }
    }
}

/// Whether `samples` are the digital silence the voice streams when it has nothing to say.
fn is_silence(samples: &[i16]) -> bool {
    samples.iter().all(|s| s.unsigned_abs() <= 2)
}

/// Gives a task of the voice to the agent and returns its answer to the voice.
async fn delegate(ctx: Ctx, live: Arc<Live>, ctl: mpsc::UnboundedSender<Control>, call_id: String, task: String, cancel: Arc<Notify>) {
    let output = match run_task(&ctx, task, &cancel).await {
        Some(Ok(answer)) if answer.trim().is_empty() => "Done.".to_owned(),
        Some(Ok(answer)) => answer,
        Some(Err(error)) => format!("The assistant failed: {error}"),
        None => "The user stopped this task.".to_owned(),
    };
    let _ = live.result(&call_id, &output);
    let _ = ctl.send(Control::Done);
}

/// Runs `task` as the next prompt of the device's conversation; its answer. `None` if it was cancelled.
async fn run_task(ctx: &Ctx, task: String, cancel: &Notify) -> Option<Result<String, String>> {
    let (talk, hub) = (&ctx.talk, ctx.conversation.hub());
    if task.is_empty() {
        return Some(Err("the task was empty".into()));
    }
    let mut guard = tokio::select! {
        guard = ctx.conversation.state.lock() => guard,
        _ = cancel.notified() => return None,
    };
    if !talk.continues(&guard, &ctx.device) {
        match talk.begin(&ctx.conversation, &ctx.device) {
            Ok(state) => *guard = Some(state),
            Err(error) => {
                hub.send(json!({"type": "error", "text": error}));
                return Some(Err(error));
            }
        }
    }
    let state = guard.as_mut()?;
    let waiting = || hub.send(json!({"type": "note", "text": "waiting for a free slot: other conversations are working"}));
    let slot = tokio::select! {
        slot = talk.manager.slot(waiting) => slot,
        _ = cancel.notified() => None,
    };
    let Some(slot) = slot else {
        state.session.commit_stopped();
        stopped(talk, state, hub);
        return None;
    };

    hub.set_collect(Some(String::new()));
    let prompt = async {
        let result = state.session.prompt(format!("{}{task}", talk.time_note())).await;
        drop(slot);
        result
    };
    let result = tokio::select! {
        result = prompt => Some(result),
        _ = cancel.notified() => None,
    };
    let answer = hub.set_collect(None).unwrap_or_default();
    match result {
        Some(result) => {
            state.last = Instant::now();
            if let Err(error) = &result {
                hub.push(json!({"type": "error", "text": error}));
            }
            save(talk, state, hub);
            Some(result.map(|()| answer))
        }
        None => {
            state.session.commit_stopped();
            hub.cancel_pending();
            stopped(talk, state, hub);
            None
        }
    }
}

/// The work was cancelled: the history keeps what was done, the session is saved.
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
    use crate::voice::Fixed;
    use crate::voice::live::mock::{self, Script};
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

    /// A talk endpoint on a mini server with a scripted live voice, one device `kitchen` with its token.
    struct Rig {
        talk: Arc<Talk>,
        addr: SocketAddr,
        script: Arc<Script>,
        token: String,
        store: Store,
        manager: Arc<Manager>,
        model: MockCompletionModel,
    }

    async fn rig(turns: Vec<Vec<MockStreamEvent>>, slots: usize) -> Rig {
        rig_with(turns, slots, "{}").await
    }

    /// A rig whose `settings.json` is `settings`.
    async fn rig_with(turns: Vec<Vec<MockStreamEvent>>, slots: usize, settings: &str) -> Rig {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("agent_talk_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.json"), settings).unwrap();
        let model = MockCompletionModel::from_stream_turns(turns);
        let config = Config::load_from(&dir.join("settings.json")).unwrap();
        let factory = Factory::for_test(config, model.clone().into(), dir.clone());
        let store = Store::new(dir.join("sessions"));
        let manager = Manager::new(factory.clone(), store.clone(), slots);
        let script = Arc::new(Script::default());
        let live = Arc::new(Fixed(mock::config(mock::serve(script.clone()).await)));
        let talk = Talk::new(
            Devices::load(dir.join("devices.json")).unwrap(),
            factory,
            store.clone(),
            manager.clone(),
            live,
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
        Rig { talk, addr, script, token, store, manager, model }
    }

    /// The voice hears `heard` in the utterance whose first audio is the `n`-th the server gets
    /// (an utterance of one frame is two: the frame and the silence after it), and delegates `task`.
    fn hears(rig: &Rig, n: usize, heard: &[&str], task: Option<&str>) {
        let mut events: Vec<Value> = heard.iter().map(|d| json!({"type": "session.input_transcript.delta", "delta": d})).collect();
        events.extend(task.map(|task| mock::ask_event(&format!("c{n}"), task)));
        rig.script.on_audio.lock().unwrap().push((n, events));
    }

    /// What the voice says when the agent's answer arrives.
    fn answers(rig: &Rig, events: Vec<Value>) {
        *rig.script.on_result.lock().unwrap() = events;
    }

    fn says(text: &str) -> Value {
        json!({"type": "session.output_transcript.delta", "delta": text})
    }

    /// What the server got from the voice session.
    fn received(rig: &Rig, kind: &str) -> Vec<Value> {
        rig.script.received.lock().unwrap().iter().filter(|e| e["type"] == kind).cloned().collect()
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

    /// An utterance of one frame of 800 samples.
    async fn speak(ws: &mut Ws) {
        send(ws, json!({"type": "start"})).await;
        ws.send(Wire::Binary(crate::voice::audio::samples_to_le(&[7; 800]).into())).await.unwrap();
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
    async fn the_voice_delegates_an_utterance_to_the_agent_and_says_its_answer() {
        let rig = rig(vec![say("Es ist sonnig.")], 4).await;
        hears(&rig, 1, &["Wie wird ", "das Wetter?"], Some("Wie wird das Wetter?"));
        // The voice streams silence all the time: before its words it starts nothing, after them it ends nothing late.
        let silence = || mock::audio_event(&[0; 100]);
        answers(&rig, vec![silence(), says("Es ist "), says("sonnig."), mock::audio_event(&[7; 100]), silence(), mock::audio_event(&[8; 100]), silence()]);
        let (mut ws, ready) = connect(&rig).await;
        assert!(ready["now"].as_u64().is_some_and(|now| now > 1_700_000_000_000), "{ready}");
        let ready = json!({"type": "ready", "agent": ready["agent"], "device": ready["device"], "tts_sample_rate": ready["tts_sample_rate"]});
        assert_eq!(ready, json!({"type": "ready", "agent": "default", "device": "kitchen", "tts_sample_rate": 24000}));
        speak(&mut ws).await;
        let got = until(&mut ws, is("done")).await;

        // The order: what was heard, what the voice says, its audio, then done.
        let (transcript, text, start, end, done) =
            (position(&got, "transcript"), position(&got, "text"), position(&got, "audio_start"), position(&got, "audio_end"), position(&got, "done"));
        assert!(transcript < text && text < start && start < end && end < done, "{got:?}");
        assert_eq!(done, got.len() - 1);
        let transcripts: Vec<String> = json_of(&got, "transcript").iter().map(|t| format!("{} {}", t["text"].as_str().unwrap(), t["final"])).collect();
        assert_eq!(transcripts, ["Wie wird  false", "Wie wird das Wetter? false", "Wie wird das Wetter? true"]);
        let said: String = json_of(&got, "text").iter().map(|t| t["text"].as_str().unwrap().to_owned()).collect();
        assert_eq!(said, "Es ist sonnig.");
        let audio: Vec<String> = got[start..=end]
            .iter()
            .map(|g| match g {
                Got::Json(v) => format!("{} {}", v["type"].as_str().unwrap(), v["seq"]),
                Got::Audio(bytes) => format!("pcm {}", crate::voice::audio::samples_from_le(bytes)[0]),
            })
            .collect();
        assert_eq!(audio, ["audio_start 1", "pcm 7", "pcm 0", "pcm 8", "pcm 0", "audio_end 1"]);

        // The voice got the audio at 24 kHz, then silence to end the utterance, and the agent's answer.
        let appended = received(&rig, "session.input_audio.append");
        let decode = |event: &Value| {
            use base64::Engine;
            crate::voice::audio::samples_from_le(&base64::engine::general_purpose::STANDARD.decode(event["audio"].as_str().unwrap()).unwrap())
        };
        assert_eq!(appended.len(), 2);
        assert!((1198..=1200).contains(&decode(&appended[0]).len()) && decode(&appended[0]).iter().all(|s| *s == 7));
        assert!(decode(&appended[1]).len() == 21_600 && decode(&appended[1]).iter().all(|s| *s == 0));
        let output = &received(&rig, "response.item.create")[0]["item"];
        assert_eq!((output["call_id"].as_str(), output["output"].as_str()), (Some("c1"), Some("Es ist sonnig.")));
        // The agent knows its answer is relayed by a voice, and got the task.
        let request = format!("{:?}", rig.model.requests()[0]);
        assert!(request.contains("relayed") && request.contains("Wie wird das Wetter?"), "{request}");
        // The conversation is a session titled after the device, with what was heard and said.
        let sessions = rig.store.list();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0]["title"], "talk: kitchen");
        let saved = rig.store.load(sessions[0]["id"].as_str().unwrap()).unwrap();
        assert_eq!(saved.history.len(), 2);
        assert_eq!(saved.choices.agent, "default");
        let kinds: Vec<&str> = saved.log.iter().filter_map(|e| e["type"].as_str()).collect();
        assert_eq!(kinds, ["title", "user", "text"]);
        assert_eq!(saved.log[1]["text"], "Wie wird das Wetter?");
        assert_eq!(saved.log[2]["text"], "Es ist sonnig.");
    }

    /// The model can not know the time: every task the voice hands over carries it, in the configured zone.
    #[cfg(feature = "javascript")]
    #[tokio::test]
    async fn a_task_carries_the_local_time_and_the_conversation_is_the_devices() {
        use crate::schedules::Schedules;
        let rig = rig(vec![say("Es ist sonnig.")], 4).await;
        let zone = jiff::tz::TimeZone::get("Europe/Berlin").unwrap();
        let schedules = Schedules::load(std::env::temp_dir().join(format!("agent_talk_time_{}", std::process::id())), zone.clone()).unwrap();
        rig.talk.set_host(Arc::new(Host { schedules, devices: rig.talk.clone() }), zone);
        hears(&rig, 1, &["Wie spät ist es?"], Some("Wie spät ist es?"));
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        until(&mut ws, is("done")).await;
        let request = format!("{:?}", rig.model.requests()[0]);
        assert!(request.contains("[Local time now: ") && request.contains("(Europe/Berlin)]"), "{request}");
        assert!(request.contains("Wie spät ist es?"), "{request}");
    }

    #[tokio::test]
    async fn the_live_session_is_configured_for_the_device() {
        let rig = rig(vec![], 4).await;
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        until(&mut ws, is("done")).await;
        let start = &received(&rig, "session.start")[0]["session"];
        assert_eq!(start["model"], "gpt-live-1.1");
        assert!(start["instructions"].as_str().unwrap().contains("ask_agent"));
        assert_eq!(rig.script.auth.lock().unwrap()[0].as_deref(), Some("Bearer sk-test"));
        // It is one session for all utterances, closed with the connection.
        speak(&mut ws).await;
        until(&mut ws, is("done")).await;
        assert_eq!(rig.script.auth.lock().unwrap().len(), 1);
        drop(ws);
        wait_until("the session is closed", || !received(&rig, "session.close").is_empty()).await;
    }

    #[cfg(feature = "javascript")]
    fn widget(id: &str) -> Widget {
        Widget {
            id: id.into(),
            html: "<p>x</p>".into(),
            alarm: true,
            module: None,
            on: Default::default(),
            args: json!({}),
            rights: Default::default(),
        }
    }

    /// Widgets of scripts are sent at once, stay across a reconnect and are removed again; a
    /// `say` without a live session is shown as a note.
    #[cfg(feature = "javascript")]
    #[tokio::test]
    async fn widgets_are_shown_resent_after_a_reconnect_and_removed() {
        let rig = rig(vec![], 4).await;
        let (mut ws, _) = connect(&rig).await;
        rig.talk.show("kitchen", widget("w1")).unwrap();
        let Got::Json(shown) = get_next(&mut ws).await.unwrap() else { panic!() };
        assert_eq!((shown["type"].as_str(), shown["id"].as_str(), shown["alarm"].as_bool()), (Some("widget"), Some("w1"), Some(true)));
        assert!(shown["now"].as_u64().is_some());
        rig.talk.say("kitchen", "Die Nudeln sind fertig").unwrap();
        let Got::Json(note) = get_next(&mut ws).await.unwrap() else { panic!() };
        assert_eq!((note["type"].as_str(), note["text"].as_str()), (Some("note"), Some("Die Nudeln sind fertig")));
        // Showing it again replaces it, not adds it.
        rig.talk.show("kitchen", Widget { html: "<p>y</p>".into(), ..widget("w1") }).unwrap();
        assert_eq!(rig.talk.widgets("kitchen").unwrap().len(), 1);
        drop(ws);

        // A device that connects later gets the widget right after `ready`.
        let (mut again, ready) = connect(&rig).await;
        assert_eq!(ready["type"], "ready");
        let Got::Json(resent) = get_next(&mut again).await.unwrap() else { panic!() };
        assert_eq!((resent["type"].as_str(), resent["html"].as_str()), (Some("widget"), Some("<p>y</p>")));
        assert_eq!(rig.talk.hide("kitchen", "w1"), Ok(true));
        let Got::Json(gone) = get_next(&mut again).await.unwrap() else { panic!() };
        assert_eq!(gone, json!({"type": "widget_remove", "id": "w1"}));
        assert_eq!(rig.talk.hide("kitchen", "w1"), Ok(false));
        assert!(rig.talk.show("attic", widget("w2")).unwrap_err().contains("unknown device"));
    }

    /// `ready` tells the page which media hosts it may play from, and `device.show` refuses other hosts.
    #[cfg(feature = "javascript")]
    #[tokio::test]
    async fn media_hosts_go_to_the_page_and_limit_what_widgets_may_show() {
        let media = |src: &str| Widget { html: format!("<video data-src=\"{src}\" data-on-ended=\"close\"></video>"), ..widget("v") };
        let none = rig(vec![], 4).await;
        let (_ws, ready) = connect(&none).await;
        assert_eq!(ready["media_hosts"], json!([]));
        let err = none.talk.show("kitchen", media("https://cdn.example/a.mp4")).unwrap_err();
        assert!(err.contains("talk.media_hosts") && err.contains("cdn.example"), "{err}");
        assert!(none.talk.show("kitchen", widget("plain")).is_ok());
        assert_eq!(none.talk.widgets("kitchen").unwrap().len(), 1);

        let rig = rig_with(vec![], 4, r#"{"talk": {"media_hosts": ["CDN.example"]}}"#).await;
        let (_ws, ready) = connect(&rig).await;
        assert_eq!(ready["media_hosts"], json!(["cdn.example"]));
        assert!(rig.talk.show("kitchen", media("https://cdn.example/a.mp4")).is_ok());
        assert!(rig.talk.show("kitchen", media("http://cdn.example/a.mp4")).is_err());
        assert!(rig.talk.show("kitchen", media("https://evil.example/a.mp4")).is_err());
        assert_eq!(rig.talk.widgets("kitchen").unwrap().len(), 1);
    }

    /// A touch on a widget calls the function its `on` names, with the widget's rights and context.
    #[cfg(feature = "javascript")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_widget_event_calls_the_function_of_the_widget() {
        use crate::schedules::Schedules;
        let name = format!("talktest-widget-{}", std::process::id());
        let skill = std::env::current_dir().unwrap().join(crate::tools::skills::DIR).join(&name);
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("w.js"),
            "export function stop(args, ctx) { device.hide(ctx.id); device.say(args.word + ' ' + ctx.action + ' ' + ctx.device); }\n\
             export function boom() { throw new Error('kaputt'); }\n",
        )
        .unwrap();
        let rig = rig(vec![], 4).await;
        let zone = jiff::tz::TimeZone::get("Europe/Berlin").unwrap();
        let schedules = Schedules::load(std::env::temp_dir().join(format!("agent_talk_sched_{}", std::process::id())), zone.clone()).unwrap();
        rig.talk.set_host(Arc::new(Host { schedules, devices: rig.talk.clone() }), zone);
        let (mut ws, _) = connect(&rig).await;
        let module = format!("skill:{name}/w.js");
        let on = [("stop", "stop"), ("boom", "boom")].map(|(a, f)| (a.to_owned(), f.to_owned())).into();
        rig.talk.show("kitchen", Widget { module: Some(module), on, args: json!({"word": "ok"}), ..widget("w1") }).unwrap();
        until(&mut ws, is("widget")).await;

        send(&mut ws, json!({"type": "widget_event", "id": "nope", "action": "stop"})).await;
        let Got::Json(error) = get_next(&mut ws).await.unwrap() else { panic!() };
        assert!(error["text"].as_str().unwrap().contains("no widget"), "{error}");
        send(&mut ws, json!({"type": "widget_event", "id": "w1", "action": "other"})).await;
        let Got::Json(error) = get_next(&mut ws).await.unwrap() else { panic!() };
        assert!(error["text"].as_str().unwrap().contains("no action"), "{error}");

        send(&mut ws, json!({"type": "widget_event", "id": "w1", "action": "boom"})).await;
        let Got::Json(error) = get_next(&mut ws).await.unwrap() else { panic!() };
        assert!(error["text"].as_str().unwrap().contains("kaputt"), "{error}");

        send(&mut ws, json!({"type": "widget_event", "id": "w1", "action": "stop"})).await;
        let got = until(&mut ws, is("note")).await;
        assert!(got.iter().any(|g| g.kind() == "widget_remove"), "{got:?}");
        let Some(Got::Json(note)) = got.last() else { panic!() };
        assert_eq!(note["text"], "ok stop kitchen");
        let _ = std::fs::remove_dir_all(skill);
    }

    #[tokio::test]
    async fn an_idle_live_session_is_closed_and_the_next_utterance_opens_a_new_one() {
        let rig = rig(vec![], 4).await;
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        until(&mut ws, is("done")).await;
        assert_eq!(rig.script.auth.lock().unwrap().len(), 1);
        wait_until("the idle session is closed", || !received(&rig, "session.close").is_empty()).await;
        speak(&mut ws).await;
        until(&mut ws, is("done")).await;
        assert_eq!(rig.script.auth.lock().unwrap().len(), 2, "a new session was opened");
        assert_eq!(received(&rig, "session.start").len(), 2);
    }

    #[tokio::test]
    async fn a_conversation_continues_until_it_has_been_idle_too_long() {
        let rig = rig(vec![say("Eins."), say("Zwei."), say("Drei.")], 4).await;
        for n in [1, 3] {
            hears(&rig, n, &["a"], Some("a"));
        }
        let (mut ws, _) = connect(&rig).await;
        for _ in 0..2 {
            speak(&mut ws).await;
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
        speak(&mut ws).await;
        until(&mut ws, is("done")).await;
        assert_eq!(rig.store.list().len(), 2);
        assert!(!format!("{:?}", rig.model.requests()[2].chat_history).contains("Eins."));
    }

    #[tokio::test]
    async fn a_conversation_survives_a_reconnect_within_the_idle_time() {
        let rig = rig(vec![say("Eins."), say("Zwei.")], 4).await;
        hears(&rig, 1, &["a"], Some("a"));
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        until(&mut ws, is("done")).await;
        drop(ws);
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        until(&mut ws, is("done")).await;
        assert_eq!(rig.store.list().len(), 1);
        assert!(format!("{:?}", rig.model.requests()[1].chat_history).contains("Eins."));
    }

    #[tokio::test]
    async fn cancel_stops_the_agent_and_tells_the_voice() {
        // The agent waits for the user's reply to its question, so it is still working.
        let args = json!({"question": "Welche Farbe?"});
        let turns = vec![turn(vec![MockStreamEvent::tool_call("t1", "ask_user", args)]), say("Danach.")];
        let rig = rig(turns, 4).await;
        hears(&rig, 1, &["Frag mich was"], Some("Frag den Nutzer"));
        hears(&rig, 3, &["Neu"], Some("Etwas Neues"));
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        until(&mut ws, is("question")).await;
        send(&mut ws, json!({"type": "cancel"})).await;
        let got = until(&mut ws, |g| matches!(g, Got::Json(v) if v["type"] == "note")).await;
        // The question is withdrawn and the work is stopped; nothing says `done` for it.
        assert!(json_of(&got, "question").iter().any(|q| q["status"] == "cancelled"), "{got:?}");
        assert!(matches!(&got[got.len() - 1], Got::Json(v) if v["text"] == "stopped"));
        wait_until("the voice is told", || {
            received(&rig, "response.item.create").iter().any(|e| e["item"]["output"] == "The user stopped this task.")
        })
        .await;
        // The history keeps the task with a digest, and the next utterance is a new task.
        speak(&mut ws).await;
        let got = until(&mut ws, is("done")).await;
        assert!(json_of(&got, "done").len() == 1 && json_of(&got, "transcript").iter().any(|t| t["text"] == "Neu"), "{got:?}");
        let history = format!("{:?}", rig.model.requests()[1].chat_history);
        assert!(history.contains("stopped by the user") && history.contains("Frag den Nutzer"), "{history}");
        let id = rig.store.list()[0]["id"].as_str().unwrap().to_owned();
        assert_eq!(rig.store.list().len(), 1);
        assert!(rig.store.load(&id).unwrap().log.iter().any(|e| e["type"] == "note" && e["text"] == "stopped"));
    }

    #[tokio::test]
    async fn interrupting_the_voice_tells_it_to_stop() {
        let rig = rig(vec![say("Antwort.")], 4).await;
        hears(&rig, 1, &["Frage"], Some("Frage"));
        answers(&rig, vec![says("Eine lange Antwort."), mock::audio_event(&[7; 100])]);
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        until(&mut ws, is("audio_start")).await;
        send(&mut ws, json!({"type": "cancel"})).await;
        let got = until(&mut ws, is("audio_end")).await;
        assert_eq!(got.last().unwrap().kind(), "audio_end");
        wait_until("the voice is told", || !received(&rig, "session.instructions.append").is_empty()).await;
        assert!(received(&rig, "session.instructions.append")[0]["content"].as_str().unwrap().contains("Stop speaking"));
    }

    #[tokio::test]
    async fn speaking_while_the_agent_works_is_a_barge_in() {
        // The first task waits for an approval; the user speaks again instead.
        let args = json!({"command": "echo never"});
        let turns = vec![turn(vec![MockStreamEvent::tool_call("t1", "execute", args)]), say("Neue Antwort.")];
        let rig = rig(turns, 4).await;
        hears(&rig, 1, &["Erste Frage"], Some("Erstes"));
        hears(&rig, 3, &["Zweite Frage"], Some("Zweites"));
        answers(&rig, vec![says("Okay.")]);
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        until(&mut ws, is("approval")).await;
        // No cancel message: a new utterance stops the old work by itself.
        speak(&mut ws).await;
        let got = until(&mut ws, is("done")).await;
        assert!(json_of(&got, "note").iter().any(|n| n["text"] == "stopped"), "{got:?}");
        assert!(json_of(&got, "approval").iter().any(|a| a["status"] == "cancelled"), "{got:?}");
        assert!(json_of(&got, "transcript").iter().any(|t| t["text"] == "Zweite Frage" && t["final"] == true), "{got:?}");
        assert_eq!(rig.store.list().len(), 1);
        let history = format!("{:?}", rig.model.requests()[1].chat_history);
        assert!(history.contains("Erstes") && history.contains("stopped by the user"), "{history}");
    }

    #[tokio::test]
    async fn a_question_is_put_to_the_voice_and_the_next_utterance_answers_it() {
        let args = json!({"question": "Welche Farbe?", "options": ["rot", "blau"]});
        let turns = vec![turn(vec![MockStreamEvent::tool_call("t1", "ask_user", args)]), say("Blau ist schön.")];
        let rig = rig(turns, 4).await;
        hears(&rig, 1, &["Mal etwas"], Some("Mal etwas"));
        rig.script.on_audio.lock().unwrap().push((3, vec![json!({"type": "session.input_transcript.delta", "delta": "blau"}), says("Alles klar.")]));
        answers(&rig, vec![says("Fertig.")]);
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        let got = until(&mut ws, is("question")).await;
        let question = &json_of(&got, "question")[0];
        assert_eq!(question["text"], "Welche Farbe?");
        assert_eq!(question["options"], json!(["rot", "blau"]));
        // The voice is asked to put it to the user, as part of the delegation.
        wait_until("the voice is asked", || !received(&rig, "session.commentary.append").is_empty()).await;
        let ask = &received(&rig, "session.commentary.append")[0];
        assert!(ask["content"].as_str().unwrap().contains("Welche Farbe?") && ask["delegation_id"] == "del_1", "{ask}");
        // What is heard next answers the question, and the work goes on.
        speak(&mut ws).await;
        let got = until(&mut ws, is("done")).await;
        assert!(json_of(&got, "transcript").iter().any(|t| t["text"] == "blau" && t["final"] == true), "{got:?}");
        assert_eq!(got.iter().filter(|g| g.kind() == "done").count(), 1);
        assert!(format!("{:?}", rig.model.requests()[1].chat_history).contains("The user answered: blau"));
        assert_eq!(rig.store.list().len(), 1, "the answer was no new task");
    }

    #[tokio::test]
    async fn a_question_can_also_be_answered_with_a_text_message() {
        let args = json!({"question": "Welche Farbe?"});
        let turns = vec![turn(vec![MockStreamEvent::tool_call("t1", "ask_user", args)]), say("Gelb also.")];
        let rig = rig(turns, 4).await;
        hears(&rig, 1, &["Erste Frage"], Some("Frage"));
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        let asked = until(&mut ws, is("question")).await;
        let id = json_of(&asked, "question")[0]["id"].as_str().unwrap().to_owned();
        send(&mut ws, json!({"type": "answer", "id": id, "text": "gelb"})).await;
        until(&mut ws, is("done")).await;
        assert!(format!("{:?}", rig.model.requests()[1].chat_history).contains("The user answered: gelb"));
        let output = received(&rig, "response.item.create")[0]["item"]["output"].as_str().unwrap().to_owned();
        assert_eq!(output, "Gelb also.");
    }

    #[tokio::test]
    async fn an_approval_waits_for_a_touch_and_a_wrong_id_is_an_error() {
        let args = json!({"command": "echo spoken-approved"});
        let turns = vec![turn(vec![MockStreamEvent::tool_call("t1", "execute", args)]), say("Erledigt.")];
        let rig = rig(turns, 4).await;
        hears(&rig, 1, &["Mach was"], Some("Mach was"));
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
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
        let rig = rig(turns, 4).await;
        hears(&rig, 1, &["Mach was"], Some("Mach was"));
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        until(&mut ws, is("approval")).await;
        send(&mut ws, json!({"type": "approve", "id": "t1", "allow": false})).await;
        let got = until(&mut ws, is("done")).await;
        assert!(json_of(&got, "tool").iter().any(|t| t["status"] == "denied"), "{got:?}");
        assert!(!format!("{got:?}").contains("never-printed\\n"));
    }

    #[tokio::test]
    async fn small_talk_never_reaches_the_agent() {
        let rig = rig(vec![], 4).await;
        hears(&rig, 1, &["Hallo"], None);
        rig.script.on_audio.lock().unwrap()[0].1.push(says("Hallo! Wie kann ich helfen?"));
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        let got = until(&mut ws, is("done")).await;
        assert_eq!(json_of(&got, "text")[0]["text"], "Hallo! Wie kann ich helfen?");
        assert!(json_of(&got, "transcript").iter().any(|t| t["text"] == "Hallo" && t["final"] == true));
        assert!(rig.model.requests().is_empty());
        // The talk is a session all the same: what was heard and said.
        let saved = rig.store.load(rig.store.list()[0]["id"].as_str().unwrap()).unwrap();
        let kinds: Vec<&str> = saved.log.iter().filter_map(|e| e["type"].as_str()).collect();
        assert_eq!(kinds, ["title", "user", "text"]);
    }

    #[tokio::test]
    async fn silence_is_answered_with_an_empty_transcript_and_done() {
        let rig = rig(vec![], 4).await;
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        let got = until(&mut ws, is("done")).await;
        assert_eq!(json_of(&got, "transcript"), [json!({"type": "transcript", "text": "", "final": true})]);
        assert!(rig.model.requests().is_empty() && rig.store.list().is_empty());
    }

    #[tokio::test]
    async fn the_agent_waits_for_a_free_slot_like_every_conversation() {
        let rig = rig(vec![say("Hallo.")], 1).await;
        hears(&rig, 1, &["x"], Some("x"));
        let slot = rig.manager.slot(|| panic!("a slot is free")).await.unwrap();
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        let got = until(&mut ws, is("note")).await;
        assert!(json_of(&got, "note")[0]["text"].as_str().unwrap().contains("waiting for a free slot"));
        assert!(rig.model.requests().is_empty());
        drop(slot);
        until(&mut ws, is("done")).await;
        assert_eq!(rig.model.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_failed_agent_is_reported_to_the_device_and_to_the_voice() {
        // The model has no turn to give: the agent's run fails.
        let rig = rig(vec![], 4).await;
        hears(&rig, 1, &["x"], Some("x"));
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        let got = until(&mut ws, is("done")).await;
        assert!(!json_of(&got, "error").is_empty(), "{got:?}");
        wait_until("the voice is told", || {
            received(&rig, "response.item.create").iter().any(|e| e["item"]["output"].as_str().is_some_and(|o| o.starts_with("The assistant failed")))
        })
        .await;
    }

    #[tokio::test]
    async fn a_live_session_that_cannot_start_is_an_error_on_the_screen() {
        let rig = rig(vec![], 4).await;
        *rig.script.reject.lock().unwrap() = Some("Incorrect API key".into());
        let (mut ws, _) = connect(&rig).await;
        speak(&mut ws).await;
        let got = until(&mut ws, is("error")).await;
        let text = json_of(&got, "error")[0]["text"].as_str().unwrap().to_owned();
        assert!(text.contains("live voice") && text.contains("Incorrect API key"), "{text}");
    }

    #[tokio::test]
    async fn a_connection_must_say_hello_with_a_device_token_first() {
        let rig = rig(vec![], 4).await;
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
        let rig = rig(vec![say("Hallo.")], 4).await;
        hears(&rig, 1, &["x"], Some("x"));
        let (mut ws, _) = connect(&rig).await;
        for message in [Wire::Text("not json".into()), Wire::Text("{}".into()), Wire::Text(json!({"type": "end"}).to_string().into())] {
            ws.send(message).await.unwrap();
            assert_eq!(get_next(&mut ws).await.unwrap().kind(), "error");
        }
        send(&mut ws, json!({"type": "answer", "id": "none", "text": "x"})).await;
        assert_eq!(get_next(&mut ws).await.unwrap().kind(), "error");
        // Audio outside an utterance is ignored, and the connection still works.
        ws.send(Wire::Binary(vec![1, 2, 3].into())).await.unwrap();
        speak(&mut ws).await;
        until(&mut ws, is("done")).await;
    }

    #[tokio::test]
    async fn a_removed_device_is_turned_away_and_a_new_token_ends_the_old_connection() {
        let rig = rig(vec![], 4).await;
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
        let rig = rig(vec![], 4).await;
        let (mut first, _) = connect(&rig).await;
        let (mut second, _) = connect(&rig).await;
        // The older page is told why, so that it doesn't connect again and push the newer one out.
        let Some(Got::Json(error)) = get_next(&mut first).await else { panic!("no error") };
        assert_eq!((error["type"].as_str(), error["code"].as_str()), (Some("error"), Some("replaced")), "{error}");
        assert!(get_next(&mut first).await.is_none());
        speak(&mut second).await;
        until(&mut second, is("done")).await;
    }
}
