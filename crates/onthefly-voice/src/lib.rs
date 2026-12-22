//! On-device push-to-talk speech-to-text for OnTheFly.
//!
//! Audio never leaves the machine: the microphone is captured with `cpal`,
//! resampled to 16 kHz and transcribed by a local Whisper model (whisper.cpp
//! through `whisper-rs`, with Metal on macOS).
//!
//! ## Resource behaviour
//!
//! * A [`VoiceEngine`] is cheap: creating one loads no model, opens no audio
//!   device and starts no thread or timer.
//! * The microphone is open only between [`VoiceEngine::start_recording`] and
//!   stop/cancel. A recording is capped at 60 s (about 11 MB) and its buffer
//!   is freed as soon as it has been transcribed.
//! * The model is loaded on first use, kept for the next utterance, and freed
//!   after five minutes without one. The only thing alive while a model is
//!   loaded and idle is a single sleeping one-shot timer; once it fires (or
//!   [`VoiceEngine::unload`] is called) nothing of this crate is running.
//! * Silence and accidental key taps are rejected by a cheap energy check
//!   before the model is touched, so they never cause a model load.
//! * While recording, a small speech detector (Silero VAD, compiled in)
//!   tells voice from music and noise. It runs inside
//!   [`VoiceEngine::activity`] on the audio that arrived since the last
//!   call, about 1% of one core, and exists only while a recording does.
//!   Audio in which it finds no voice never reaches Whisper, and what does
//!   reach Whisper is cut down to the part with speech in it.
//!
//! ## What the application shell must provide
//!
//! * macOS: `NSMicrophoneUsageDescription` in `Info.plist` (without it the
//!   system kills the process on first microphone use), and, when the
//!   hardened runtime is on, the `com.apple.security.device.audio-input`
//!   entitlement.
//! * A Tokio runtime: the async methods use `spawn_blocking` and a timer.

mod audio;
mod download;
mod models;
mod permission;
mod record;
mod vad;
mod vocabulary;
mod whisper;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use onthefly_types::VoiceModelInfo;
use serde::Serialize;

pub use audio::{WHISPER_SAMPLE_RATE, resample};
pub use permission::MicPermission;
pub use record::{Activity, InputLevel, Microphone};

/// How long a model stays in memory after its last use.
pub const DEFAULT_IDLE_UNLOAD: Duration = Duration::from_secs(5 * 60);

/// How long the speaker's level from one request is remembered for the
/// next. After this, any voice starts a request again.
const SPEAKER_LEVEL_MEMORY: Duration = Duration::from_secs(120);

/// Longest recording that is kept; anything after this is discarded.
pub const MAX_RECORDING_SECS: u32 = record::MAX_RECORDING_SECS;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize)]
#[serde(tag = "code", content = "detail", rename_all = "snake_case")]
pub enum VoiceError {
    #[error("unknown voice model \"{0}\"")]
    UnknownModel(String),
    #[error("the {0} voice model is not downloaded yet. Download it in OnTheFly settings.")]
    ModelNotDownloaded(String),
    #[error("the {0} voice model is already being downloaded")]
    AlreadyDownloading(String),
    #[error("download failed: {0}")]
    Download(String),
    #[error(
        "the downloaded model is corrupt (SHA-256 {actual}, expected {expected}). It was deleted; try the download again."
    )]
    ChecksumMismatch { expected: String, actual: String },
    #[error("no microphone was found")]
    NoMicrophone,
    #[error(
        "microphone access is not allowed. Grant it to OnTheFly in the system privacy settings."
    )]
    PermissionDenied,
    #[error("already recording")]
    AlreadyRecording,
    #[error("not recording")]
    NotRecording,
    #[error("microphone error: {0}")]
    Audio(String),
    #[error(
        "unknown language \"{0}\". Use \"auto\" or a two-letter code such as \"en\" or \"vi\"."
    )]
    InvalidLanguage(String),
    #[error("transcription failed: {0}")]
    Transcribe(String),
    #[error("file error: {0}")]
    Io(String),
}

/// Push-to-talk speech-to-text. Clones share the same engine.
#[derive(Clone)]
pub struct VoiceEngine {
    inner: Arc<Inner>,
}

