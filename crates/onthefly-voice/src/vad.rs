//! The speech detector: Silero VAD run in plain Rust.
//!
//! Loudness cannot tell a voice from music, so "has the user stopped
//! talking?" is answered by a small neural network trained for exactly that
//! question. The network is Silero VAD 5.1.2 (MIT licence, see
//! `assets/silero-vad-LICENSE.txt`), in the GGML conversion published for
//! whisper.cpp. Its 885 kB of weights are compiled into the binary, so there
//! is nothing to download.
//!
//! whisper.cpp can run this model too, but only over a finished clip: every
//! call clears the network's memory. Listening needs the opposite, a detector
//! fed 32 ms at a time that remembers what it heard, so the forward pass is
//! written out here (a 4-frame spectrum, four small convolutions and one LSTM
//! cell: about 0.7 million multiply-adds per 32 ms). The unit tests check it
//! against whisper.cpp's own output for the same audio.

use crate::audio::{StreamResampler, WHISPER_SAMPLE_RATE};

/// The weights, as published in `ggml-org/whisper-vad` on Hugging Face.
static MODEL_BYTES: &[u8] = include_bytes!("../assets/ggml-silero-v5.1.2.bin");

/// Where the embedded file came from, pinned like the Whisper models are.
#[cfg(test)]
pub(crate) const MODEL_URL: &str = "https://huggingface.co/ggml-org/whisper-vad/resolve/9ffd54a1e1ee413ddf265af9913beaf518d1639b/ggml-silero-v5.1.2.bin";
#[cfg(test)]
pub(crate) const MODEL_SHA256: &str = "29940d98d42b91fbd05ce489f3ecf7c72f0a42f027e4875919a28fb4c04ea2cf";

/// Samples the network takes per step: 32 ms at 16 kHz.
pub(crate) const CHUNK: usize = 512;
/// Samples of the previous chunk it sees again in front of each new one.
const CONTEXT: usize = 64;
const FFT: usize = 256;
const HOP: usize = 128;
const BINS: usize = FFT / 2 + 1;
const FRAMES: usize = (CONTEXT + CHUNK + CONTEXT - FFT) / HOP + 1;
const HIDDEN: usize = 128;
/// Encoder layers as (inputs, outputs, stride); every kernel is 3 wide.
const LAYERS: [(usize, usize, usize); 4] = [(BINS, 128, 1), (128, 64, 2), (64, 64, 2), (64, HIDDEN, 1)];
const KERNEL: usize = 3;

const GGML_MAGIC: u32 = 0x6767_6d6c;

struct Conv {
    /// `[output][tap][input]`, so each tap is one dot product.
    weight: Vec<f32>,
    bias: Vec<f32>,
    inputs: usize,
    stride: usize,
}

struct Model {
    /// `[2 * BINS][FFT]`: the real parts' filters, then the imaginary parts'.
    stft: Vec<f32>,
    encoder: Vec<Conv>,
    /// `[4 * HIDDEN][HIDDEN]`, gates in the order input, forget, cell, output.
    lstm_input: Vec<f32>,
    lstm_hidden: Vec<f32>,
    /// The two LSTM biases, already added together.
    lstm_bias: Vec<f32>,
    out_weight: Vec<f32>,
    out_bias: f32,
}

