//! Push-to-talk capture. The input stream, and the thread that owns it, exist
//! only between `start` and `finish`/drop, so the microphone indicator is off
//! at every other moment.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use crate::VoiceError;
use crate::audio::mix_to_mono;
use crate::vad::SpeechTracker;

/// Longest recording kept. At 48 kHz mono f32 that is about 11 MB.
pub(crate) const MAX_RECORDING_SECS: u32 = 60;

/// How long `start` waits for the audio system to open the device.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Shared {
    /// Mono samples at the device's own rate. Resampling happens after the
    /// recording stops, off the real-time audio thread.
    samples: Vec<f32>,
    /// First error the stream reported while running, if any.
    error: Option<VoiceError>,
    /// How many audio buffers so far were loud enough to be a voice.
    loud_buffers: u32,
    /// `samples.len()` at the end of the last loud buffer.
    last_loud_at: usize,
    /// Running estimate of the room's background level.
    noise: f32,
    /// Samples dropped from the front of `samples` so far, so a position in
    /// the stream can still be found after leading silence was forgotten.
    dropped: u64,
    /// Loudest sample the microphone has delivered since it was opened.
    peak: f32,
}

/// What the open microphone is and whether anything is coming out of it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct InputLevel {
    /// The device's name as the system shows it.
    pub device: String,
    /// How much audio it has delivered since it was opened.
    pub seconds: f32,
    /// Loudest sample so far, 0.0 to 1.0. Exactly zero means the device is
    /// delivering digital silence: muted, virtual, or not really connected.
    pub peak: f32,
}

/// A microphone the system offers.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Microphone {
    pub name: String,
    /// It is the system's default input right now.
    pub default: bool,
}

/// The microphones the system offers, the default first.
pub fn microphones() -> Vec<Microphone> {
    let host = cpal::default_host();
    let name = |d: &cpal::Device| d.description().map(|d| d.to_string()).ok();
    let default = host.default_input_device().as_ref().and_then(name);
    let mut found: Vec<Microphone> = Vec::new();
    for device in host.input_devices().into_iter().flatten() {
        if let Some(name) = name(&device)
            && !found.iter().any(|m| m.name == name)
        {
            found.push(Microphone { default: default.as_deref() == Some(name.as_str()), name });
        }
    }
    found.sort_by_key(|m| !m.default);
    found
}

/// The speech detector's side of a recording. It is fed from `activity()`
/// and friends, never from the audio callback.
struct Listener {
    /// `None` when the detector could not be loaded: loudness decides then.
    tracker: Option<SpeechTracker>,
    /// How much of the stream the tracker has been given.
    fed: u64,
    /// Reused for handing fresh audio over without holding the audio lock.
    fresh: Vec<f32>,
}

/// What a recording in progress has heard so far.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Activity {
    /// Length of the recording so far.
    pub seconds: f32,
    /// Time since the speech detector last heard a voice (the whole length
    /// if it has heard none). Music and noise do not count as a voice.
    pub silence_seconds: f32,
    /// The detector has heard enough voice to be someone speaking.
    pub heard_speech: bool,
}

/// What the speech detector made of a recording.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Heard {
    /// There was no detector to ask.
    Unknown,
    /// No voice anywhere in it.
    Nothing,
    /// Speech, within this range of the samples.
    Speech(usize, usize),
}

// The loudness rules below are the fallback for when the speech detector
// cannot be used.

/// A buffer at least this loud (RMS, of 1.0), and well above the room's
/// background, counts as voice. About -42 dBFS.
const VOICE_RMS: f32 = 0.008;
/// ... and at least this many times the background level.
const VOICE_OVER_NOISE: f32 = 3.0;
/// Loud buffers needed before it counts as speech (a buffer is 10-30 ms).
const VOICE_MIN_BUFFERS: u32 = 6;

impl Shared {
    /// Called from the audio callback: keep what the microphone delivered,
    /// up to `cap` samples in all.
    fn append<T: Copy>(&mut self, data: &[T], channels: usize, cap: usize, to_f32: impl Fn(T) -> f32) {
        let room = cap.saturating_sub(self.samples.len());
        if room > 0 {
            let added = mix_to_mono(data, channels, room, &mut self.samples, to_f32);
            self.note_level(added);
        }
    }

