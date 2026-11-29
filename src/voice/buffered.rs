//! Speech to text for providers that transcribe a whole recording: [`Buffered`] collects what
//! is pushed, hands it over as a WAV file when the utterance ends and reports the transcript.
//! A provider with streaming input would implement [`super::SttStream`] itself.

use super::audio::wav;
use super::{SpeechToText, SttEvent, SttOptions, SttStream};
use futures::future::BoxFuture;
use std::collections::VecDeque;
use std::sync::Arc;

/// The longest utterance that is collected, in seconds.
pub const MAX_SECONDS: usize = 120;

/// Transcribes a recording.
pub trait Transcribe: Send + Sync + 'static {
    /// The text of `wav` (a mono PCM16 file at `opts.sample_rate`).
    fn transcribe(&self, wav: Vec<u8>, opts: &SttOptions) -> BoxFuture<'static, Result<String, String>>;
}

/// [`SpeechToText`] on top of a [`Transcribe`].
pub struct Buffered<T> {
    inner: Arc<T>,
}

impl<T: Transcribe> Buffered<T> {
    pub fn new(inner: T) -> Self {
        Self { inner: Arc::new(inner) }
    }
}

impl<T: Transcribe> SpeechToText for Buffered<T> {
    fn open(&self, opts: SttOptions) -> BoxFuture<'_, Result<Box<dyn SttStream>, String>> {
        let stream = Stream { inner: self.inner.clone(), opts, samples: Vec::new(), events: VecDeque::new(), finished: false };
        Box::pin(async move { Ok(Box::new(stream) as Box<dyn SttStream>) })
    }
}

struct Stream<T> {
    inner: Arc<T>,
    opts: SttOptions,
    samples: Vec<i16>,
    events: VecDeque<SttEvent>,
    finished: bool,
}

impl<T: Transcribe> SttStream for Stream<T> {
    fn push<'a>(&'a mut self, pcm: &'a [i16]) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if self.finished {
                return Err("the utterance has ended".into());
            }
            if self.samples.len() + pcm.len() > MAX_SECONDS * self.opts.sample_rate as usize {
                return Err(format!("the utterance is longer than {MAX_SECONDS} seconds"));
            }
            self.samples.extend_from_slice(pcm);
            Ok(())
        })
    }

    fn finish(&mut self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            if std::mem::replace(&mut self.finished, true) {
                return Ok(());
            }
            let samples = std::mem::take(&mut self.samples);
            // Nothing was said: no request.
            let event = if samples.is_empty() {
                SttEvent::Final(String::new())
            } else {
                match self.inner.transcribe(wav(&samples, self.opts.sample_rate), &self.opts).await {
                    Ok(text) => SttEvent::Final(text.trim().to_owned()),
                    Err(error) => SttEvent::Error(error),
                }
            };
            self.events.push_back(event);
            Ok(())
        })
    }

    fn next(&mut self) -> BoxFuture<'_, Option<SttEvent>> {
        Box::pin(async move { self.events.pop_front() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Remembers what it was given and answers with a fixed result.
    struct Fake(Mutex<Vec<Vec<u8>>>, Result<String, String>);

    impl Transcribe for Arc<Fake> {
        fn transcribe(&self, wav: Vec<u8>, _: &SttOptions) -> BoxFuture<'static, Result<String, String>> {
            self.0.lock().unwrap().push(wav);
            let answer = self.1.clone();
            Box::pin(async move { answer })
        }
    }

    fn opts() -> SttOptions {
        SttOptions { model: "m".into(), language: None, sample_rate: 16_000 }
    }

    #[tokio::test]
    async fn the_pushes_are_transcribed_as_one_wav_when_the_utterance_ends() {
        let fake = Arc::new(Fake(Mutex::default(), Ok("  hallo welt \n".into())));
        let stt = Buffered::new(fake.clone());
        let mut stream = stt.open(opts()).await.unwrap();
        stream.push(&[1, 2]).await.unwrap();
        stream.push(&[3]).await.unwrap();
        assert!(stream.next().await.is_none()); // nothing before the end
        assert!(fake.0.lock().unwrap().is_empty());
        stream.finish().await.unwrap();
        assert_eq!(stream.next().await, Some(SttEvent::Final("hallo welt".into())));
        assert!(stream.next().await.is_none());
        let sent = fake.0.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(super::super::audio::samples_from_le(&sent[0][44..]), [1, 2, 3]);
        // Finishing twice does not transcribe twice; pushing after the end is refused.
        stream.finish().await.unwrap();
        assert_eq!(fake.0.lock().unwrap().len(), 1);
        assert!(stream.push(&[1]).await.is_err());
    }

    #[tokio::test]
    async fn silence_needs_no_request_and_errors_are_reported_as_events() {
        let fake = Arc::new(Fake(Mutex::default(), Err("quota".into())));
        let stt = Buffered::new(fake.clone());
        let mut empty = stt.open(opts()).await.unwrap();
        empty.finish().await.unwrap();
        assert_eq!(empty.next().await, Some(SttEvent::Final(String::new())));
        assert!(fake.0.lock().unwrap().is_empty());
        let mut failing = stt.open(opts()).await.unwrap();
        failing.push(&[1]).await.unwrap();
        failing.finish().await.unwrap();
        assert_eq!(failing.next().await, Some(SttEvent::Error("quota".into())));
    }

    #[tokio::test]
    async fn an_endless_utterance_is_refused() {
        let stt = Buffered::new(Arc::new(Fake(Mutex::default(), Ok(String::new()))));
        let mut stream = stt.open(SttOptions { sample_rate: 100, ..opts() }).await.unwrap();
        assert!(stream.push(&vec![0; MAX_SECONDS * 100]).await.is_ok());
        assert!(stream.push(&[0]).await.unwrap_err().contains("longer than"));
    }
}