struct Inner {
    models_dir: PathBuf,
    idle_unload: Duration,
    recording: Mutex<Option<record::Recording>>,
    /// The loaded model, if any. Held locked for the length of an inference,
    /// so transcriptions run one at a time.
    model: Arc<Mutex<Option<whisper::Loaded>>>,
    /// Which catalogue entry is in memory (index + 1, 0 for none). Kept
    /// beside the mutex so it can be read while an inference holds the lock.
    loaded: Arc<AtomicUsize>,
    /// Set when `unload` is called in the middle of an inference; honoured as
    /// soon as that inference ends.
    unload_requested: Arc<AtomicBool>,
    /// The single pending idle-unload timer.
    idle_timer: Mutex<Option<tokio::task::AbortHandle>>,
    downloading: Mutex<HashSet<&'static str>>,
    /// How the language of the most recent transcription was decided.
    language_note: Arc<Mutex<String>>,
    /// The microphone the user chose, by name; `None` for the system's.
    microphone: Mutex<Option<String>>,
    /// The user's own names for Whisper to expect; `None` turns the whole
    /// name list off, the built-in one included.
    names: Mutex<Option<Vec<String>>>,
    /// Figures about the most recent recording, for telling "the microphone
    /// gave silence" apart from "nothing was recognised".
    last_capture: Mutex<Option<CaptureInfo>>,
    /// How loud the speaker was in the last request and when, so that a
    /// much quieter voice (a television, a singer in the music) does not
    /// start the next one.
    speaker_level: Mutex<Option<(f32, std::time::Instant)>>,
}

/// What the microphone delivered in the most recent recording. Numbers only:
/// no audio is kept.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct CaptureInfo {
    /// Length of the recording.
    pub seconds: f32,
    /// Loudest sample, 0.0 (pure silence) to 1.0 (full scale).
    pub peak: f32,
    /// The device's own sample rate.
    pub sample_rate: u32,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(timer) = lock(&self.idle_timer).take() {
            timer.abort();
        }
    }
}

/// These mutexes guard plain data; a panic elsewhere does not invalidate it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Replace what is in the model slot (dropping, and so freeing, the previous
/// model) and keep the lock-free "which model" marker in step.
fn set_model(
    slot: &mut Option<whisper::Loaded>,
    marker: &AtomicUsize,
    model: Option<whisper::Loaded>,
) {
    let index = model
        .as_ref()
        .and_then(|m| models::CATALOGUE.iter().position(|spec| spec.id == m.id))
        .map_or(0, |i| i + 1);
    *slot = model;
    marker.store(index, Ordering::SeqCst);
}

impl VoiceEngine {
    /// `models_dir` is where model files live; it is created on first download.
    pub fn new(models_dir: PathBuf) -> Self {
        Self::with_idle_unload(models_dir, DEFAULT_IDLE_UNLOAD)
    }

