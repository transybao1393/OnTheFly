//! Small, dependency-free audio helpers: resampling to Whisper's 16 kHz and
//! the energy gate that keeps silence away from the model.

/// Sample rate Whisper expects.
pub const WHISPER_SAMPLE_RATE: u32 = 16_000;

/// Recordings shorter than this are treated as an accidental key tap.
pub const MIN_SPEECH_SECS: f32 = 0.3;

/// Zero crossings of the sinc kernel on each side of the centre.
const SINC_ZEROS: f64 = 6.0;

/// Resample mono audio with a Hann-windowed sinc kernel. When downsampling the
/// kernel doubles as the anti-aliasing low-pass filter.
pub fn resample(input: &[f32], from_hz: u32, to_hz: u32) -> Vec<f32> {
    if from_hz == to_hz || input.is_empty() || from_hz == 0 || to_hz == 0 {
        return input.to_vec();
    }
    let ratio = to_hz as f64 / from_hz as f64;
    // Cut-off as a fraction of the input sample rate, a little under the
    // lower of the two Nyquist limits.
    let fc = 0.5 * ratio.min(1.0) * 0.92;
    let half_width = SINC_ZEROS / (2.0 * fc);
    let out_len = (input.len() as f64 * ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    let last = input.len() as isize - 1;

    for n in 0..out_len {
        let t = n as f64 / ratio;
        let lo = ((t - half_width).ceil() as isize).max(0);
        let hi = ((t + half_width).floor() as isize).min(last);
        let mut acc = 0.0f64;
        let mut weight_sum = 0.0f64;
        for i in lo..=hi {
            let d = i as f64 - t;
            let x = 2.0 * std::f64::consts::PI * fc * d;
            let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
            let window = 0.5 * (1.0 + (std::f64::consts::PI * d / half_width).cos());
            let w = sinc * window;
            acc += w * input[i as usize] as f64;
            weight_sum += w;
        }
        // Normalising by the weight sum keeps unity gain at DC, including at
        // the edges where the kernel is truncated.
        out.push(if weight_sum.abs() > 1e-9 { (acc / weight_sum) as f32 } else { 0.0 });
    }
    out
}

/// [`resample`] for audio that arrives piece by piece: the same filter, with
/// its coefficients worked out once, so each output sample costs one short
/// dot product. Used to feed the speech detector while recording.
pub(crate) struct StreamResampler {
    /// Input samples to advance per `phases` output samples.
    step: u64,
    /// Distinct positions an output sample can take between two inputs.
    phases: u64,
    /// Filter coefficients, `width` per phase. Empty when the rates match.
    taps: Vec<f32>,
    width: usize,
    /// Input index (relative to the output position) of the first tap.
    first_tap: i64,
    /// Input not yet fully used; `history[0]` is input sample `base`.
    history: Vec<f32>,
    base: i64,
    /// Output samples produced so far.
    produced: u64,
}

impl StreamResampler {
    pub fn new(from_hz: u32, to_hz: u32) -> Self {
        let mut this = Self { step: 1, phases: 1, taps: Vec::new(), width: 0, first_tap: 0, history: Vec::new(), base: 0, produced: 0 };
        if from_hz == to_hz || from_hz == 0 || to_hz == 0 {
            return this;
        }
        let gcd = {
            let (mut a, mut b) = (from_hz as u64, to_hz as u64);
            while b != 0 {
                (a, b) = (b, a % b);
            }
            a
        };
        this.step = from_hz as u64 / gcd;
        this.phases = to_hz as u64 / gcd;
        let ratio = to_hz as f64 / from_hz as f64;
        let fc = 0.5 * ratio.min(1.0) * 0.92;
        let half_width = SINC_ZEROS / (2.0 * fc);
        let reach = half_width.ceil() as i64;
        this.first_tap = 1 - reach;
        this.width = (2 * reach) as usize;
        this.taps = Vec::with_capacity(this.phases as usize * this.width);
        for phase in 0..this.phases {
            let offset = phase as f64 / this.phases as f64;
            let start = this.taps.len();
            let mut sum = 0.0f64;
            for tap in 0..this.width {
                let d = (this.first_tap + tap as i64) as f64 - offset;
                let x = 2.0 * std::f64::consts::PI * fc * d;
                let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                let window = if d.abs() < half_width { 0.5 * (1.0 + (std::f64::consts::PI * d / half_width).cos()) } else { 0.0 };
                sum += sinc * window;
                this.taps.push((sinc * window) as f32);
            }
            this.taps[start..].iter_mut().for_each(|w| *w = (*w as f64 / sum) as f32);
        }
        this.history.reserve(this.width * 4);
        this
    }

    /// Take the next piece of input and append whatever output it completes.
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.taps.is_empty() {
            out.extend_from_slice(input);
            return;
        }
        self.history.extend_from_slice(input);
        let available = self.base + self.history.len() as i64;
        loop {
            let position = self.produced * self.step;
            let first = (position / self.phases) as i64 + self.first_tap;
            if first + self.width as i64 > available {
                // Everything before `first` has been used for the last time.
                let spent = (first - self.base).clamp(0, self.history.len() as i64) as usize;
                self.history.drain(..spent);
                self.base += spent as i64;
                return;
            }
            let phase = (position % self.phases) as usize;
            let taps = &self.taps[phase * self.width..(phase + 1) * self.width];
            let skipped = (self.base - first).max(0) as usize;
            let from = (first - self.base).max(0) as usize;
            let mut sum: f32 = taps[skipped..].iter().zip(&self.history[from..]).map(|(w, s)| w * s).sum();
            if skipped > 0 {
                // At the very start part of the filter has nothing under it;
                // rescale what is left, as `resample` does at its edges.
                let weight: f32 = taps[skipped..].iter().sum();
                sum = if weight.abs() > 1e-6 { sum / weight } else { 0.0 };
            }
            out.push(sum);
            self.produced += 1;
        }
    }
}

