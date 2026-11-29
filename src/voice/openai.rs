//! OpenAI-compatible speech: transcription at `/audio/transcriptions` and synthesis at
//! `/audio/speech` (raw 24 kHz PCM, streamed). Works with OpenAI and with servers that copy
//! its API (Speaches, LocalAI, ...) through a connection's base URL.

use super::audio::{Pcm, Unpacker};
use super::{SttOptions, TextToSpeech, Transcribe, TtsOptions};
use crate::connections::Connection;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use reqwest::multipart::{Form, Part};
use rig_core::serde_json::{Value, json};
use std::time::Duration;

/// Used when the agent's profile names no model.
pub const STT_MODEL: &str = "gpt-4o-mini-transcribe";
pub const TTS_MODEL: &str = "gpt-4o-mini-tts";
pub const VOICE: &str = "alloy";
/// What `response_format: pcm` returns.
pub const TTS_RATE: u32 = 24_000;

/// Where requests go unless the connection has a base URL (which, like the SDKs', includes `/v1`).
const DEFAULT_BASE: &str = "https://api.openai.com/v1";
/// Transcribing a long utterance may take a while.
const STT_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct OpenAi {
    client: reqwest::Client,
    base: String,
    key: Option<String>,
}

impl OpenAi {
    /// Fails without a key unless the connection has its own base URL (local servers often
    /// need none).
    pub fn new(connection: &Connection) -> Result<Self, String> {
        if connection.api_key.is_none() && connection.base_url.is_none() {
            return Err("the openai connection has no API key".into());
        }
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        let base = connection.base_url.as_deref().unwrap_or(DEFAULT_BASE).trim_end_matches('/').to_owned();
        Ok(Self { client, base, key: connection.api_key.clone() })
    }

    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        let request = self.client.post(format!("{}/{path}", self.base));
        match &self.key {
            Some(key) => request.bearer_auth(key),
            None => request,
        }
    }
}

/// `status: body`, the body cut short, for an error the server answered with.
async fn failure(response: reqwest::Response) -> String {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let message = serde_json_message(&body).unwrap_or(body);
    let message: String = message.chars().take(300).collect();
    format!("{status}: {}", message.trim())
}

/// The `error.message` of an OpenAI-style error body.
fn serde_json_message(body: &str) -> Option<String> {
    let value: Value = rig_core::serde_json::from_str(body).ok()?;
    value["error"]["message"].as_str().map(str::to_owned)
}

impl Transcribe for OpenAi {
    fn transcribe(&self, wav: Vec<u8>, opts: &SttOptions) -> BoxFuture<'static, Result<String, String>> {
        let this = self.clone();
        let (model, language) = (opts.model.clone(), opts.language.clone());
        Box::pin(async move {
            let file = Part::bytes(wav).file_name("audio.wav").mime_str("audio/wav").map_err(|e| e.to_string())?;
            let mut form = Form::new().part("file", file).text("model", model).text("response_format", "json");
            if let Some(language) = language {
                form = form.text("language", language);
            }
            let response = this
                .post("audio/transcriptions")
                .timeout(STT_TIMEOUT)
                .multipart(form)
                .send()
                .await
                .map_err(|e| format!("transcription request failed: {e}"))?;
            if !response.status().is_success() {
                return Err(format!("transcription failed: {}", failure(response).await));
            }
            let body: Value = response.json().await.map_err(|e| format!("transcription answer: {e}"))?;
            Ok(body["text"].as_str().unwrap_or_default().to_owned())
        })
    }
}

impl TextToSpeech for OpenAi {
    fn sample_rate(&self) -> u32 {
        TTS_RATE
    }