/// A little-endian reader over the model file that fails instead of panicking.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).filter(|end| *end <= self.bytes.len()).ok_or("the speech-detector model is cut short")?;
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }

    fn i32(&mut self) -> Result<i32, String> {
        let b = self.take(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn done(&self) -> bool {
        self.at >= self.bytes.len()
    }
}

/// IEEE half precision to single.
fn half_to_f32(h: u16) -> f32 {
    let sign = ((h as u32) & 0x8000) << 16;
    let exponent = ((h >> 10) & 0x1f) as u32;
    let fraction = (h & 0x3ff) as u32;
    let bits = match (exponent, fraction) {
        (0, 0) => sign,
        (0, _) => {
            // Subnormal: shift the fraction up until its top bit is set.
            let shift = fraction.leading_zeros() - 21;
            sign | ((113 - shift) << 23) | ((fraction << shift) & 0x3ff) << 13
        }
        (0x1f, _) => sign | 0x7f80_0000 | (fraction << 13),
        _ => sign | ((exponent + 112) << 23) | (fraction << 13),
    };
    f32::from_bits(bits)
}

impl Model {
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let mut r = Reader { bytes, at: 0 };
        if r.i32()? as u32 != GGML_MAGIC {
            return Err("the speech-detector model is not a GGML file".into());
        }
        let name_len = usize::try_from(r.i32()?).map_err(|_| "bad model header")?;
        r.take(name_len)?;
        let _version = (r.i32()?, r.i32()?, r.i32()?);
        let header = [r.i32()?, r.i32()?, r.i32()?];
        if header != [CHUNK as i32, CONTEXT as i32, LAYERS.len() as i32] {
            return Err(format!("unexpected speech-detector layout {header:?}"));
        }
        for (inputs, outputs, _) in LAYERS {
            let layer = [r.i32()?, r.i32()?, r.i32()?];
            if layer != [inputs as i32, outputs as i32, KERNEL as i32] {
                return Err(format!("unexpected speech-detector layer {layer:?}"));
            }
        }
        let tail = [r.i32()?, r.i32()?, r.i32()?, r.i32()?];
        if tail != [HIDDEN as i32, HIDDEN as i32, HIDDEN as i32, 1] {
            return Err(format!("unexpected speech-detector decoder {tail:?}"));
        }

        let mut tensors = std::collections::HashMap::<String, Vec<f32>>::new();
        while !r.done() {
            let (dims, name_len, kind) = (r.i32()?, r.i32()?, r.i32()?);
            let mut count = 1usize;
            for _ in 0..dims.clamp(0, 4) {
                count = count.saturating_mul(usize::try_from(r.i32()?).map_err(|_| "bad tensor shape")?);
            }
            let name = String::from_utf8_lossy(r.take(usize::try_from(name_len).map_err(|_| "bad tensor name")?)?).into_owned();
            let values = match kind {
                0 => r.take(count.saturating_mul(4))?.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect(),
                1 => r.take(count.saturating_mul(2))?.as_chunks::<2>().0.iter().map(|b| half_to_f32(u16::from_le_bytes(*b))).collect(),
                other => return Err(format!("unsupported tensor type {other} in the speech-detector model")),
            };
            tensors.insert(name, values);
        }
        let mut tensor = |name: &str, len: usize| {
            tensors.remove(name).filter(|t| t.len() == len).ok_or_else(|| format!("the speech-detector model has no usable \"{name}\""))
        };

        let stft = tensor("_model.stft.forward_basis_buffer", 2 * BINS * FFT)?;
        let mut encoder = Vec::with_capacity(LAYERS.len());
        for (i, (inputs, outputs, stride)) in LAYERS.into_iter().enumerate() {
            // Stored as [output][input][tap]; regroup so a tap is contiguous.
            let stored = tensor(&format!("_model.encoder.{i}.reparam_conv.weight"), outputs * inputs * KERNEL)?;
            let mut weight = vec![0.0; stored.len()];
            for o in 0..outputs {
                for c in 0..inputs {
                    for k in 0..KERNEL {
                        weight[(o * KERNEL + k) * inputs + c] = stored[(o * inputs + c) * KERNEL + k];
                    }
                }
            }
            let bias = tensor(&format!("_model.encoder.{i}.reparam_conv.bias"), outputs)?;
            encoder.push(Conv { weight, bias, inputs, stride });
        }
        let lstm_input = tensor("_model.decoder.rnn.weight_ih", 4 * HIDDEN * HIDDEN)?;
        let lstm_hidden = tensor("_model.decoder.rnn.weight_hh", 4 * HIDDEN * HIDDEN)?;
        let mut lstm_bias = tensor("_model.decoder.rnn.bias_ih", 4 * HIDDEN)?;
        for (sum, other) in lstm_bias.iter_mut().zip(tensor("_model.decoder.rnn.bias_hh", 4 * HIDDEN)?) {
            *sum += other;
        }
        let out_weight = tensor("_model.decoder.decoder.2.weight", HIDDEN)?;
        let out_bias = tensor("_model.decoder.decoder.2.bias", 1)?[0];
        Ok(Self { stft, encoder, lstm_input, lstm_hidden, lstm_bias, out_weight, out_bias })
    }
}