/// Average interleaved frames down to one channel, appending to `out`.
/// Appends at most `room` samples and returns how many frames were consumed.
pub fn mix_to_mono<T: Copy>(interleaved: &[T], channels: usize, room: usize, out: &mut Vec<f32>, to_f32: impl Fn(T) -> f32) -> usize {
    let channels = channels.max(1);
    let frames = (interleaved.len() / channels).min(room);
    if channels == 1 {
        out.extend(interleaved[..frames].iter().map(|s| to_f32(*s)));
    } else {
        let scale = 1.0 / channels as f32;
        out.extend(interleaved.chunks_exact(channels).take(frames).map(|frame| frame.iter().map(|s| to_f32(*s)).sum::<f32>() * scale));
    }
    frames
}

/// Frame length for the energy gate: 20 ms at 16 kHz.
const GATE_FRAME: usize = 320;
/// RMS above which a frame counts as "someone is making sound" (about -50 dBFS).
const GATE_RMS: f32 = 0.003;
/// How many such frames are needed (0.12 s in total, not necessarily adjacent).
const GATE_MIN_FRAMES: usize = 6;

/// Cheap check run before the model is even loaded: is this 16 kHz mono clip
/// long enough and loud enough to possibly contain speech? Whisper invents
/// text ("Thank you.", "[BLANK_AUDIO]") when given silence, so silence never
/// reaches it.
pub fn has_speech(samples: &[f32]) -> bool {
    if (samples.len() as f32) < MIN_SPEECH_SECS * WHISPER_SAMPLE_RATE as f32 {
        return false;
    }
    // Remove any DC offset first: some microphones sit well away from zero.
    let mean = samples.iter().map(|s| *s as f64).sum::<f64>() / samples.len() as f64;
    let mean = mean as f32;
    let mut loud = 0usize;
    for frame in samples.as_chunks::<GATE_FRAME>().0 {
        let energy: f32 = frame.iter().map(|s| (s - mean) * (s - mean)).sum::<f32>() / GATE_FRAME as f32;
        if energy.sqrt() >= GATE_RMS {
            loud += 1;
            if loud >= GATE_MIN_FRAMES {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f64, rate: u32, secs: f64, amp: f32) -> Vec<f32> {
        (0..(rate as f64 * secs) as usize).map(|n| amp * (2.0 * std::f64::consts::PI * freq * n as f64 / rate as f64).sin() as f32).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn zero_crossings(x: &[f32]) -> usize {
        x.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count()
    }

    #[test]
    fn same_rate_is_a_copy() {
        let x = sine(440.0, 16_000, 0.1, 0.5);
        assert_eq!(resample(&x, 16_000, 16_000), x);
        assert!(resample(&[], 48_000, 16_000).is_empty());
    }

    #[test]
    fn downsamples_speech_band_without_changing_it() {
        for rate in [48_000u32, 44_100, 22_050, 96_000] {
            let x = sine(440.0, rate, 1.0, 0.5);
            let y = resample(&x, rate, 16_000);
            assert!((y.len() as i64 - 16_000).abs() <= 1, "{rate}: len {}", y.len());
            // Skip the edges, where the kernel is truncated.
            let mid = &y[800..15_200];
            assert!((rms(mid) - 0.5 / 2f32.sqrt()).abs() < 0.01, "{rate}: rms {}", rms(mid));
            // 440 Hz over 0.9 s crosses zero 792 times.
            let zc = zero_crossings(mid) as i64;
            assert!((zc - 792).abs() <= 2, "{rate}: {zc} crossings");
        }
    }

    #[test]
    fn rejects_frequencies_that_would_alias() {
        // 12 kHz cannot be represented at 16 kHz; without a low-pass filter it
        // would fold down to 4 kHz at full level.
        let x = sine(12_000.0, 48_000, 0.5, 0.5);
        let y = resample(&x, 48_000, 16_000);
        assert!(rms(&y[400..y.len() - 400]) < 0.01, "rms {}", rms(&y));
    }

    #[test]
    fn upsamples() {
        let x = sine(440.0, 8_000, 1.0, 0.5);
        let y = resample(&x, 8_000, 16_000);
        assert_eq!(y.len(), 16_000);
        let mid = &y[800..15_200];
        assert!((rms(mid) - 0.5 / 2f32.sqrt()).abs() < 0.01);
        assert!((zero_crossings(mid) as i64 - 792).abs() <= 2);
    }

    #[test]
    fn streaming_resampler_matches_the_whole_clip_one() {
        for rate in [48_000u32, 44_100, 22_050, 96_000, 8_000, 16_000] {
            let x = sine(440.0, rate, 1.0, 0.5);
            let expected = resample(&x, rate, 16_000);
            let mut stream = StreamResampler::new(rate, 16_000);
            let mut got = Vec::new();
            // Pieces of awkward, changing sizes.
            let mut at = 0;
            for size in [1usize, 480, 7, 1_024, 333].iter().cycle() {
                let end = (at + size).min(x.len());
                stream.push(&x[at..end], &mut got);
                at = end;
                if at == x.len() {
                    break;
                }
            }
            // The stream holds back the last few samples, waiting for what
            // comes after them.
            assert!(expected.len() - got.len() <= 16, "{rate}: {} of {}", got.len(), expected.len());
            let worst = got[400..].iter().zip(&expected[400..]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
            assert!(worst < 2e-3, "{rate}: differs by {worst}");
            let head = got[..400].iter().zip(&expected[..400]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
            assert!(head < 0.05, "{rate}: the first samples differ by {head}");
        }
    }

    #[test]
    fn mixes_channels_and_respects_the_cap() {
        let mut out = Vec::new();
        let used = mix_to_mono(&[1.0f32, 0.0, 0.5, 0.5, -1.0, 1.0], 2, 10, &mut out, |s| s);
        assert_eq!(used, 3);
        assert_eq!(out, vec![0.5, 0.5, 0.0]);

        let mut out = Vec::new();
        let used = mix_to_mono(&[i16::MAX, i16::MIN, 0, 0], 1, 2, &mut out, |s: i16| s as f32 / 32768.0);
        assert_eq!(used, 2);
        assert_eq!(out.len(), 2);
        assert!(out[0] > 0.99 && out[1] == -1.0);
    }

    #[test]
    fn gate_rejects_silence_noise_floor_and_taps() {
        assert!(!has_speech(&[]));
        assert!(!has_speech(&vec![0.0; 16_000 * 5]));
        // Too short, however loud.
        assert!(!has_speech(&sine(300.0, 16_000, 0.2, 0.5)));
        // Quiet hiss around -66 dBFS.
        let hiss: Vec<f32> = (0..32_000u32).map(|n| if n.wrapping_mul(2_654_435_761) & 0x8000 == 0 { 0.0005 } else { -0.0005 }).collect();
        assert!(!has_speech(&hiss));
        // A pure DC offset is not sound.
        assert!(!has_speech(&vec![0.2; 16_000]));
        // One 40 ms click in a second of silence.
        let mut click = vec![0.0; 16_000];
        click[8_000..8_640].copy_from_slice(&sine(1_000.0, 16_000, 0.04, 0.8));
        assert!(!has_speech(&click));
    }

    #[test]
    fn gate_accepts_speech_level_sound() {
        assert!(has_speech(&sine(300.0, 16_000, 1.0, 0.1)));
        // Half a second of quiet speech level inside silence.
        let mut clip = vec![0.0; 32_000];
        clip[10_000..18_000].copy_from_slice(&sine(250.0, 16_000, 0.5, 0.02));
        assert!(has_speech(&clip));
    }
}
