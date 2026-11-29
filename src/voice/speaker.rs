//! Speaking an answer while it is still being written: text fragments go in, spoken audio
//! comes out in order. Every sentence is synthesized in a task of its own, so that sentence
//! n+1 is being made while n is sent; at most [`LOOKAHEAD`] sentences are in flight.

use super::audio::{Resampler, samples_to_le};
use super::{Pcm, SentenceSplitter, TextToSpeech, TtsOptions, speech_text};
use futures::StreamExt;
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::JoinHandle;

/// How many sentences may be synthesized or sent at once.
pub const LOOKAHEAD: usize = 2;

/// Input of [`speak`].
#[derive(Clone, Debug, PartialEq)]
pub enum Speak {
    /// A fragment of the answer.
    Text(String),
    /// What was written so far is complete (e.g. before a tool call): speak it now.
    Flush,
}

/// Output of [`speak`].
#[derive(Debug, PartialEq)]
pub enum Spoken {
    /// Audio of sentence `seq` (counted from 1) follows.
    Start(u64),
    /// PCM16 little-endian at the speaker's rate.
    Audio(Vec<u8>),
    End(u64),
    /// A sentence could not be synthesized; the others go on.
    Error(String),
}

/// Stops its task when dropped, so that cancelling the speaker stops the synthesis too.
struct Task(JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A sentence being synthesized: its audio arrives in `chunks`.
struct Job {
    seq: u64,
    chunks: mpsc::UnboundedReceiver<Result<Pcm, String>>,
    _permit: OwnedSemaphorePermit,
    _task: Task,
}

/// Speaks what `input` delivers until it is closed and everything is sent. Dropping the
/// future stops it, and with it the synthesis in flight.
pub async fn speak(
    mut input: mpsc::UnboundedReceiver<Speak>,
    tts: Arc<dyn TextToSpeech>,
    opts: TtsOptions,
    emit: impl Fn(Spoken),
) {
    let (jobs_tx, mut jobs) = mpsc::unbounded_channel::<Job>();
    let permits = Arc::new(Semaphore::new(LOOKAHEAD));
    let rate = tts.sample_rate();
    let input = &mut input;
    let (produce_permits, produce_tts, produce_opts) = (permits.clone(), tts.clone(), opts);
    // Moved in, so that the jobs end when the input does.
    let produce = async move {
        let mut splitter = SentenceSplitter::new();
        let mut seq = 0;
        loop {
            let (sentences, last) = match input.recv().await {
                Some(Speak::Text(text)) => (splitter.push(&text), false),
                Some(Speak::Flush) => (splitter.finish(), false),
                None => (splitter.finish(), true),
            };
            for sentence in sentences {
                let text = speech_text(&sentence);
                if text.is_empty() {
                    continue;
                }
                let Ok(permit) = produce_permits.clone().acquire_owned().await else {
                    return;
                };
                seq += 1;
                let _ = jobs_tx.send(synthesize(seq, text, &produce_tts, &produce_opts, permit));
            }
            if last {
                return; // closes `jobs`
            }
        }
    };
    let consume = async {
        while let Some(mut job) = jobs.recv().await {
            send_job(&mut job, rate, &emit).await;
        }
    };
    futures::future::join(produce, consume).await;
}

/// Starts synthesizing `text` in a task of its own.
fn synthesize(seq: u64, text: String, tts: &Arc<dyn TextToSpeech>, opts: &TtsOptions, permit: OwnedSemaphorePermit) -> Job {
    let (tx, chunks) = mpsc::unbounded_channel();
    let started = tts.speak(&text, opts);
    let task = tokio::spawn(async move {
        match started.await {
            Ok(mut stream) => {
                while let Some(chunk) = stream.next().await {
                    if tx.send(chunk).is_err() {
                        break;
                    }
                }
            }
            Err(error) => {
                let _ = tx.send(Err(error));
            }
        }
    });
    Job { seq, chunks, _permit: permit, _task: Task(task) }
}

/// Forwards the audio of one sentence; `Start` goes out with the first chunk, so a sentence
/// that yields nothing is silent without a trace.
async fn send_job(job: &mut Job, rate: u32, emit: &impl Fn(Spoken)) {
    let mut started = false;
    let mut resampler: Option<(u32, Resampler)> = None;
    while let Some(chunk) = job.chunks.recv().await {
        match chunk {
            Ok(pcm) => {
                let samples = if pcm.rate == rate {
                    pcm.samples
                } else {
                    let (from, resampler) = resampler.get_or_insert_with(|| (pcm.rate, Resampler::new(pcm.rate, rate)));
                    debug_assert!(*from == pcm.rate, "a stream changed its rate");
                    resampler.process(&pcm.samples)
                };
                if samples.is_empty() {
                    continue;
                }
                if !std::mem::replace(&mut started, true) {
                    emit(Spoken::Start(job.seq));
                }
                emit(Spoken::Audio(samples_to_le(&samples)));
            }
            Err(error) => emit(Spoken::Error(error)),
        }
    }
    if started {
        emit(Spoken::End(job.seq));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::audio::samples_from_le;
    use crate::voice::mock::MockTts as FakeTts;
    use std::sync::Mutex;
    use std::time::Duration;

    async fn run(inputs: Vec<Speak>, tts: FakeTts) -> Vec<Spoken> {
        let (tx, rx) = mpsc::unbounded_channel();
        for input in inputs {
            tx.send(input).unwrap();
        }
        drop(tx);
        let out = Mutex::new(Vec::new());
        speak(rx, Arc::new(tts), TtsOptions { model: "m".into(), voice: "v".into(), language: None }, |s| out.lock().unwrap().push(s)).await;
        out.into_inner().unwrap()
    }

    fn text(s: &str) -> Speak {
        Speak::Text(s.to_owned())
    }

    /// `Start n`, the lengths of the chunks, `End n`, as short strings.
    fn shape(out: &[Spoken]) -> Vec<String> {
        out.iter()
            .map(|s| match s {
                Spoken::Start(n) => format!("start {n}"),
                Spoken::Audio(bytes) => format!("audio {}", samples_from_le(bytes)[0]),
                Spoken::End(n) => format!("end {n}"),
                Spoken::Error(e) => format!("error {e}"),
            })
            .collect()
    }

    #[tokio::test]
    async fn sentences_are_spoken_in_order_and_cleaned_of_markdown() {
        let out = run(vec![text("**Eins.** Zw"), text("ei!"), text(" Drei")], FakeTts::new(24_000)).await;
        assert_eq!(
            shape(&out),
            ["start 1", "audio 5", "audio 5", "end 1", "start 2", "audio 5", "audio 5", "end 2", "start 3", "audio 4", "audio 4", "end 3"]
        );
    }

    #[tokio::test]
    async fn a_slow_sentence_does_not_overtake_or_get_overtaken() {
        let mut tts = FakeTts::new(24_000);
        tts.slow = vec!["Eins."];
        let out = run(vec![text("Eins. Zwei. Drei.")], tts).await;
        let starts: Vec<String> = shape(&out).into_iter().filter(|s| s.starts_with("start")).collect();
        assert_eq!(starts, ["start 1", "start 2", "start 3"]);
        // The slow first sentence is complete before the second begins.
        let shape = shape(&out);
        assert!(shape.iter().position(|s| s == "end 1") < shape.iter().position(|s| s == "start 2"));
    }

    #[tokio::test]
    async fn the_next_sentence_is_synthesized_while_the_first_is_sent() {
        let tts = FakeTts::new(24_000);
        let asked = tts.asked.clone();
        let (tx, rx) = mpsc::unbounded_channel();
        tx.send(text("Eins. Zwei. Drei. Vier. ")).unwrap();
        let out = Mutex::new(Vec::new());
        let at_first_audio = Mutex::new(None);
        let speaker = speak(rx, Arc::new(tts), TtsOptions { model: "m".into(), voice: "v".into(), language: None }, |s| {
            if matches!(s, Spoken::Start(1)) {
                *at_first_audio.lock().unwrap() = Some(asked.lock().unwrap().len());
            }
            out.lock().unwrap().push(s);
        });
        let finish = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            drop(tx);
        };
        futures::future::join(speaker, finish).await;
        // When the first sentence started to be sent, the second had been asked for, but not
        // all four (two are in flight at most).
        let asked_then = at_first_audio.lock().unwrap().unwrap();
        assert!((2..=3).contains(&asked_then), "{asked_then}");
        assert_eq!(asked.lock().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn a_flush_speaks_unfinished_text_at_once() {
        let (tx, rx) = mpsc::unbounded_channel();
        let tts = FakeTts::new(24_000);
        let asked = tts.asked.clone();
        let out = Mutex::new(Vec::new());
        let speaker = speak(rx, Arc::new(tts), TtsOptions { model: "m".into(), voice: "v".into(), language: None }, |s| out.lock().unwrap().push(s));
        let feed = async {
            tx.send(text("Moment, ich schaue nach")).unwrap();
            tx.send(Speak::Flush).unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            // Spoken before the answer is over.
            assert_eq!(*asked.lock().unwrap(), ["Moment, ich schaue nach"]);
            tx.send(text("Fertig")).unwrap();
            drop(tx);
        };
        futures::future::join(speaker, feed).await;
        assert_eq!(*asked.lock().unwrap(), ["Moment, ich schaue nach", "Fertig"]);
    }

    #[tokio::test]
    async fn a_failing_sentence_is_reported_and_the_rest_goes_on() {
        let mut tts = FakeTts::new(24_000);
        tts.broken = vec!["Zwei."];
        let out = run(vec![text("Eins. Zwei. Drei.")], tts).await;
        let shape = shape(&out);
        assert!(shape.contains(&"error no voice".to_owned()));
        assert!(!shape.contains(&"start 2".to_owned()), "no audio, no start: {shape:?}");
        assert!(shape.contains(&"start 3".to_owned()) && shape.contains(&"end 3".to_owned()));
    }

    #[tokio::test]
    async fn audio_at_another_rate_is_resampled_to_the_speakers() {
        let out = run(vec![text("Eins.")], FakeTts::new(12_000)).await;
        let samples: usize = out.iter().filter_map(|s| match s { Spoken::Audio(b) => Some(b.len() / 2), _ => None }).sum();
        // Two chunks of four samples at half the rate: about twice as many come out.
        assert!((12..=16).contains(&samples), "{samples}");
    }

    #[tokio::test]
    async fn text_without_words_and_empty_input_are_not_synthesized() {
        let tts = FakeTts::new(24_000);
        let asked = tts.asked.clone();
        let out = run(vec![text("---\n**\n\n👍"), Speak::Flush], tts).await;
        assert!(out.is_empty() && asked.lock().unwrap().is_empty());
        assert!(run(vec![], FakeTts::new(24_000)).await.is_empty());
    }

    #[tokio::test]
    async fn dropping_the_speaker_stops_the_synthesis() {
        let mut tts = FakeTts::new(24_000);
        tts.slow = vec!["Eins.", "Zwei.", "Drei.", "Vier.", "Fünf."];
        let (tx, rx) = mpsc::unbounded_channel();
        tx.send(text("Eins. Zwei. Drei. Vier. Fünf. ")).unwrap();
        let asked = tts.asked.clone();
        let speaker = speak(rx, Arc::new(tts), TtsOptions { model: "m".into(), voice: "v".into(), language: None }, |_| {});
        // Never finishes while `tx` lives; cancelled by the timeout.
        assert!(tokio::time::timeout(Duration::from_millis(100), speaker).await.is_err());
        let then = asked.lock().unwrap().len();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(asked.lock().unwrap().len(), then);
        assert!(then <= LOOKAHEAD + 1, "{then}");
    }
}
