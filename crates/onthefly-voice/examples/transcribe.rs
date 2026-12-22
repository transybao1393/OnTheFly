//! Transcribe a WAV file with a local Whisper model, without the microphone.
//!
//! ```text
//! cargo run --release -p onthefly-voice --example transcribe -- <file.wav> [model] [language]
//! cargo run --release -p onthefly-voice --example transcribe -- --download <model>
//! ```
//!
//! Models are read from (and downloaded to) `$ONTHEFLY_MODELS_DIR`, or
//! `./voice-models` if that is not set. `model` defaults to "base" and
//! `language` to "auto".

use std::path::PathBuf;
use std::time::Instant;

use onthefly_voice::VoiceEngine;

#[path = "../tests/common/wav.rs"]
mod wav;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let models_dir = std::env::var_os("ONTHEFLY_MODELS_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("voice-models"));
    let engine = VoiceEngine::new(models_dir);
    // ONTHEFLY_NAMES=off turns the expected-names help off, to compare;
    // any other value is the user's own list.
    match std::env::var("ONTHEFLY_NAMES").ok().as_deref() {
        Some("off") => engine.set_names(None),
        Some(own) => engine.set_names(Some(own)),
        None => {}
    }

    match args.first().map(String::as_str) {
        None | Some("-h" | "--help") => {
            eprintln!("usage: transcribe <file.wav> [model] [language]\n       transcribe --download <model>\n");
            for m in engine.models() {
                eprintln!("  {:<15} {:>4} MB  {}  {}", m.id, m.size_mb, if m.downloaded { "downloaded" } else { "-         " }, m.note);
            }
            eprintln!("\nmicrophone permission: {:?}", engine.microphone_permission());
            Ok(())
        }
        Some("--download") => {
            let id = args.get(1).ok_or("which model?")?;
            let started = Instant::now();
            engine
                .download_model(id, |got, total| eprint!("\r{:>5.1} / {:.1} MB", got as f64 / 1e6, total as f64 / 1e6))
                .await
                .map_err(|e| e.to_string())?;
            eprintln!("\ndownloaded and verified {id} in {:.1} s", started.elapsed().as_secs_f32());
            Ok(())
        }
        Some(file) => {
            let model = args.get(1).map(String::as_str).unwrap_or("base");
            let language = args.get(2).map(String::as_str).unwrap_or("auto");
            let samples = wav::read_wav_16k_mono(file.as_ref())?;
            eprintln!("audio: {:.2} s", samples.len() as f32 / 16_000.0);

            // The first call loads the model; the second shows the warm time.
            let started = Instant::now();
            let text = engine.transcribe_samples(&samples, model, language).await.map_err(|e| e.to_string())?;
            let cold = started.elapsed();
            let started = Instant::now();
            let again = engine.transcribe_samples(&samples, model, language).await.map_err(|e| e.to_string())?;
            let warm = started.elapsed();

            eprintln!("model: {model}, language: {language}");
            eprintln!("load + first transcription: {:.0} ms", cold.as_secs_f64() * 1e3);
            eprintln!("warm transcription:         {:.0} ms", warm.as_secs_f64() * 1e3);
            eprintln!("model load (difference):    {:.0} ms", cold.saturating_sub(warm).as_secs_f64() * 1e3);
            if again != text {
                eprintln!("note: second pass differed: {again:?}");
            }
            let loaded_rss = rss_mb();
            let started = Instant::now();
            engine.unload();
            eprintln!("unload:                     {:.0} ms", started.elapsed().as_secs_f64() * 1e3);
            if let (Some(before), Some(after)) = (loaded_rss, rss_mb()) {
                eprintln!("resident memory:            {before} MB loaded, {after} MB after unload");
            }
            println!("{text}");
            Ok(())
        }
    }
}

/// Resident memory of this process in MB, where `ps` exists.
fn rss_mb() -> Option<u64> {
    let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().ok()? / 1024)
}