    /// Like [`VoiceEngine::new`] with a different idle time before the model
    /// is freed.
    pub fn with_idle_unload(models_dir: PathBuf, idle_unload: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                models_dir,
                idle_unload,
                recording: Mutex::new(None),
                model: Arc::new(Mutex::new(None)),
                loaded: Arc::new(AtomicUsize::new(0)),
                unload_requested: Arc::new(AtomicBool::new(false)),
                idle_timer: Mutex::new(None),
                downloading: Mutex::new(HashSet::new()),
                last_capture: Mutex::new(None),
                speaker_level: Mutex::new(None),
                language_note: Arc::new(Mutex::new(String::new())),
                microphone: Mutex::new(None),
                names: Mutex::new(Some(Vec::new())),
            }),
        }
    }

    pub fn models_dir(&self) -> &Path {
        &self.inner.models_dir
    }

    // ------------------------------------------------------------ models

    /// The catalogue, smallest first, with the `downloaded` flag filled in.
    pub fn models(&self) -> Vec<VoiceModelInfo> {
        models::CATALOGUE
            .iter()
            .map(|m| VoiceModelInfo {
                id: m.id.to_string(),
                name: m.name.to_string(),
                size_mb: m.size_mb(),
                multilingual: true,
                downloaded: m.is_downloaded(&self.inner.models_dir),
                note: m.note.to_string(),
            })
            .collect()
    }

    /// Download a model, calling `progress(received_bytes, total_bytes)` about
    /// ten times a second. Does nothing if it is already there. An interrupted
    /// download (error, dropped future, quit) resumes on the next call.
    pub async fn download_model(
        &self,
        id: &str,
        progress: impl Fn(u64, u64) + Send + 'static,
    ) -> Result<(), VoiceError> {
        let spec = models::find(id).ok_or_else(|| VoiceError::UnknownModel(id.to_string()))?;
        if spec.is_downloaded(&self.inner.models_dir) {
            progress(spec.size_bytes, spec.size_bytes);
            return Ok(());
        }
        if !lock(&self.inner.downloading).insert(spec.id) {
            return Err(VoiceError::AlreadyDownloading(spec.id.to_string()));
        }
        // Clears the in-progress mark however this future ends, including
        // being dropped half-way.
        struct Mark<'a>(&'a Inner, &'static str);
        impl Drop for Mark<'_> {
            fn drop(&mut self) {
                lock(&self.0.downloading).remove(self.1);
            }
        }
        let _mark = Mark(&self.inner, spec.id);

        let client = download::client()?;
        download::download_file(
            &client,
            &spec.url(),
            &spec.path(&self.inner.models_dir),
            spec.size_bytes,
            spec.sha256,
            progress,
        )
        .await
    }

    /// Delete a model file (and any partial download), unloading it first if
    /// it is the one in memory.
    pub fn delete_model(&self, id: &str) -> Result<(), VoiceError> {
        let spec = models::find(id).ok_or_else(|| VoiceError::UnknownModel(id.to_string()))?;
        if self.loaded_model().as_deref() == Some(spec.id) {
            self.unload();
        }
        if lock(&self.inner.downloading).contains(spec.id) {
            return Err(VoiceError::AlreadyDownloading(spec.id.to_string()));
        }
        let path = spec.path(&self.inner.models_dir);
        for file in [download::part_path(&path), path] {
            match std::fs::remove_file(&file) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(VoiceError::Io(e.to_string())),
            }
        }
        Ok(())
    }

    /// Id of the model currently in memory, if any.
    pub fn loaded_model(&self) -> Option<String> {
        let index = self.inner.loaded.load(Ordering::SeqCst);
        index
            .checked_sub(1)
            .and_then(|i| models::CATALOGUE.get(i))
            .map(|m| m.id.to_string())
    }

    /// Free the model now. If a transcription is running, the model is freed
    /// the moment it finishes. Never blocks.
    pub fn unload(&self) {
        if let Some(timer) = lock(&self.inner.idle_timer).take() {
            timer.abort();
        }
        match self.inner.model.try_lock() {
            Ok(mut slot) => set_model(&mut slot, &self.inner.loaded, None),
            Err(std::sync::TryLockError::Poisoned(p)) => {
                set_model(&mut p.into_inner(), &self.inner.loaded, None)
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                self.inner.unload_requested.store(true, Ordering::SeqCst)
            }
        }
    }

    // --------------------------------------------------------- recording

    /// Microphone permission, read from the system without opening the
    /// microphone or showing a prompt.
    pub fn microphone_permission(&self) -> MicPermission {
        permission::status()
    }

    /// Show the system's microphone prompt if it has not been answered yet
    /// (macOS), and return the result. The app bundle must declare
    /// `NSMicrophoneUsageDescription`, or macOS terminates the process.
    pub async fn request_microphone_permission(&self) -> MicPermission {
        permission::request().await
    }

    /// Open the default microphone and start recording. On macOS the very
    /// first call shows the system permission prompt; what is said before the
    /// user answers it is not captured.
    pub fn start_recording(&self) -> Result<(), VoiceError> {
        let mut slot = lock(&self.inner.recording);
        if slot.is_some() {
            return Err(VoiceError::AlreadyRecording);
        }
        // On macOS a refused microphone still "opens" and delivers silence,
        // so ask the system rather than find out from an empty transcript.
        if permission::status() == MicPermission::Denied {
            return Err(VoiceError::PermissionDenied);
        }
        let preferred = lock(&self.inner.microphone).clone();
        *slot = Some(record::Recording::start(
            detector_wanted(),
            self.recent_speaker_level(),
            preferred,
        )?);
        Ok(())
    }

    /// For tests and measurements: a recording with no microphone behind
    /// it. Hand the audio in with [`VoiceEngine::feed_recording`]; every
    /// other method behaves as it does for a real recording.
    #[doc(hidden)]
    pub fn start_fed_recording(&self, sample_rate: u32) -> Result<(), VoiceError> {
        let mut slot = lock(&self.inner.recording);
        if slot.is_some() {
            return Err(VoiceError::AlreadyRecording);
        }
        *slot = Some(record::Recording::fed(
            sample_rate,
            detector_wanted(),
            self.recent_speaker_level(),
        ));
        Ok(())
    }

    /// One buffer of mono audio for a recording begun with
    /// [`VoiceEngine::start_fed_recording`], as the microphone would
    /// deliver it.
    #[doc(hidden)]
    pub fn feed_recording(&self, mono: &[f32]) {
        if let Some(recording) = lock(&self.inner.recording).as_ref() {
            recording.feed(mono);
        }
    }

    /// The speaker's level in the last request, while it is recent enough
    /// to say something about the next; otherwise 0.
    fn recent_speaker_level(&self) -> f32 {
        match *lock(&self.inner.speaker_level) {
            Some((level, when)) if when.elapsed() < SPEAKER_LEVEL_MEMORY => level,
            _ => 0.0,
        }
    }

    /// Forget how loud the last speaker was, for instance when the
    /// microphone changes. The next voice of any level starts a request.
    pub fn forget_speaker_level(&self) {
        *lock(&self.inner.speaker_level) = None;
    }

    /// How speech is being told from other sound, for the diagnostic log:
    /// the speech detector, or (when it cannot be used) loudness alone and
    /// why.
    pub fn detector_note(&self) -> String {
        if !detector_wanted() {
            return "loudness only (the speech detector is switched off by ONTHEFLY_VOICE_NO_DETECTOR)".into();
        }
        match vad::availability() {
            Ok(()) => "speech detector: Silero VAD 5.1.2 (built in)".into(),
            Err(why) => format!("loudness only (the speech detector could not be loaded: {why})"),
        }
    }

    /// What the recording in progress has heard so far; `None` when nothing
    /// is being recorded. Call it about ten times a second: each call runs
    /// the speech detector over the audio that arrived since the last one
    /// (well under a millisecond for 100 ms of audio).
    pub fn activity(&self) -> Option<Activity> {
        lock(&self.inner.recording)
            .as_ref()
            .map(|recording| recording.activity())
    }

    /// While waiting for someone to speak, forget all but the last
    /// `keep_secs` of what was recorded (more, if a word is just starting).
    /// Does nothing once speech has been heard. See
    /// [`VoiceEngine::activity`].
    pub fn drop_leading_silence(&self, keep_secs: f32) {
        if let Some(recording) = lock(&self.inner.recording).as_ref() {
            recording.drop_leading_silence(keep_secs);
        }
    }

    /// Names Whisper should expect in what is said (applications, sites,
    /// people), on top of the built-in list: free text, one name per line or
    /// separated by commas. `None` turns name help off altogether.
    pub fn set_names(&self, own: Option<&str>) {
        *lock(&self.inner.names) = own.map(vocabulary::parse);
    }

    /// The microphones the system offers, the default first.
    pub fn microphones(&self) -> Vec<Microphone> {
        record::microphones()
    }

    /// Record from the microphone with this name from the next recording
    /// on; `None` (or a device that is not connected) means the system's
    /// default input.
    pub fn set_microphone(&self, name: Option<String>) {
        let name = name.filter(|n| !n.trim().is_empty());
        let mut current = lock(&self.inner.microphone);
        if *current != name {
            *current = name;
            drop(current);
            // A different microphone has a different level.
            self.forget_speaker_level();
        }
    }

    /// Which microphone the recording in progress uses and whether anything
    /// is coming out of it; `None` when nothing is being recorded.
    pub fn input_level(&self) -> Option<InputLevel> {
        lock(&self.inner.recording)
            .as_ref()
            .map(|recording| recording.input_level())
    }

    /// How the language of the most recent transcription was decided, e.g.
    /// "vi (Vietnamese 0.412, English 0.530)". For diagnostics.
    pub fn language_note(&self) -> String {
        lock(&self.inner.language_note).clone()
    }

    /// Figures about the most recent finished recording, if there was one.
    pub fn last_capture(&self) -> Option<CaptureInfo> {
        *lock(&self.inner.last_capture)
    }

    pub fn is_recording(&self) -> bool {
        lock(&self.inner.recording).is_some()
    }

    /// Stop recording and throw the audio away.
    pub fn cancel_recording(&self) {
        let recording = lock(&self.inner.recording).take();
        // Dropped outside the lock: closing the device can take a moment.
        drop(recording);
    }

    /// Stop recording, close the microphone and transcribe what was said.
    /// Returns an empty string for silence, a tap shorter than 0.3 s, or a
    /// recording in which the speech detector found no voice (music, noise).
    /// Only the stretch with speech in it is given to Whisper.
    /// The microphone is closed even when this returns an error.
    pub async fn stop_and_transcribe(
        &self,
        model_id: &str,
        language: &str,
    ) -> Result<String, VoiceError> {
        self.stop_and_transcribe_inner(model_id, language, false)
            .await
    }

    /// As [`VoiceEngine::stop_and_transcribe`], but a new recording is opened
    /// the moment this one is closed, before Whisper starts on it: whoever is
    /// talking can go straight on to the next sentence without losing its
    /// first words. Check [`VoiceEngine::is_recording`] afterwards: opening
    /// can fail (the microphone was unplugged), and that is not an error of
    /// the transcription.
    pub async fn stop_and_transcribe_listening_on(
        &self,
        model_id: &str,
        language: &str,
    ) -> Result<String, VoiceError> {
        self.stop_and_transcribe_inner(model_id, language, true)
            .await
    }

    async fn stop_and_transcribe_inner(
        &self,
        model_id: &str,
        language: &str,
        listen_on: bool,
    ) -> Result<String, VoiceError> {
        let recording = lock(&self.inner.recording)
            .take()
            .ok_or(VoiceError::NotRecording)?;
        *lock(&self.inner.last_capture) = None;
        let engine = self.clone();
        let (samples, info, checked, level) = tokio::task::spawn_blocking(move || {
            let captured = recording.finish();
            if listen_on {
                let _ = engine.start_recording();
            }
            let captured = captured?;
            let info = CaptureInfo {
                seconds: captured.samples.len() as f32 / captured.sample_rate.max(1) as f32,
                peak: captured
                    .samples
                    .iter()
                    .fold(0.0f32, |peak, s| peak.max(s.abs())),
                sample_rate: captured.sample_rate,
            };
            let checked = captured.heard != record::Heard::Unknown;
            let level = captured.speaker_level;
            Ok::<_, VoiceError>((speech_at_16k(captured), info, checked, level))
        })
        .await
        .map_err(|e| VoiceError::Audio(e.to_string()))??;
        *lock(&self.inner.last_capture) = Some(info);
        if let Some(level) = level {
            *lock(&self.inner.speaker_level) = Some((level, std::time::Instant::now()));
        }
        self.transcribe(samples, model_id, language, false, checked)
            .await
    }

    // ----------------------------------------------------- transcription

    /// Transcribe 16 kHz mono samples in `-1.0..=1.0`. This is what
    /// [`VoiceEngine::stop_and_transcribe`] runs after capture; it is public
    /// for tests and for audio that comes from somewhere else.
    pub async fn transcribe_samples(
        &self,
        samples: &[f32],
        model_id: &str,
        language: &str,
    ) -> Result<String, VoiceError> {
        self.transcribe(samples.to_vec(), model_id, language, false, false)
            .await
    }

    /// A live look at the recording in progress: transcribe what has been
    /// said so far without stopping. `None` when nothing is being recorded.
    /// The recording goes on; the final text comes from
    /// [`VoiceEngine::stop_and_transcribe`].
    pub async fn transcribe_so_far(
        &self,
        model_id: &str,
        language: &str,
    ) -> Option<Result<String, VoiceError>> {
        let captured = lock(&self.inner.recording)
            .as_ref()
            .map(|recording| recording.snapshot())?;
        let checked = captured.heard != record::Heard::Unknown;
        let samples = tokio::task::spawn_blocking(move || speech_at_16k(captured))
            .await
            .ok()?;
        Some(
            self.transcribe(samples, model_id, language, true, checked)
                .await,
        )
    }

    /// `checked` says the speech detector has already been over this audio
    /// (it was cut down to the speech, or emptied if there was none).
    async fn transcribe(
        &self,
        mut samples: Vec<f32>,
        model_id: &str,
        language: &str,
        preview: bool,
        checked: bool,
    ) -> Result<String, VoiceError> {
        let spec =
            models::find(model_id).ok_or_else(|| VoiceError::UnknownModel(model_id.to_string()))?;
        let language = language.trim().to_ascii_lowercase();
        if !whisper::is_known_language(&language) {
            return Err(VoiceError::InvalidLanguage(language));
        }
        let path = spec.path(&self.inner.models_dir);
        if !spec.is_downloaded(&self.inner.models_dir) {
            return Err(VoiceError::ModelNotDownloaded(spec.id.to_string()));
        }
        samples.truncate(MAX_RECORDING_SECS as usize * WHISPER_SAMPLE_RATE as usize);
        if !audio::has_speech(&samples) {
            return Ok(String::new());
        }

        // A use is starting: the idle timer is re-armed when it ends.
        if let Some(timer) = lock(&self.inner.idle_timer).take() {
            timer.abort();
        }
        self.inner.unload_requested.store(false, Ordering::SeqCst);

        let names = lock(&self.inner.names).clone();
        let slot = self.inner.model.clone();
        let unload_requested = self.inner.unload_requested.clone();
        let loaded = self.inner.loaded.clone();
        let language_note = self.inner.language_note.clone();
        let result = tokio::task::spawn_blocking(move || {
            // Held from here on, so that an `unload` arriving at any point
            // of this use is noticed and honoured when it ends.
            let mut slot = lock(&slot);
            // Audio from elsewhere has not been through the detector yet.
            // Do that before the model is loaded: music and noise must not
            // cost a model load, let alone be transcribed.
            let mut voice = true;
            if !checked && detector_wanted() {
                match vad::speech_span(&samples) {
                    Ok(None) => voice = false,
                    Ok(Some((from, to))) => {
                        samples.truncate(to);
                        samples.drain(..from);
                    }
                    // No detector: the loudness check above has to do.
                    Err(_) => {}
                }
            }
            let text = if voice {
                if slot.as_ref().is_some_and(|m| m.id != spec.id) {
                    // Free the previous model before loading the next, so the
                    // two are never in memory together.
                    set_model(&mut slot, &loaded, None);
                }
                if slot.is_none() {
                    let model = whisper::Loaded::load(spec.id, &path)?;
                    set_model(&mut slot, &loaded, Some(model));
                }
                let model = slot.as_mut().expect("model was just loaded");
                let text = model.transcribe(samples, &language, preview, names.as_deref());
                *lock(&language_note) = model.language_note.clone();
                text
            } else {
                Ok(String::new())
            };
            if unload_requested.swap(false, Ordering::SeqCst) {
                set_model(&mut slot, &loaded, None);
            }
            text
        })
        .await
        .map_err(|e| VoiceError::Transcribe(e.to_string()))?;

        self.arm_idle_timer();
        result
    }

    /// One sleeping task that frees the model after `idle_unload`. Replaces
    /// any earlier timer, so there is never more than one.
    fn arm_idle_timer(&self) {
        if self.inner.loaded.load(Ordering::SeqCst) == 0 {
            return;
        }
        let slot = self.inner.model.clone();
        let loaded = self.inner.loaded.clone();
        let delay = self.inner.idle_unload;
        let task = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            // If the model is in use right now, that use arms a fresh timer.
            if let Ok(mut slot) = slot.try_lock() {
                set_model(&mut slot, &loaded, None);
            }
        });
        if let Some(previous) = lock(&self.inner.idle_timer).replace(task.abort_handle()) {
            previous.abort();
        }
    }
}

