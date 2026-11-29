//! Audio helpers: PCM16 mono is the internal format; this converts it to and from bytes and
//! WAV files and resamples it between rates.

/// A chunk of audio: PCM16 mono samples and the rate they are at.
#[derive(Clone, Debug, PartialEq)]
pub struct Pcm {
    pub rate: u32,
    pub samples: Vec<i16>,
}

/// The samples of little-endian PCM16 `bytes`. A trailing odd byte is left out.
pub fn samples_from_le(bytes: &[u8]) -> Vec<i16> {
    bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect()
}

/// The little-endian PCM16 bytes of `samples`.
pub fn samples_to_le(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

/// Turns a byte stream into samples where a chunk may end in the middle of a sample.
#[derive(Default)]
pub struct Unpacker {
    odd: Option<u8>,
}

impl Unpacker {
    /// The samples `bytes` completes; a dangling byte waits for the next chunk.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<i16> {
        let mut joined;
        let bytes = match self.odd.take() {
            Some(first) => {
                joined = Vec::with_capacity(bytes.len() + 1);
                joined.push(first);
                joined.extend_from_slice(bytes);
                &joined[..]
            }
            None => bytes,
        };
        if bytes.len() % 2 == 1 {
            self.odd = bytes.last().copied();
        }
        samples_from_le(bytes)
    }
}

/// A mono PCM16 WAV file.
pub fn wav(samples: &[i16], rate: u32) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // size of the fmt chunk
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes()); // bytes per second
    out.extend_from_slice(&2u16.to_le_bytes()); // bytes per frame
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    out.extend_from_slice(&samples_to_le(samples));
    out
}

/// Linear-interpolation resampler for a stream: chunks may be fed one after the other and
/// join without a seam. Good enough for speech; no anti-aliasing filter.
#[derive(Clone, Debug)]
pub struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Where the next output sample lies in the next chunk (-1 is the previous chunk's last).
    pos: f64,
    prev: i16,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self { step: f64::from(from.max(1)) / f64::from(to.max(1)), pos: 0.0, prev: 0 }
    }

    /// The next chunk at the new rate.
    pub fn process(&mut self, input: &[i16]) -> Vec<i16> {
        let Some(&last) = input.last() else {
            return Vec::new();
        };
        let at = |i: i64| if i < 0 { self.prev } else { input[i as usize] };
        let mut out = Vec::with_capacity((input.len() as f64 / self.step) as usize + 1);
        let end = input.len() as f64 - 1.0;
        let mut pos = self.pos;
        while pos < end {
            let i = pos.floor();
            let frac = pos - i;
            let (a, b) = (f64::from(at(i as i64)), f64::from(at(i as i64 + 1)));
            out.push((a + (b - a) * frac).round() as i16);
            pos += self.step;
        }
        self.pos = pos - input.len() as f64;
        self.prev = last;
        out
    }
}

/// `samples` at `to` instead of `from` (a whole recording at once).
#[cfg(test)]
pub fn resample(samples: &[i16], from: u32, to: u32) -> Vec<i16> {
    if from == to {
        return samples.to_vec();
    }
    Resampler::new(from, to).process(samples)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_round_trip_through_bytes() {
        let samples = [0, 1, -1, i16::MAX, i16::MIN, 12345];
        assert_eq!(samples_from_le(&samples_to_le(&samples)), samples);
        assert_eq!(samples_to_le(&[0x0102]), [0x02, 0x01]);
        assert_eq!(samples_from_le(&[1, 0, 9]), [1]); // a dangling byte is dropped
    }

    #[test]
    fn a_split_sample_is_joined_by_the_unpacker() {
        let bytes = samples_to_le(&[258, -2, 7]);
        let mut unpacker = Unpacker::default();
        let mut got = Vec::new();
        for chunk in [&bytes[..1], &bytes[1..4], &bytes[4..5], &bytes[5..]] {
            got.extend(unpacker.push(chunk));
        }
        assert_eq!(got, [258, -2, 7]);
        assert!(unpacker.push(&[]).is_empty());
    }

    #[test]
    fn a_wav_has_the_header_of_mono_pcm16() {
        let file = wav(&[1, -2, 3], 16_000);
        assert_eq!(&file[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(file[4..8].try_into().unwrap()), 36 + 6);
        assert_eq!(&file[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes(file[20..22].try_into().unwrap()), 1); // PCM
        assert_eq!(u16::from_le_bytes(file[22..24].try_into().unwrap()), 1); // mono
        assert_eq!(u32::from_le_bytes(file[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(file[28..32].try_into().unwrap()), 32_000);
        assert_eq!(u16::from_le_bytes(file[34..36].try_into().unwrap()), 16);
        assert_eq!(&file[36..40], b"data");
        assert_eq!(u32::from_le_bytes(file[40..44].try_into().unwrap()), 6);
        assert_eq!(samples_from_le(&file[44..]), [1, -2, 3]);
        assert_eq!(wav(&[], 8000).len(), 44);
    }

    #[test]
    fn resampling_changes_the_length_by_the_ratio() {
        let input: Vec<i16> = (0..1600).map(|n| (n % 100) as i16).collect();
        let up = resample(&input, 16_000, 24_000);
        assert!((2398..=2400).contains(&up.len()), "{}", up.len());
        let down = resample(&input, 16_000, 8_000);
        assert!((799..=800).contains(&down.len()), "{}", down.len());
        assert_eq!(resample(&input, 16_000, 16_000), input);
        assert!(resample(&[], 16_000, 24_000).is_empty());
    }

    #[test]
    fn resampling_interpolates_and_keeps_a_ramp_straight() {
        // Doubling the rate puts a sample between every two.
        assert_eq!(resample(&[0, 100, 200], 8_000, 16_000), [0, 50, 100, 150]);
        // A ramp stays a ramp.
        let ramp: Vec<i16> = (0..100).map(|n| n * 100).collect();
        let out = resample(&ramp, 16_000, 24_000);
        for pair in out.windows(2) {
            let step = pair[1] - pair[0];
            assert!((65..=68).contains(&step), "{step}");
        }
    }

    #[test]
    fn chunks_of_a_stream_join_without_a_seam() {
        let signal: Vec<i16> = (0..3000).map(|n| ((n as f64 / 20.0).sin() * 10_000.0) as i16).collect();
        let whole = resample(&signal, 16_000, 24_000);
        let mut resampler = Resampler::new(16_000, 24_000);
        let mut pieces = Vec::new();
        for chunk in signal.chunks(333) {
            pieces.extend(resampler.process(chunk));
        }
        // The same samples, up to the last one the whole run can still compute.
        let n = pieces.len().min(whole.len());
        assert!(n + 2 >= whole.len(), "{} vs {}", pieces.len(), whole.len());
        for (a, b) in pieces.iter().zip(&whole).take(n) {
            assert!((i32::from(*a) - i32::from(*b)).abs() <= 1);
        }
    }
}
