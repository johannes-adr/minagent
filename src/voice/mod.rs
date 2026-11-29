//! Voice: speech to text and text to speech behind small streaming interfaces, so that
//! providers can be added one file at a time (see [`openai`] for the first one).
//!
//! Audio is PCM16 mono, little-endian, and every chunk carries its sample rate; adapters
//! resample where a provider wants another. A provider is chosen by the kind of the
//! connection a model reference names (`stt: openai/gpt-4o-mini-transcribe` in an agent's
//! profile): to add one, implement the traits in a file of its own, add a connection kind and
//! a line to [`stt_for`] and [`tts_for`].
//!
//! A realtime speech-to-speech mode (docs/realtime.md) would be another front end behind the
//! same `/api/talk` protocol; nothing here assumes the cascade of STT, agent and TTS except
//! the talk pipeline that uses it.

pub mod audio;
mod buffered;
#[cfg(test)]
pub mod mock;
pub mod openai;
pub mod speaker;
pub mod text;

use crate::agents::DEFAULT;
use crate::connections::{Connection, Kind, ModelRef};
use crate::factory::Factory;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use std::sync::Arc;

pub use audio::Pcm;
pub use buffered::{Buffered, Transcribe};
pub use text::{SentenceSplitter, speech_text};

/// What an utterance is transcribed with.
#[derive(Clone, Debug, PartialEq)]
pub struct SttOptions {
    pub model: String,
    /// A hint such as `de` (ISO-639-1); `None` lets the provider detect it.
    pub language: Option<String>,
    /// The rate of the samples that are pushed.
    pub sample_rate: u32,
}

/// What a text is spoken with.
#[derive(Clone, Debug, PartialEq)]
pub struct TtsOptions {
    pub model: String,
    pub voice: String,
    pub language: Option<String>,
}

/// What a [`SttStream`] reports.
#[derive(Clone, Debug, PartialEq)]
pub enum SttEvent {
    /// The text so far, for providers that stream it.
    #[allow(dead_code)] // none of the implemented providers streams text yet
    Partial(String),
    /// The transcript of the whole utterance (maybe empty: nothing was said).
    Final(String),
    Error(String),
}

pub trait SpeechToText: Send + Sync {
    /// Starts an utterance.
    fn open(&self, opts: SttOptions) -> BoxFuture<'_, Result<Box<dyn SttStream>, String>>;
}

/// One utterance being transcribed.
pub trait SttStream: Send {
    /// More audio, at the rate the stream was opened with.
    fn push<'a>(&'a mut self, pcm: &'a [i16]) -> BoxFuture<'a, Result<(), String>>;
    /// The end of the utterance (the client's VAD or a stop): the final transcript follows.
    fn finish(&mut self) -> BoxFuture<'_, Result<(), String>>;
    /// The next event; `None` once the final transcript or an error was delivered.
    fn next(&mut self) -> BoxFuture<'_, Option<SttEvent>>;
}

pub trait TextToSpeech: Send + Sync {
    /// The rate of the audio `speak` produces (chunks carry it too).
    fn sample_rate(&self) -> u32;
    /// Synthesizes `text`; the audio arrives in chunks while the provider is still working.
    fn speak(
        &self,
        text: &str,
        opts: &TtsOptions,
    ) -> BoxFuture<'static, Result<BoxStream<'static, Result<Pcm, String>>, String>>;
}

/// The voice of one agent: its providers and settings.
#[derive(Clone)]
pub struct Voice {
    pub stt: Arc<dyn SpeechToText>,
    pub tts: Arc<dyn TextToSpeech>,
    pub stt_options: SttOptions,
    pub tts_options: TtsOptions,
}

/// Makes the voice an agent speaks and listens with.
pub trait VoiceProvider: Send + Sync {
    fn voice(&self, agent: &str) -> Result<Voice, String>;
}

/// The voice from the agent's profile (`stt`, `tts`, `voice`, `language`) and the connections.
pub struct Configured {
    pub factory: Arc<Factory>,
}

/// The provider that transcribes for `connection`, and the model it uses when the profile
/// names none.
pub fn stt_for(connection: &Connection) -> Result<(Arc<dyn SpeechToText>, &'static str), String> {
    match connection.kind {
        Kind::OpenAI => Ok((Arc::new(Buffered::new(openai::OpenAi::new(connection)?)), openai::STT_MODEL)),
        kind => Err(format!("a {} connection can't transcribe speech; use an openai connection", kind.name())),
    }
}

/// The provider that speaks for `connection`, with its default model and voice.
pub fn tts_for(connection: &Connection) -> Result<(Arc<dyn TextToSpeech>, &'static str, &'static str), String> {
    match connection.kind {
        Kind::OpenAI => Ok((Arc::new(openai::OpenAi::new(connection)?), openai::TTS_MODEL, openai::VOICE)),
        kind => Err(format!("a {} connection can't speak; use an openai connection", kind.name())),
    }
}

impl VoiceProvider for Configured {
    fn voice(&self, agent: &str) -> Result<Voice, String> {
        let config = self.factory.config();
        let agents = self.factory.agents();
        let profile = agents.get(agent);
        let field = |get: fn(&crate::agents::Profile) -> Option<&String>| profile.and_then(get);
        let parse = |what: &str, text: Option<&String>| {
            text.map_or(Ok(ModelRef::default()), |t| ModelRef::parse(t))
                .map_err(|e| format!("agent {agent}: `{what}`: {e}"))
        };
        let (stt_ref, tts_ref) = (parse("stt", field(|p| p.stt.as_ref()))?, parse("tts", field(|p| p.tts.as_ref()))?);
        let hint = |what: &str, e: String| {
            format!("{e} (set `{what}: <connection>/<model>` in the profile of {agent}; the agent {DEFAULT} uses the configured connection)")
        };
        let (stt, stt_model) = stt_for(&config.connection(&stt_ref.connection)?).map_err(|e| hint("stt", e))?;
        let (tts, tts_model, tts_voice) = tts_for(&config.connection(&tts_ref.connection)?).map_err(|e| hint("tts", e))?;
        let language = field(|p| p.language.as_ref()).cloned();
        Ok(Voice {
            stt,
            tts,
            stt_options: SttOptions {
                model: stt_ref.model.unwrap_or_else(|| stt_model.to_owned()),
                language: language.clone(),
                sample_rate: 16_000,
            },
            tts_options: TtsOptions {
                model: tts_ref.model.unwrap_or_else(|| tts_model.to_owned()),
                voice: field(|p| p.voice.as_ref()).cloned().unwrap_or_else(|| tts_voice.to_owned()),
                language,
            },
        })
    }
}