/// Eight running sums, so the compiler can use vector instructions.
#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut lanes = [0.0f32; 8];
    let ((a8, a_rest), (b8, b_rest)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    let mut rest: f32 = a_rest.iter().zip(b_rest).map(|(x, y)| x * y).sum();
    for (x, y) in a8.iter().zip(b8) {
        for i in 0..8 {
            lanes[i] += x[i] * y[i];
        }
    }
    for lane in lanes {
        rest += lane;
    }
    rest
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// What stands in front of each chunk when it enters the network.
#[derive(Clone, Copy, PartialEq)]
enum Lead {
    /// The end of the previous chunk, as the model was trained.
    Previous,
    /// The chunk's own start mirrored, which is what whisper.cpp does. Only
    /// used to compare the two implementations.
    #[cfg(test)]
    Mirror,
}

/// The network plus its memory of the audio so far.
pub(crate) struct Detector {
    model: Model,
    lead: Lead,
    context: [f32; CONTEXT],
    hidden: [f32; HIDDEN],
    cell: [f32; HIDDEN],
    // Working space, kept so a step allocates nothing.
    padded: [f32; CONTEXT + CHUNK + CONTEXT],
    a: Vec<f32>,
    b: Vec<f32>,
    gates: [f32; 4 * HIDDEN],
}

impl Detector {
    pub fn new() -> Result<Self, String> {
        Self::from_bytes(MODEL_BYTES)
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let model = Model::parse(bytes)?;
        let widest = FRAMES * LAYERS.iter().map(|(inputs, outputs, _)| *inputs.max(outputs)).max().unwrap_or(BINS);
        Ok(Self {
            model,
            lead: Lead::Previous,
            context: [0.0; CONTEXT],
            hidden: [0.0; HIDDEN],
            cell: [0.0; HIDDEN],
            padded: [0.0; CONTEXT + CHUNK + CONTEXT],
            a: vec![0.0; widest],
            b: vec![0.0; widest],
            gates: [0.0; 4 * HIDDEN],
        })
    }

    /// Probability (0 to 1) that the next 32 ms of 16 kHz audio is a voice.
    pub fn step(&mut self, chunk: &[f32; CHUNK]) -> f32 {
        // Lead-in, the chunk, then its end mirrored.
        match self.lead {
            Lead::Previous => self.padded[..CONTEXT].copy_from_slice(&self.context),
            #[cfg(test)]
            Lead::Mirror => (0..CONTEXT).for_each(|i| self.padded[i] = chunk[CONTEXT - i]),
        }
        self.padded[CONTEXT..CONTEXT + CHUNK].copy_from_slice(chunk);
        for i in 0..CONTEXT {
            self.padded[CONTEXT + CHUNK + i] = chunk[CHUNK - 2 - i];
        }
        self.context.copy_from_slice(&chunk[CHUNK - CONTEXT..]);

        // Magnitude spectrum of four overlapping frames, laid out [frame][bin].
        let model = &self.model;
        for t in 0..FRAMES {
            let frame = &self.padded[t * HOP..t * HOP + FFT];
            for bin in 0..BINS {
                let re = dot(&model.stft[bin * FFT..(bin + 1) * FFT], frame);
                let im = dot(&model.stft[(BINS + bin) * FFT..(BINS + bin + 1) * FFT], frame);
                self.a[t * BINS + bin] = (re * re + im * im).sqrt();
            }
        }

        // Four convolutions with ReLU, narrowing four frames down to one.
        let (mut input, mut output) = (&mut self.a, &mut self.b);
        let mut frames = FRAMES;
        for conv in &model.encoder {
            let outputs = conv.bias.len();
            let frames_out = (frames - 1) / conv.stride + 1;
            for t in 0..frames_out {
                for o in 0..outputs {
                    let mut sum = conv.bias[o];
                    for k in 0..KERNEL {
                        // One frame of zero padding on each side.
                        let Some(source) = (t * conv.stride + k).checked_sub(1).filter(|s| *s < frames) else { continue };
                        let taps = &conv.weight[(o * KERNEL + k) * conv.inputs..(o * KERNEL + k + 1) * conv.inputs];
                        sum += dot(taps, &input[source * conv.inputs..(source + 1) * conv.inputs]);
                    }
                    output[t * outputs + o] = sum.max(0.0);
                }
            }
            frames = frames_out;
            std::mem::swap(&mut input, &mut output);
        }
        let features = &input[..HIDDEN];

        // One LSTM step.
        for (row, gate) in self.gates.iter_mut().enumerate() {
            let span = row * HIDDEN..(row + 1) * HIDDEN;
            *gate = model.lstm_bias[row] + dot(&model.lstm_input[span.clone()], features) + dot(&model.lstm_hidden[span], &self.hidden);
        }
        let mut logit = model.out_bias;
        for j in 0..HIDDEN {
            let input_gate = sigmoid(self.gates[j]);
            let forget_gate = sigmoid(self.gates[HIDDEN + j]);
            let candidate = self.gates[2 * HIDDEN + j].tanh();
            let output_gate = sigmoid(self.gates[3 * HIDDEN + j]);
            self.cell[j] = forget_gate * self.cell[j] + input_gate * candidate;
            self.hidden[j] = output_gate * self.cell[j].tanh();
            logit += model.out_weight[j] * self.hidden[j].max(0.0);
        }
        sigmoid(logit)
    }
}

/// Can the detector be used? Worked out once; the model it loads to find
/// out is freed again straight away.
pub(crate) fn availability() -> &'static Result<(), String> {
    static AVAILABLE: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    AVAILABLE.get_or_init(|| Detector::new().map(drop))
}