    /// Called with the samples just appended.
    fn note_level(&mut self, added: usize) {
        if added == 0 {
            return;
        }
        let fresh = &self.samples[self.samples.len() - added..];
        self.peak = fresh.iter().fold(self.peak, |peak, s| peak.max(s.abs()));
        let mean = fresh.iter().sum::<f32>() / added as f32;
        let rms = (fresh.iter().map(|s| (s - mean) * (s - mean)).sum::<f32>() / added as f32).sqrt();
        if rms >= VOICE_RMS.max(self.noise * VOICE_OVER_NOISE) {
            self.loud_buffers += 1;
            self.last_loud_at = self.samples.len();
        } else {
            self.noise = if self.noise == 0.0 { rms } else { self.noise * 0.95 + rms * 0.05 };
        }
    }
}

pub(crate) struct Recording {
    shared: Arc<Mutex<Shared>>,
    listener: Mutex<Listener>,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    sample_rate: u32,
    /// The microphone's name; empty for a recording fed by hand.
    device: String,
}

pub(crate) struct Captured {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub heard: Heard,
    /// How loud the speaker was, when the detector heard one.
    pub speaker_level: Option<f32>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

impl Recording {
    /// Open the default input device and start capturing. Returns once the
    /// stream is running.
    ///
    /// With `detector` the speech detector listens along; without it (or
    /// when it cannot be loaded) loudness alone decides what is speech.
    /// `speaker_level` is how loud the speaker was in the previous request,
    /// 0 if that is not known.
    ///
    /// `preferred` names the microphone to use; when it is `None` or that
    /// device is not connected, the system's default input is used.
    pub fn start(detector: bool, speaker_level: f32, preferred: Option<String>) -> Result<Self, VoiceError> {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(u32, String), VoiceError>>();
        let for_thread = shared.clone();

        // cpal streams are not `Send` on every platform, so the stream is
        // created, used and dropped on this one thread.
        let thread = std::thread::Builder::new()
            .name("onthefly-mic".into())
            .spawn(move || {
                let stream = match open_stream(for_thread, preferred.as_deref()) {
                    Ok((stream, rate, device)) => {
                        let _ = ready_tx.send(Ok((rate, device)));
                        stream
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                // Parked here, using no CPU, until stop is sent or the
                // `Recording` is dropped.
                let _ = stop_rx.recv();
                drop(stream);
            })
            .map_err(|e| VoiceError::Audio(e.to_string()))?;

        match ready_rx.recv_timeout(OPEN_TIMEOUT) {
            Ok(Ok((sample_rate, device))) => Ok(Self { shared, listener: listener(sample_rate, detector, speaker_level), stop: Some(stop_tx), thread: Some(thread), sample_rate, device }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            // The thread is left to finish on its own: dropping `stop_tx`
            // makes it close the stream as soon as the open call returns.
            Err(_) => Err(VoiceError::Audio("the microphone did not start in time".into())),
        }
    }

    /// A recording with no microphone behind it: the audio is handed in
    /// with [`Recording::feed`]. Everything else behaves as for a real one.
    pub fn fed(sample_rate: u32, detector: bool, speaker_level: f32) -> Self {
        Self { shared: Arc::default(), listener: listener(sample_rate, detector, speaker_level), stop: None, thread: None, sample_rate, device: String::new() }
    }

    /// What the audio callback does with a buffer from the microphone.
    pub fn feed(&self, mono: &[f32]) {
        let cap = self.sample_rate as usize * MAX_RECORDING_SECS as usize;
        lock(&self.shared).append(mono, 1, cap, |s| s);
    }

    /// Give the detector the audio that arrived since it was last fed. The
    /// audio lock is held only to copy that audio out.
    fn catch_up(&self) -> std::sync::MutexGuard<'_, Listener> {
        let mut listener = lock(&self.listener);
        let listener_ref = &mut *listener;
        if let Some(tracker) = listener_ref.tracker.as_mut() {
            listener_ref.fresh.clear();
            {
                let shared = lock(&self.shared);
                let from = listener_ref.fed.saturating_sub(shared.dropped) as usize;
                listener_ref.fresh.extend_from_slice(&shared.samples[from.min(shared.samples.len())..]);
                listener_ref.fed = shared.dropped + shared.samples.len() as u64;
            }
            tracker.push(&listener_ref.fresh);
        }
        listener
    }

    /// A copy of what has been recorded so far; the recording goes on.
    pub fn snapshot(&self) -> Captured {
        let listener = self.catch_up();
        let shared = lock(&self.shared);
        Captured { samples: shared.samples.clone(), sample_rate: self.sample_rate, heard: heard(&listener, &shared), speaker_level: None }
    }

    /// Which microphone this is and whether it is delivering anything.
    pub fn input_level(&self) -> InputLevel {
        let shared = lock(&self.shared);
        InputLevel {
            device: self.device.clone(),
            seconds: (shared.dropped + shared.samples.len() as u64) as f32 / self.sample_rate.max(1) as f32,
            peak: shared.peak,
        }
    }

    pub fn activity(&self) -> Activity {
        let listener = self.catch_up();
        let shared = lock(&self.shared);
        let rate = self.sample_rate.max(1) as f32;
        let length = shared.samples.len();
        let seconds = length as f32 / rate;
        match &listener.tracker {
            Some(tracker) => {
                let end = shared.dropped + length as u64;
                let silence = tracker.voice_end().map_or(length as u64, |voice_end| end.saturating_sub(voice_end));
                Activity { seconds, silence_seconds: silence as f32 / rate, heard_speech: tracker.heard_speech() }
            }
            None => Activity { seconds, silence_seconds: (length - shared.last_loud_at) as f32 / rate, heard_speech: shared.loud_buffers >= VOICE_MIN_BUFFERS },
        }
    }

    /// Nobody has spoken yet: forget all but the last `keep_secs` of the
    /// silence recorded so far, so the microphone can stay open for as long
    /// as it takes without the buffer filling up. Does nothing once speech
    /// has been heard.
    pub fn drop_leading_silence(&self, keep_secs: f32) {
        let listener = self.catch_up();
        let mut shared = lock(&self.shared);
        let mut keep = (keep_secs * self.sample_rate as f32) as usize;
        match &listener.tracker {
            Some(tracker) if tracker.heard_speech() => return,
            // A word may be starting this very moment: keep all of it.
            Some(tracker) => {
                if let Some(from) = tracker.possible_start() {
                    let since = (shared.dropped + shared.samples.len() as u64).saturating_sub(from) as usize;
                    keep = keep.max(since + self.sample_rate as usize / 2);
                }
            }
            None if shared.loud_buffers >= VOICE_MIN_BUFFERS => return,
            None => {}
        }
        let excess = shared.samples.len().saturating_sub(keep);
        shared.samples.drain(..excess);
        shared.dropped += excess as u64;
        // Stray clicks before this point no longer count towards "speech".
        shared.loud_buffers = 0;
        shared.last_loud_at = 0;
    }

    /// Stop capturing, close the microphone and hand over what was recorded.
    pub fn finish(mut self) -> Result<Captured, VoiceError> {
        self.close();
        let listener = self.catch_up();
        let mut shared = lock(&self.shared);
        let heard = heard(&listener, &shared);
        let samples = std::mem::take(&mut shared.samples);
        if samples.is_empty()
            && let Some(error) = shared.error.take()
        {
            return Err(error);
        }
        let speaker_level = listener.tracker.as_ref().and_then(|tracker| tracker.speaker_level());
        Ok(Captured { samples, sample_rate: self.sample_rate, heard, speaker_level })
    }

    fn close(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn listener(sample_rate: u32, detector: bool, speaker_level: f32) -> Mutex<Listener> {
    let mut tracker = if detector { SpeechTracker::new(sample_rate).ok() } else { None };
    if let Some(tracker) = tracker.as_mut() {
        tracker.expect_level(speaker_level);
    }
    Mutex::new(Listener { tracker, fed: 0, fresh: Vec::new() })
}

/// Where the detector found speech, as a range of `shared.samples`.
fn heard(listener: &Listener, shared: &Shared) -> Heard {
    let Some(tracker) = &listener.tracker else { return Heard::Unknown };
    let Some((from, to)) = tracker.speech_span() else { return Heard::Nothing };
    let index = |position: u64| (position.saturating_sub(shared.dropped) as usize).min(shared.samples.len());
    Heard::Speech(index(from), index(to))
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.close();
    }
}

fn open_stream(shared: Arc<Mutex<Shared>>, preferred: Option<&str>) -> Result<(cpal::Stream, u32, String), VoiceError> {
    let host = cpal::default_host();
    let name = |d: &cpal::Device| d.description().map(|d| d.to_string()).unwrap_or_default();
    // The chosen microphone if it is connected, otherwise the system's own.
    let chosen = preferred.and_then(|wanted| host.input_devices().ok()?.find(|d| name(d) == wanted));
    let device = match chosen {
        Some(device) => device,
        None => host.default_input_device().ok_or(VoiceError::NoMicrophone)?,
    };
    let device_name = name(&device);
    let supported = device.default_input_config().map_err(map_error)?;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let sample_rate = config.sample_rate;
    let channels = config.channels as usize;
    let cap = sample_rate as usize * MAX_RECORDING_SECS as usize;
    // Room for a typical command up front, so the audio callback rarely has
    // to grow the buffer.
    shared.lock().unwrap_or_else(|p| p.into_inner()).samples.reserve(sample_rate as usize * 10);

    macro_rules! build {
        ($t:ty) => {
            build::<$t>(&device, config, channels, cap, shared)
        };
    }
    let stream = match format {
        SampleFormat::F32 => build!(f32),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I32 => build!(i32),
        SampleFormat::U16 => build!(u16),
        SampleFormat::I24 => build!(cpal::I24),
        SampleFormat::U8 => build!(u8),
        SampleFormat::I8 => build!(i8),
        SampleFormat::U32 => build!(u32),
        SampleFormat::F64 => build!(f64),
        SampleFormat::I64 => build!(i64),
        other => Err(VoiceError::Audio(format!("the microphone uses an unsupported sample format ({other})"))),
    }?;
    stream.play().map_err(map_error)?;
    Ok((stream, sample_rate, device_name))
}

fn build<T>(device: &cpal::Device, config: cpal::StreamConfig, channels: usize, cap: usize, shared: Arc<Mutex<Shared>>) -> Result<cpal::Stream, VoiceError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let for_errors = shared.clone();
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                let Ok(mut shared) = shared.lock() else { return };
                shared.append(data, channels, cap, f32::from_sample_);
            },
            move |error: cpal::Error| {
                use cpal::ErrorKind::*;
                // Informational: the stream keeps running.
                if matches!(error.kind(), DeviceChanged | Xrun | RealtimeDenied) {
                    return;
                }
                tracing::warn!("microphone stream error: {error}");
                if let Ok(mut shared) = for_errors.lock() {
                    shared.error.get_or_insert(map_error(error));
                }
            },
            None,
        )
        .map_err(map_error)
}

fn map_error(error: cpal::Error) -> VoiceError {
    match error.kind() {
        cpal::ErrorKind::PermissionDenied => VoiceError::PermissionDenied,
        cpal::ErrorKind::DeviceNotAvailable => VoiceError::NoMicrophone,
        _ => VoiceError::Audio(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vad::tests::{music_like, voice_like};

    /// Hand audio over the way the microphone does: `buffer` frames at a
    /// time, asking for the activity every 100 ms.
    fn play(recording: &Recording, audio: &[f32], buffer: usize) -> Activity {
        let poll = recording.sample_rate as usize / 10;
        let mut since = 0;
        for piece in audio.chunks(buffer) {
            recording.feed(piece);
            since += piece.len();
            if since >= poll {
                since = 0;
                recording.activity();
            }
        }
        recording.activity()
    }

    fn mix(music: &mut [f32], voice: &[f32], at: usize) {
        music[at..at + voice.len()].iter_mut().zip(voice).for_each(|(m, v)| *m += v);
    }

    #[test]
    fn a_pause_is_found_while_music_plays() {
        for (rate, buffer) in [(16_000u32, 512usize), (48_000, 480)] {
            let r = rate as usize;
            let recording = Recording::fed(rate, true, 0.0);
            let music = music_like(rate, 8.0);

            let before = play(&recording, &music[..3 * r], buffer);
            assert!(!before.heard_speech, "{rate}: music alone counted as speech");
            assert!((before.seconds - 3.0).abs() < 0.01 && before.silence_seconds == before.seconds);
            assert_eq!(recording.snapshot().heard, Heard::Nothing);

            let mut talking = music[3 * r..5 * r].to_vec();
            mix(&mut talking, &voice_like(rate, 2.0), 0);
            let during = play(&recording, &talking, buffer);
            assert!(during.heard_speech && during.silence_seconds < 0.3, "{rate}: {during:?}");

            let after = play(&recording, &music[5 * r..7 * r], buffer);
            assert!(after.heard_speech && (1.7..=2.3).contains(&after.silence_seconds), "{rate}: {after:?}");

            let captured = recording.finish().unwrap();
            assert_eq!(captured.samples.len(), 7 * r);
            let Heard::Speech(from, to) = captured.heard else { panic!("{rate}: {:?}", captured.heard) };
            let (from, to) = (from as f32 / rate as f32, to as f32 / rate as f32);
            assert!((2.5..=3.1).contains(&from) && (5.0..=5.8).contains(&to), "{rate}: speech at {from}..{to}");
            assert!(captured.speaker_level.is_some_and(|level| level > 0.02));
        }
    }

    #[test]
    fn positions_survive_dropping_leading_silence() {
        let rate = 16_000;
        let recording = Recording::fed(rate, true, 0.0);
        play(&recording, &music_like(rate, 9.0), 512);
        recording.drop_leading_silence(1.0);
        let activity = recording.activity();
        assert!((activity.seconds - 1.0).abs() < 0.01 && !activity.heard_speech, "{activity:?}");

        play(&recording, &voice_like(rate, 1.5), 512);
        // Once someone has spoken nothing more is dropped.
        recording.drop_leading_silence(0.1);
        let activity = play(&recording, &music_like(rate, 1.5), 512);
        assert!(activity.heard_speech && (activity.seconds - 4.0).abs() < 0.01 && (1.2..=1.8).contains(&activity.silence_seconds), "{activity:?}");
        let captured = recording.finish().unwrap();
        let Heard::Speech(from, to) = captured.heard else { panic!("{:?}", captured.heard) };
        assert!((8_000..=17_000).contains(&from) && (40_000..=52_000).contains(&to), "{from}..{to} of {}", captured.samples.len());
    }

    #[test]
    fn a_word_that_is_just_starting_is_not_dropped() {
        let rate = 16_000;
        let recording = Recording::fed(rate, true, 0.0);
        let mut audio = vec![0.0; 9 * rate as usize];
        // 96 ms of voice at the very end: too little to count yet.
        let voice = voice_like(rate, 1.0);
        audio.extend(&voice[..1_536]);
        play(&recording, &audio, 512);
        assert!(!recording.activity().heard_speech);
        recording.drop_leading_silence(0.05);
        assert!(recording.activity().seconds >= 0.09, "the start of the word was dropped");
    }

    #[test]
    fn without_the_detector_loudness_decides() {
        let rate = 16_000;
        let recording = Recording::fed(rate, false, 0.0);
        assert!(!play(&recording, &vec![0.0; 16_000], 512).heard_speech);
        let activity = play(&recording, &voice_like(rate, 1.0), 512);
        assert!(activity.heard_speech && activity.silence_seconds < 0.2, "{activity:?}");
        let activity = play(&recording, &vec![0.0; 24_000], 512);
        assert!((1.4..=1.6).contains(&activity.silence_seconds), "{activity:?}");
        let captured = recording.finish().unwrap();
        assert_eq!((captured.heard, captured.speaker_level), (Heard::Unknown, None));

        // Which is exactly why the detector exists: to loudness, music is speech.
        let recording = Recording::fed(rate, false, 0.0);
        assert!(play(&recording, &music_like(rate, 3.0), 512).heard_speech);
    }

    #[test]
    fn keeps_at_most_a_minute() {
        let recording = Recording::fed(8_000, true, 0.0);
        play(&recording, &vec![0.0; 8_000 * 61], 4_000);
        assert_eq!(recording.activity().seconds, MAX_RECORDING_SECS as f32);
    }
}
