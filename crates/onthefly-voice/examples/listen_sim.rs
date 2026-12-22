//! Measure listening on audio files, without the microphone: each file is
//! fed to the engine in microphone-sized buffers and polled the way the
//! application shell polls it, and the request is ended by the shell's rule
//! (speech heard, then 1.2 s without a voice).
//!
//! ```text
//! cargo run --release -p onthefly-voice --example listen_sim -- <manifest.tsv> [model]
//! ```
//!
//! Manifest lines: `path <tab> rate <tab> condition <tab> snr <tab> language
//! <tab> expected text <tab> speech start (s) <tab> speech end (s)`; a
//! negative start marks a file with no command in it. With a model (read
//! from `$ONTHEFLY_MODELS_DIR`) each ended request is transcribed too. Set
//! `ONTHEFLY_VOICE_NO_DETECTOR=1` to measure the loudness-only path.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use onthefly_voice::VoiceEngine;

#[path = "../tests/common/wav.rs"]
mod wav;

/// What the shell uses.
const END_OF_SPEECH_SECS: f32 = 1.2;
const NO_SPEECH_SECS: f32 = 8.0;
/// Frames per microphone buffer.
const BUFFER: usize = 512;

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect::<String>().split_whitespace().map(str::to_string).collect()
}

/// Words wrong (substituted, missing or extra) against the expected text.
fn word_errors(expected: &str, got: &str) -> usize {
    let (a, b) = (words(expected), words(got));
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut diagonal = row[0];
        row[0] = i;
        for j in 1..=b.len() {
            let next = (diagonal + usize::from(a[i - 1] != b[j - 1])).min(row[j] + 1).min(row[j - 1] + 1);
            diagonal = row[j];
            row[j] = next;
        }
    }
    row[b.len()]
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let manifest = std::fs::read_to_string(args.first().ok_or("usage: listen_sim <manifest.tsv> [model]")?).map_err(|e| e.to_string())?;
    let model = args.get(1).cloned();
    let engine = VoiceEngine::new(std::env::var_os("ONTHEFLY_MODELS_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("voice-models")));
    eprintln!("{}", engine.detector_note());

    let (mut polling, mut audio_secs) = (Duration::ZERO, 0.0f64);
    println!("file\tcondition\tsnr\tlanguage\trate\theard_at\tended_at\tdelay\trequests\tword_errors\twords\ttext");
    for line in manifest.lines().filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = line.split('\t').collect();
        let [path, _, condition, snr, language, expected, start, end] = f[..] else { return Err(format!("bad manifest line: {line}")) };
        let (start, end): (f32, f32) = (start.parse().unwrap_or(-1.0), end.parse().unwrap_or(-1.0));
        let (samples, rate) = wav::read_wav_mono(path.as_ref())?;
        audio_secs += samples.len() as f64 / rate as f64;
        let language = if language == "-" { "auto" } else { language };

        // One pass over the file. A request that ends is transcribed, then
        // listening starts again, as it does in the application.
        let (mut heard_at, mut ended_at, mut requests) = (None::<f32>, None::<f32>, 0u32);
        let mut texts = Vec::<String>::new();
        engine.forget_speaker_level();
        engine.start_fed_recording(rate).map_err(|e| e.to_string())?;
        let poll_every = rate as usize / 10;
        let (mut since_poll, mut at) = (0usize, 0usize);
        for buffer in samples.chunks(BUFFER) {
            engine.feed_recording(buffer);
            at += buffer.len();
            since_poll += buffer.len();
            if since_poll < poll_every {
                continue;
            }
            since_poll -= poll_every;
            let now = at as f32 / rate as f32;
            let began = Instant::now();
            let activity = engine.activity().ok_or("the recording vanished")?;
            polling += began.elapsed();
            if activity.heard_speech && heard_at.is_none() {
                heard_at = Some(now - activity.seconds.min(now) + (activity.seconds - activity.silence_seconds).max(0.0));
                heard_at = Some(heard_at.unwrap().min(now));
            }
            if activity.heard_speech && activity.silence_seconds >= END_OF_SPEECH_SECS {
                requests += 1;
                ended_at.get_or_insert(now);
                match &model {
                    Some(model) => texts.push(engine.stop_and_transcribe(model, language).await.map_err(|e| e.to_string())?),
                    None => engine.cancel_recording(),
                }
                engine.start_fed_recording(rate).map_err(|e| e.to_string())?;
            } else if !activity.heard_speech && activity.seconds >= NO_SPEECH_SECS {
                engine.drop_leading_silence(1.0);
            }
        }
        // The file ran out with a request still open: the user would have
        // to stop it by hand. Transcribe it to see what that would give.
        let open = engine.activity().is_some_and(|a| a.heard_speech);
        match (&model, open) {
            (Some(model), true) => texts.push(format!("(never ended) {}", engine.stop_and_transcribe(model, language).await.map_err(|e| e.to_string())?)),
            _ => engine.cancel_recording(),
        }

        let text = texts.join(" | ");
        let show = |v: Option<f32>| v.map_or("-".to_string(), |v| format!("{v:.2}"));
        let delay = match ended_at {
            Some(ended) if start >= 0.0 => format!("{:.2}", ended - end),
            _ => "-".into(),
        };
        let errors = if model.is_some() && start >= 0.0 { word_errors(expected, texts.first().map_or("", |t| t.trim_start_matches("(never ended) "))).to_string() } else { "-".into() };
        let name = PathBuf::from(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        println!("{name}\t{condition}\t{snr}\t{language}\t{rate}\t{}\t{}\t{delay}\t{requests}\t{errors}\t{}\t{text}", show(heard_at), show(ended_at), words(expected).len());
    }
    eprintln!("polling cost: {:.1} ms for {:.0} s of audio = {:.2}% of one core", polling.as_secs_f64() * 1e3, audio_secs, polling.as_secs_f64() / audio_secs * 100.0);
    Ok(())
}