/// A chunk at least this likely to be a voice starts (or continues) speech.
const VOICE_PROBABILITY: f32 = 0.5;
/// Once someone is speaking, a chunk this likely still counts: the quiet tail
/// of a word scores lower than its start.
const VOICE_PROBABILITY_HELD: f32 = 0.35;
/// Voiced chunks (32 ms each) needed before it counts as someone speaking.
/// Shorter bursts are coughs, clicks and the odd note of music.
const ONSET_CHUNKS: u32 = 5;
/// Unvoiced chunks in a row that cancel a burst which has not got that far.
const ONSET_GAP_CHUNKS: u32 = 4;
/// A voice quieter than this (RMS, of 1.0; about -46 dBFS) is too far from
/// the microphone to be the person using it.
const VOICE_FLOOR_RMS: f32 = 0.005;
/// A voice this much quieter than the speaker's own level is someone else:
/// a television, a singer in the music, a colleague across the room. A
/// quarter is 12 dB, which a person's own words stay well within.
const OTHER_VOICE_RATIO: f32 = 0.25;
/// How fast the remembered speaking level falls back, per chunk. It halves
/// in about nine seconds.
const LEVEL_DECAY: f32 = 0.9975;
/// Audio kept in front of the first voiced chunk and behind the last, so
/// Whisper gets whole words. In seconds.
const PAD_BEFORE: f32 = 0.50;
const PAD_AFTER: f32 = 0.40;

/// Follows a stream of audio at any sample rate and keeps track of where the
/// speech in it is. All positions are in samples of that stream since the
/// tracker was made.
pub(crate) struct SpeechTracker {
    detector: Detector,
    resampler: StreamResampler,
    rate: u32,
    /// 16 kHz audio waiting for a whole chunk.
    waiting: Vec<f32>,
    /// Chunks run through the detector so far.
    chunks: u64,
    /// Voiced chunks in the burst being weighed.
    burst: u32,
    gap: u32,
    /// Loudness of each chunk since the burst began (0 where there was no
    /// voice), and which chunk that was. At most a recording's worth.
    voiced: Vec<f32>,
    voiced_from: u64,
    /// Enough voice has arrived to be someone speaking.
    heard: bool,
    /// How loud the speaker is: follows the louder voiced chunks.
    level: f32,
    level_peak: f32,
    /// End of the last chunk of the speaker's voice.
    voice_end: u64,
    /// The previous chunk was a voice.
    previous_voiced: bool,
    /// How loud the speaker was in the request before this one (0 if not
    /// known). A new voice much quieter than that does not start a request.
    reference: f32,
    /// Highest probability seen, for diagnostics.
    peak_probability: f32,
}

impl SpeechTracker {
    pub fn new(sample_rate: u32) -> Result<Self, String> {
        Ok(Self::with_detector(Detector::new()?, sample_rate))
    }

    /// Tell the tracker how loud the speaker was a moment ago, as reported
    /// by [`SpeechTracker::speaker_level`] for the previous request.
    pub fn expect_level(&mut self, level: f32) {
        self.reference = level.max(0.0);
    }

    /// How loud the speaker in this stream is (RMS, of 1.0); `None` before
    /// any speech.
    pub fn speaker_level(&self) -> Option<f32> {
        self.heard.then_some(self.level_peak)
    }

    fn with_detector(detector: Detector, sample_rate: u32) -> Self {
        Self {
            detector,
            resampler: StreamResampler::new(sample_rate, WHISPER_SAMPLE_RATE),
            rate: sample_rate.max(1),
            waiting: Vec::with_capacity(CHUNK * 8),
            chunks: 0,
            burst: 0,
            gap: 0,
            voiced: Vec::new(),
            voiced_from: 0,
            heard: false,
            level: 0.0,
            level_peak: 0.0,
            voice_end: 0,
            previous_voiced: false,
            reference: 0.0,
            peak_probability: 0.0,
        }
    }

