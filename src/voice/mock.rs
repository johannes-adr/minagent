//! Speech providers for tests: no network, scripted transcripts, audio that says what was spoken.

use super::{Pcm, SpeechToText, SttEvent, SttOptions, SttStream, TextToSpeech, TtsOptions, Voice, VoiceProvider};
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Transcribes every utterance as the next of `transcripts`, and notes how much audio came.
#[derive(Default)]
pub struct MockStt {
    pub transcripts: Arc<Mutex<VecDeque<String>>>,
    /// The number of samples and the rate of each utterance.
    pub heard: Arc<Mutex<Vec<(usize, u32)>>>,
}

impl SpeechToText for MockStt {
    fn open(&self, opts: SttOptions) -> BoxFuture<'_, Result<Box<dyn SttStream>, String>> {
        Box::pin(async move {
            let stream = MockStream {
                transcripts: self.transcripts.clone(),
                heard: self.heard.clone(),
                rate: opts.sample_rate,
                samples: 0,
                done: false,
            };
            Ok(Box::new(stream) as Box<dyn SttStream>)
        })
    }
}

struct MockStream {
    transcripts: Arc<Mutex<VecDeque<String>>>,
    heard: Arc<Mutex<Vec<(usize, u32)>>>,
    rate: u32,
    samples: usize,
    done: bool,
}

impl SttStream for MockStream {
    fn push<'a>(&'a mut self, pcm: &'a [i16]) -> BoxFuture<'a, Result<(), String>> {
        self.samples += pcm.len();
        Box::pin(async { Ok(()) })
    }

    fn finish(&mut self) -> BoxFuture<'_, Result<(), String>> {
        self.heard.lock().unwrap().push((self.samples, self.rate));
        Box::pin(async { Ok(()) })
    }

    fn next(&mut self) -> BoxFuture<'_, Option<SttEvent>> {
        let done = std::mem::replace(&mut self.done, true);
        let text = self.transcripts.lock().unwrap().pop_front().unwrap_or_default();
        Box::pin(async move { (!done).then_some(SttEvent::Final(text)) })
    }
}

/// Speaks every text as two chunks of four samples, each as large as the text is long (so a
/// test can tell what was spoken); texts in `slow` take 100 ms, those in `broken` fail.
pub struct MockTts {
    /// The rate of the chunks (the speaker's own is 24 kHz).
    pub rate: u32,
    pub slow: Vec<&'static str>,
    pub broken: Vec<&'static str>,
    /// Every text asked for.
    pub asked: Arc<Mutex<Vec<String>>>,
}

impl MockTts {
    pub fn new(rate: u32) -> Self {
        Self { rate, slow: vec![], broken: vec![], asked: Arc::default() }
    }
}

impl TextToSpeech for MockTts {
    fn sample_rate(&self) -> u32 {
        24_000
    }

    fn speak(&self, text: &str, _: &TtsOptions) -> BoxFuture<'static, Result<BoxStream<'static, Result<Pcm, String>>, String>> {
        self.asked.lock().unwrap().push(text.to_owned());
        let (slow, broken, rate) = (self.slow.contains(&text), self.broken.contains(&text), self.rate);
        let samples = vec![text.chars().count() as i16; 4];
        Box::pin(async move {
            if slow {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if broken {
                return Err("no voice".to_owned());
            }
            let chunks = vec![Ok(Pcm { rate, samples: samples.clone() }), Ok(Pcm { rate, samples })];
            Ok(Box::pin(futures::stream::iter(chunks)) as BoxStream<'static, _>)
        })
    }
}

/// The voice of every agent: a [`MockStt`] and a [`MockTts`] the test keeps a handle on.
pub struct MockVoice {
    pub stt: Arc<MockStt>,
    pub tts: Arc<MockTts>,
}

impl MockVoice {
    pub fn new(transcripts: &[&str], tts: MockTts) -> Arc<Self> {
        let stt = MockStt { transcripts: Arc::new(Mutex::new(transcripts.iter().map(|t| (*t).to_owned()).collect())), ..MockStt::default() };
        Arc::new(Self { stt: Arc::new(stt), tts: Arc::new(tts) })
    }
}

impl VoiceProvider for MockVoice {
    fn voice(&self, _: &str) -> Result<Voice, String> {
        Ok(Voice {
            stt: self.stt.clone(),
            tts: self.tts.clone(),
            stt_options: SttOptions { model: "stt".into(), language: Some("de".into()), sample_rate: 16_000 },
            tts_options: TtsOptions { model: "tts".into(), voice: "v".into(), language: None },
        })
    }
}