    fn speak(
        &self,
        text: &str,
        opts: &TtsOptions,
    ) -> BoxFuture<'static, Result<BoxStream<'static, Result<Pcm, String>>, String>> {
        let this = self.clone();
        let body = json!({"model": opts.model, "voice": opts.voice, "input": text, "response_format": "pcm"});
        Box::pin(async move {
            let response = this
                .post("audio/speech")
                .json_body(&body)
                .send()
                .await
                .map_err(|e| format!("speech request failed: {e}"))?;
            if !response.status().is_success() {
                return Err(format!("speech failed: {}", failure(response).await));
            }
            let chunks = futures::stream::unfold((response, Unpacker::default()), |(mut response, mut unpacker)| async move {
                loop {
                    match response.chunk().await {
                        Ok(Some(bytes)) => {
                            let samples = unpacker.push(&bytes);
                            if !samples.is_empty() {
                                return Some((Ok(Pcm { rate: TTS_RATE, samples }), (response, unpacker)));
                            }
                        }
                        Ok(None) => return None,
                        Err(e) => return Some((Err(format!("speech stream: {e}")), (response, Unpacker::default()))),
                    }
                }
            });
            Ok(Box::pin(chunks) as BoxStream<'static, _>)
        })
    }
}

/// `RequestBuilder::json` needs reqwest's `json` feature, which this crate does not use.
trait JsonBody {
    fn json_body(self, body: &Value) -> Self;
}

impl JsonBody for reqwest::RequestBuilder {
    fn json_body(self, body: &Value) -> Self {
        self.header("content-type", "application/json").body(body.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connections::Kind;
    use crate::voice::SpeechToText;
    use crate::voice::audio::samples_to_le;
    use crate::voice::{Buffered, SttEvent};
    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use futures::StreamExt;
    use std::sync::{Arc, Mutex};

    /// What the mock server saw: path, authorization header, body.
    type Seen = Arc<Mutex<Vec<(String, Option<String>, Vec<u8>)>>>;

    /// A server that answers `/audio/transcriptions` and `/audio/speech` as scripted.
    async fn mock(transcript: &'static str, audio: Vec<Vec<u8>>, fail: bool) -> (String, Seen) {
        let seen = Seen::default();
        #[derive(Clone)]
        struct Script(Seen, &'static str, Vec<Vec<u8>>, bool);
        async fn record(state: &Script, path: &str, headers: &HeaderMap, body: &Bytes) {
            let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned);
            state.0.lock().unwrap().push((path.to_owned(), auth, body.to_vec()));
        }
        async fn transcriptions(State(s): State<Script>, headers: HeaderMap, body: Bytes) -> (StatusCode, String) {
            record(&s, "transcriptions", &headers, &body).await;
            if s.3 {
                return (StatusCode::UNAUTHORIZED, r#"{"error":{"message":"Incorrect API key"}}"#.into());
            }
            (StatusCode::OK, format!(r#"{{"text":"{}"}}"#, s.1))
        }
        async fn speech(State(s): State<Script>, headers: HeaderMap, body: Bytes) -> axum::response::Response {
            use axum::response::IntoResponse;
            record(&s, "speech", &headers, &body).await;
            if s.3 {
                return (StatusCode::BAD_REQUEST, "plain failure").into_response();
            }
            let chunks = s.2.clone().into_iter().map(Ok::<_, std::convert::Infallible>);
            axum::body::Body::from_stream(futures::stream::iter(chunks)).into_response()
        }
        let app = Router::new()
            .route("/v1/audio/transcriptions", post(transcriptions))
            .route("/v1/audio/speech", post(speech))
            .with_state(Script(seen.clone(), transcript, audio, fail));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        (format!("http://{addr}/v1"), seen)
    }

    fn connection(base: &str, key: Option<&str>) -> Connection {
        Connection { kind: Kind::OpenAI, base_url: Some(base.to_owned()), api_key: key.map(str::to_owned) }
    }

    fn stt_opts() -> SttOptions {
        SttOptions { model: "whisper-x".into(), language: Some("de".into()), sample_rate: 16_000 }
    }

    fn tts_opts() -> TtsOptions {
        TtsOptions { model: "tts-x".into(), voice: "nova".into(), language: None }
    }

    #[tokio::test]
    async fn an_utterance_is_sent_as_a_wav_with_model_language_and_key() {
        let (base, seen) = mock("Hallo Welt", vec![], false).await;
        let stt = Buffered::new(OpenAi::new(&connection(&base, Some("sk-test"))).unwrap());
        let mut stream = stt.open(stt_opts()).await.unwrap();
        stream.push(&[100, -100, 7]).await.unwrap();
        stream.finish().await.unwrap();
        assert_eq!(stream.next().await, Some(SttEvent::Final("Hallo Welt".into())));
        let seen = seen.lock().unwrap();
        let (path, auth, body) = &seen[0];
        assert_eq!((path.as_str(), auth.as_deref()), ("transcriptions", Some("Bearer sk-test")));
        let text = String::from_utf8_lossy(body);
        for expected in ["name=\"model\"", "whisper-x", "name=\"language\"", "de", "filename=\"audio.wav\"", "audio/wav", "RIFF"] {
            assert!(text.contains(expected), "{expected} missing in {text:?}");
        }
    }

    #[tokio::test]
    async fn a_server_error_becomes_an_event_with_the_servers_message() {
        let (base, _) = mock("", vec![], true).await;
        let stt = Buffered::new(OpenAi::new(&connection(&base, Some("k"))).unwrap());
        let mut stream = stt.open(stt_opts()).await.unwrap();
        stream.push(&[1]).await.unwrap();
        stream.finish().await.unwrap();
        let Some(SttEvent::Error(error)) = stream.next().await else { panic!("no error") };
        assert!(error.contains("401") && error.contains("Incorrect API key"), "{error}");
    }

    #[tokio::test]
    async fn speech_is_requested_as_pcm_and_streamed_in_whole_samples() {
        let audio = samples_to_le(&[1, -2, 3, 4, 5]);
        // The body is split inside a sample.
        let parts = vec![audio[..3].to_vec(), audio[3..4].to_vec(), audio[4..].to_vec()];
        let (base, seen) = mock("", parts, false).await;
        let tts = OpenAi::new(&connection(&base, None)).unwrap(); // a base URL needs no key
        assert_eq!(tts.sample_rate(), 24_000);
        let stream = tts.speak("Guten Tag.", &tts_opts()).await.unwrap();
        let chunks: Vec<Pcm> = stream.map(|c| c.unwrap()).collect().await;
        assert!(chunks.iter().all(|c| c.rate == 24_000));
        let samples: Vec<i16> = chunks.into_iter().flat_map(|c| c.samples).collect();
        assert_eq!(samples, [1, -2, 3, 4, 5]);
        let seen = seen.lock().unwrap();
        let (path, auth, body) = &seen[0];
        assert_eq!((path.as_str(), auth.as_deref()), ("speech", None));
        let sent: Value = rig_core::serde_json::from_slice(body).unwrap();
        assert_eq!(
            sent,
            json!({"model": "tts-x", "voice": "nova", "input": "Guten Tag.", "response_format": "pcm"})
        );
    }

    #[tokio::test]
    async fn a_failed_speech_request_is_an_error_not_a_stream() {
        let (base, _) = mock("", vec![], true).await;
        let tts = OpenAi::new(&connection(&base, Some("k"))).unwrap();
        let Err(error) = tts.speak("x", &tts_opts()).await else { panic!("expected an error") };
        assert!(error.contains("400") && error.contains("plain failure"), "{error}");
    }

    #[test]
    fn a_connection_without_key_and_address_is_refused() {
        let bare = Connection { kind: Kind::OpenAI, base_url: None, api_key: None };
        assert!(OpenAi::new(&bare).err().unwrap().contains("no API key"));
        assert!(OpenAi::new(&Connection { api_key: Some("k".into()), ..bare }).is_ok());
    }
}