    /// Position in the stream of the start of 16 kHz chunk number `chunk`.
    fn position(&self, chunk: u64) -> u64 {
        chunk * CHUNK as u64 * self.rate as u64 / WHISPER_SAMPLE_RATE as u64
    }

    /// Take the next stretch of the stream (any length).
    pub fn push(&mut self, samples: &[f32]) {
        self.resampler.push(samples, &mut self.waiting);
        let mut used = 0;
        while let Some(chunk) = self.waiting[used..].first_chunk::<CHUNK>() {
            let probability = self.detector.step(chunk);
            let mean = chunk.iter().sum::<f32>() / CHUNK as f32;
            let loudness = (chunk.iter().map(|s| (s - mean) * (s - mean)).sum::<f32>() / CHUNK as f32).sqrt();
            used += CHUNK;
            self.note(probability, loudness);
        }
        self.waiting.drain(..used);
    }

    fn note(&mut self, probability: f32, loudness: f32) {
        let index = self.chunks;
        self.chunks += 1;
        self.peak_probability = self.peak_probability.max(probability);
        let threshold = if self.heard { VOICE_PROBABILITY_HELD } else { VOICE_PROBABILITY };
        let floor = if self.heard { VOICE_FLOOR_RMS } else { VOICE_FLOOR_RMS.max(self.reference * OTHER_VOICE_RATIO) };
        let voiced = probability >= threshold && loudness >= floor;
        let previous_voiced = std::mem::replace(&mut self.previous_voiced, voiced);

        self.level *= LEVEL_DECAY;
        if voiced && loudness > self.level {
            // Rise quickly, but not on one loud chunk alone.
            self.level = if self.level == 0.0 { loudness } else { self.level + 0.5 * (loudness - self.level) };
            self.level_peak = self.level_peak.max(self.level);
        }
        if self.burst > 0 || self.heard {
            self.voiced.push(if voiced { loudness } else { 0.0 });
        }

        if self.heard {
            // Two voiced chunks in a row: single ones are mostly notes of
            // music, and would keep a finished request open.
            if voiced && previous_voiced && loudness >= self.level * OTHER_VOICE_RATIO {
                self.voice_end = self.position(index + 1);
            }
        } else if voiced {
            if self.burst == 0 {
                self.voiced_from = index;
                self.voiced.push(loudness);
            }
            self.burst += 1;
            self.gap = 0;
            if self.burst >= ONSET_CHUNKS {
                self.heard = true;
                self.voice_end = self.position(index + 1);
            }
        } else if self.burst > 0 {
            self.gap += 1;
            if self.gap >= ONSET_GAP_CHUNKS {
                self.burst = 0;
                self.level = 0.0;
                self.level_peak = 0.0;
                self.voiced.clear();
            }
        }
    }

    /// Has enough voice arrived to be someone speaking?
    pub fn heard_speech(&self) -> bool {
        self.heard
    }

    /// Where a burst of voice too short to count yet began, if one is in
    /// progress.
    pub fn possible_start(&self) -> Option<u64> {
        (!self.heard && self.burst > 0).then(|| self.position(self.voiced_from))
    }

    /// End of the speaker's last word so far, or `None` before any speech.
    pub fn voice_end(&self) -> Option<u64> {
        self.heard.then_some(self.voice_end)
    }

    /// The part of the stream worth transcribing: from a little before the
    /// speaker began to a little after their last word. A quieter voice
    /// that was there before them is left out.
    pub fn speech_span(&self) -> Option<(u64, u64)> {
        if !self.heard {
            return None;
        }
        let strong = self.level_peak * OTHER_VOICE_RATIO;
        // The first place where the voice at the speaker's level sets in:
        // three such chunks within six.
        let first = (0..self.voiced.len())
            .find(|i| self.voiced[*i] >= strong && self.voiced[*i..].iter().take(6).filter(|l| **l >= strong).count() >= 3)
            .unwrap_or(0);
        let start = self.position(self.voiced_from + first as u64);
        let rate = self.rate as f32;
        let end = self.voice_end.max(start) + (PAD_AFTER * rate) as u64;
        Some((start.saturating_sub((PAD_BEFORE * rate) as u64), end))
    }

    /// Highest voice probability so far, 0 to 1.
    #[cfg(test)]
    pub fn peak_probability(&self) -> f32 {
        self.peak_probability
    }
}