/// Escape hatch, and the way to measure the loudness-only path: set
/// `ONTHEFLY_VOICE_NO_DETECTOR` to listen without the speech detector.
fn detector_wanted() -> bool {
    std::env::var_os("ONTHEFLY_VOICE_NO_DETECTOR").is_none()
}

/// The part of a recording worth giving to Whisper, at Whisper's rate:
/// the speech the detector found (nothing at all if it found none), or
/// everything when there was no detector.
fn speech_at_16k(captured: record::Captured) -> Vec<f32> {
    let part = match captured.heard {
        record::Heard::Unknown => &captured.samples[..],
        record::Heard::Nothing => &[],
        record::Heard::Speech(from, to) => &captured.samples[from..to],
    };
    audio::resample(part, captured.sample_rate, WHISPER_SAMPLE_RATE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> (VoiceEngine, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (VoiceEngine::new(dir.path().join("models")), dir)
    }

    #[test]
    fn catalogue_reports_download_state() {
        let (engine, _dir) = engine();
        let models = engine.models();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["tiny", "base", "small", "large-v3-turbo"]
        );
        assert!(
            models
                .iter()
                .all(|m| !m.downloaded && m.multilingual && m.size_mb > 0 && !m.note.is_empty())
        );
        assert_eq!(models[1].size_mb, 60);

        // A file of the wrong size (for example a truncated copy) is not "downloaded".
        std::fs::create_dir_all(engine.models_dir()).unwrap();
        std::fs::write(engine.models_dir().join("ggml-tiny-q5_1.bin"), b"short").unwrap();
        assert!(!engine.models()[0].downloaded);
    }

    #[test]
    fn delete_removes_file_and_partial_download() {
        let (engine, _dir) = engine();
        assert!(
            engine.delete_model("tiny").is_ok(),
            "deleting what is not there is fine"
        );
        assert_eq!(
            engine.delete_model("huge"),
            Err(VoiceError::UnknownModel("huge".into()))
        );
        std::fs::create_dir_all(engine.models_dir()).unwrap();
        let file = engine.models_dir().join("ggml-tiny-q5_1.bin");
        let part = engine.models_dir().join("ggml-tiny-q5_1.bin.part");
        std::fs::write(&file, b"x").unwrap();
        std::fs::write(&part, b"x").unwrap();
        engine.delete_model("tiny").unwrap();
        assert!(!file.exists() && !part.exists());
    }

    #[tokio::test]
    async fn rejects_bad_requests_before_touching_a_model() {
        let (engine, _dir) = engine();
        let tone: Vec<f32> = (0..16_000).map(|n| 0.2 * (n as f32 * 0.1).sin()).collect();
        assert_eq!(
            engine.transcribe_samples(&tone, "huge", "en").await,
            Err(VoiceError::UnknownModel("huge".into()))
        );
        assert_eq!(
            engine.transcribe_samples(&tone, "tiny", "klingon").await,
            Err(VoiceError::InvalidLanguage("klingon".into()))
        );
        assert_eq!(
            engine.transcribe_samples(&tone, "tiny", "en").await,
            Err(VoiceError::ModelNotDownloaded("tiny".into()))
        );
        assert_eq!(
            engine.stop_and_transcribe("tiny", "en").await,
            Err(VoiceError::NotRecording)
        );
        assert!(!engine.is_recording());
        engine.cancel_recording();
        engine.unload();
        assert_eq!(engine.loaded_model(), None);
    }

    #[test]
    fn errors_serialise_with_a_code() {
        let json = |e: VoiceError| serde_json::to_string(&e).unwrap();
        assert_eq!(
            json(VoiceError::NoMicrophone),
            r#"{"code":"no_microphone"}"#
        );
        assert_eq!(
            json(VoiceError::ModelNotDownloaded("base".into())),
            r#"{"code":"model_not_downloaded","detail":"base"}"#
        );
        assert_eq!(
            json(VoiceError::ChecksumMismatch {
                expected: "a".into(),
                actual: "b".into()
            }),
            r#"{"code":"checksum_mismatch","detail":{"expected":"a","actual":"b"}}"#
        );
        assert!(
            VoiceError::PermissionDenied
                .to_string()
                .contains("privacy settings")
        );
    }
}