/// Where the speech is in a finished 16 kHz clip, as a sample range; `None`
/// when there is no voice in it.
pub(crate) fn speech_span(samples: &[f32]) -> Result<Option<(usize, usize)>, String> {
    let mut tracker = SpeechTracker::new(WHISPER_SAMPLE_RATE)?;
    tracker.push(samples);
    // The last few milliseconds do not fill a chunk; pad them out.
    let rest = tracker.waiting.len();
    if rest > 0 {
        tracker.push(&vec![0.0; CHUNK - rest]);
    }
    Ok(tracker.speech_span().map(|(start, end)| ((start as usize).min(samples.len()), (end as usize).min(samples.len()))))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    /// A stand-in for a voice that needs no recording: a buzz at a wandering
    /// pitch shaped by three moving vowel resonances, in syllables.
    pub(crate) fn voice_like(rate: u32, secs: f32) -> Vec<f32> {
        let n = (rate as f32 * secs) as usize;
        let dt = 1.0 / rate as f32;
        let mut phase = 0.0f32;
        let mut filters = [[0.0f32; 2]; 3];
        let vowels: [[f32; 3]; 5] = [[730.0, 1090.0, 2440.0], [270.0, 2290.0, 3010.0], [300.0, 870.0, 2240.0], [530.0, 1840.0, 2480.0], [570.0, 840.0, 2410.0]];
        let mut out = Vec::with_capacity(n);
        let mut noise = 0x2545_f491u32;
        for i in 0..n {
            let t = i as f32 * dt;
            let syllable = (t / 0.22).floor() as usize;
            let within = (t / 0.22).fract();
            let envelope = (within * std::f32::consts::PI).sin().powf(0.6);
            let pitch = 125.0 + 25.0 * (t * 2.1).sin() + 10.0 * (syllable % 3) as f32;
            phase += pitch * dt;
            if phase >= 1.0 {
                phase -= 1.0;
            }
            // A glottal-ish pulse: sharp fall, slow rise.
            let mut source = if phase < 0.1 { 1.0 - phase * 20.0 } else { -1.0 + (phase - 0.1) * 2.2 };
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            source += 0.05 * ((noise >> 9) as f32 / 4_194_304.0 - 1.0);
            let (from, to) = (vowels[syllable % 5], vowels[(syllable + 1) % 5]);
            let mut sample = 0.0;
            for (f, state) in filters.iter_mut().enumerate() {
                let freq = from[f] + (to[f] - from[f]) * within;
                let r = (-std::f32::consts::PI * (60.0 + 40.0 * f as f32) * dt).exp();
                let a1 = 2.0 * r * (2.0 * std::f32::consts::PI * freq * dt).cos();
                let y = source * (1.0 - r) + a1 * state[0] - r * r * state[1];
                state[1] = state[0];
                state[0] = y;
                sample += y / (1 + f) as f32;
            }
            out.push(sample * envelope * 2.0);
        }
        let peak = out.iter().fold(0.0f32, |p, s| p.max(s.abs())).max(1e-6);
        out.iter().map(|s| s / peak * 0.3).collect()
    }

    /// Chords with a beat: the kind of sound that must not count as a voice.
    pub(crate) fn music_like(rate: u32, secs: f32) -> Vec<f32> {
        let n = (rate as f32 * secs) as usize;
        let chords: [[f32; 3]; 4] = [[261.6, 329.6, 392.0], [220.0, 261.6, 329.6], [174.6, 220.0, 261.6], [196.0, 246.9, 293.7]];
        let mut noise = 0x9e37_79b9u32;
        (0..n)
            .map(|i| {
                let t = i as f32 / rate as f32;
                let chord = chords[(t / 2.0) as usize % 4];
                let mut s = 0.0;
                for (k, f) in chord.iter().enumerate() {
                    for harmonic in 1..=4 {
                        s += (2.0 * std::f32::consts::PI * f * harmonic as f32 * t + k as f32).sin() / (harmonic * harmonic) as f32;
                    }
                }
                let beat = (t / 0.5).fract();
                let kick = (2.0 * std::f32::consts::PI * 60.0 * t).sin() * (-beat * 18.0).exp() * 2.0;
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let hat = ((noise >> 9) as f32 / 4_194_304.0 - 1.0) * (-((t / 0.25).fract()) * 40.0).exp() * 0.5;
                (s * 0.25 + kick + hat) * 0.12
            })
            .collect()
    }

    fn probabilities(detector: &mut Detector, samples: &[f32]) -> Vec<f32> {
        samples.chunks_exact(CHUNK).map(|chunk| detector.step(chunk.try_into().unwrap())).collect()
    }

    #[test]
    fn embedded_model_is_the_pinned_file() {
        let digest = Sha256::digest(MODEL_BYTES);
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, MODEL_SHA256, "assets/ggml-silero-v5.1.2.bin is not the file at {MODEL_URL}");
        assert!(MODEL_BYTES.len() < 2_000_000);
        assert!(include_str!("../assets/silero-vad-LICENSE.txt").contains("MIT License"));
    }

    #[test]
    fn half_floats_convert() {
        assert_eq!(half_to_f32(0x0000), 0.0);
        assert_eq!(half_to_f32(0x3c00), 1.0);
        assert_eq!(half_to_f32(0xc000), -2.0);
        assert_eq!(half_to_f32(0x3555), 0.333_251_95);
        assert_eq!(half_to_f32(0x0001), 5.960_464_5e-8);
        assert_eq!(half_to_f32(0x7c00), f32::INFINITY);
    }

    #[test]
    fn damaged_models_are_refused_not_run() {
        assert!(Detector::from_bytes(b"").is_err());
        assert!(Detector::from_bytes(b"not a model at all").is_err());
        assert!(Detector::from_bytes(&MODEL_BYTES[..MODEL_BYTES.len() / 2]).is_err());
        let mut wrong_shape = MODEL_BYTES.to_vec();
        wrong_shape[30] ^= 0x40;
        assert!(Detector::from_bytes(&wrong_shape).is_err());
    }

    /// The forward pass here against whisper.cpp's, on the same audio.
    #[test]
    fn agrees_with_whisper_cpp() {
        whisper_rs::install_logging_hooks();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vad.bin");
        std::fs::write(&path, MODEL_BYTES).unwrap();
        let mut params = whisper_rs::WhisperVadContextParams::new();
        params.set_n_threads(1);
        let mut reference = whisper_rs::WhisperVadContext::new(path.to_str().unwrap(), params).unwrap();

        let mut audio = voice_like(16_000, 3.0);
        audio.extend(music_like(16_000, 2.0));
        audio.extend(vec![0.0; 8_000]);
        audio.extend(voice_like(16_000, 1.0));
        audio.truncate(audio.len() / CHUNK * CHUNK);
        reference.detect_speech(&audio).unwrap();
        let expected = reference.probabilities().to_vec();

        let mut detector = Detector::new().unwrap();
        detector.lead = Lead::Mirror;
        let got = probabilities(&mut detector, &audio);
        assert_eq!(got.len(), expected.len());
        let worst = got.iter().zip(&expected).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        // whisper.cpp rounds the convolution inputs to half precision.
        assert!(worst < 0.02, "largest difference {worst}\n ours {got:?}\n theirs {expected:?}");
        assert!(expected.iter().any(|p| *p > 0.5) && expected.iter().any(|p| *p < 0.1), "the comparison must cover both ends");
    }

    #[test]
    fn hears_a_voice_but_not_music_noise_or_silence() {
        let mut tracker = SpeechTracker::new(16_000).unwrap();
        tracker.push(&music_like(16_000, 30.0));
        assert!(!tracker.heard_speech(), "music counted as speech (peak {})", tracker.peak_probability());

        let mut noise = 0x1234_5678u32;
        let hiss: Vec<f32> = (0..16_000 * 10)
            .map(|_| {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((noise >> 9) as f32 / 4_194_304.0 - 1.0) * 0.1
            })
            .collect();
        let mut tracker = SpeechTracker::new(16_000).unwrap();
        tracker.push(&hiss);
        tracker.push(&vec![0.0; 16_000 * 5]);
        assert!(!tracker.heard_speech(), "noise counted as speech (peak {})", tracker.peak_probability());

        let mut tracker = SpeechTracker::new(16_000).unwrap();
        tracker.push(&voice_like(16_000, 2.0));
        assert!(tracker.heard_speech(), "voice missed (peak {})", tracker.peak_probability());
    }

    #[test]
    fn finds_the_pause_after_speech_over_music() {
        // 1 s of music, 2 s of voice over it, then 2 s of music only.
        let rate = 16_000;
        let mut audio = music_like(rate, 5.0);
        for (i, v) in voice_like(rate, 2.0).into_iter().enumerate() {
            audio[rate as usize + i] += v;
        }
        let mut tracker = SpeechTracker::new(rate).unwrap();
        // Uneven pieces, as `activity()` would hand them over.
        let mut at = 0;
        for size in [512usize, 1_600, 37, 4_800, 1_024, 333].iter().cycle() {
            let end = (at + size).min(audio.len());
            tracker.push(&audio[at..end]);
            at = end;
            if at == audio.len() {
                break;
            }
        }
        let end = tracker.voice_end().expect("speech over music was missed") as f32 / rate as f32;
        assert!((2.6..=3.3).contains(&end), "the voice ended at 3.0 s, the tracker says {end}");
        let (from, to) = tracker.speech_span().unwrap();
        assert!(from as f32 / (rate as f32) < 1.2 && to as f32 / rate as f32 > 3.0, "{from}..{to}");
    }

    #[test]
    fn a_much_quieter_voice_is_someone_else() {
        let voice = voice_like(16_000, 2.0);
        let quiet: Vec<f32> = voice.iter().map(|s| s * 0.1).collect();

        // Nothing known about the speaker: any voice starts a request.
        let mut tracker = SpeechTracker::new(16_000).unwrap();
        tracker.push(&quiet);
        assert!(tracker.heard_speech());

        // The speaker was this loud a moment ago: a voice 20 dB below is
        // the television, and their own voice still gets through.
        let level = {
            let mut first = SpeechTracker::new(16_000).unwrap();
            first.push(&voice);
            first.speaker_level().unwrap()
        };
        let mut tracker = SpeechTracker::new(16_000).unwrap();
        tracker.expect_level(level);
        tracker.push(&quiet);
        assert!(!tracker.heard_speech());
        tracker.push(&voice);
        assert!(tracker.heard_speech());

        // And once they have spoken, the quiet voice does not keep the
        // request open, nor is it part of what gets transcribed.
        let mut tracker = SpeechTracker::new(16_000).unwrap();
        tracker.push(&quiet);
        tracker.push(&voice);
        tracker.push(&quiet);
        let end = tracker.voice_end().unwrap() as f32 / 16_000.0;
        assert!((3.6..=4.2).contains(&end), "the speaker stopped at 4.0 s, the tracker says {end}");
        let (from, to) = tracker.speech_span().unwrap();
        assert!((1.5..=2.1).contains(&(from as f32 / 16_000.0)) && (4.0..=4.7).contains(&(to as f32 / 16_000.0)), "{from}..{to}");

        // A voice too faint to be at the microphone at all never counts.
        let mut tracker = SpeechTracker::new(16_000).unwrap();
        tracker.push(&voice.iter().map(|s| s * 0.01).collect::<Vec<_>>());
        assert!(!tracker.heard_speech());
    }

    #[test]
    fn piecewise_feeding_gives_the_same_answer_as_all_at_once() {
        let audio = voice_like(16_000, 2.0);
        let mut whole = SpeechTracker::new(16_000).unwrap();
        whole.push(&audio);
        let mut pieces = SpeechTracker::new(16_000).unwrap();
        audio.chunks(700).for_each(|piece| pieces.push(piece));
        assert_eq!(whole.voice_end(), pieces.voice_end());
        assert_eq!(whole.speech_span(), pieces.speech_span());
        assert_eq!(whole.peak_probability(), pieces.peak_probability());
    }

    #[test]
    fn other_sample_rates_are_resampled_on_the_way_in() {
        for rate in [48_000u32, 44_100, 8_000] {
            let mut audio = vec![0.0; rate as usize];
            audio.extend(voice_like(rate, 2.0));
            audio.extend(vec![0.0; rate as usize * 2]);
            let mut tracker = SpeechTracker::new(rate).unwrap();
            audio.chunks(rate as usize / 100 * 3).for_each(|piece| tracker.push(piece));
            let end = tracker.voice_end().unwrap_or_else(|| panic!("{rate} Hz: voice missed")) as f32 / rate as f32;
            assert!((2.6..=3.3).contains(&end), "{rate} Hz: the voice ended at 3.0 s, the tracker says {end}");
            let (from, _) = tracker.speech_span().unwrap();
            assert!((0.5..=1.2).contains(&(from as f32 / rate as f32)), "{rate} Hz: span starts at {from}");
        }
    }

    #[test]
    fn finished_clips() {
        assert_eq!(speech_span(&[]).unwrap(), None);
        assert_eq!(speech_span(&vec![0.0; 16_000 * 3]).unwrap(), None);
        assert_eq!(speech_span(&music_like(16_000, 5.0)).unwrap(), None);
        let mut clip = vec![0.0; 32_000];
        clip.extend(voice_like(16_000, 1.5));
        clip.extend(vec![0.0; 32_100]);
        let (from, to) = speech_span(&clip).unwrap().unwrap();
        assert!((24_000..=33_000).contains(&from) && (56_000..=64_000).contains(&to), "{from}..{to}");
    }
}
