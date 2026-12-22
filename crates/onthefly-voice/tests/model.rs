//! Tests that need a real model file and speech clips, so they only run when
//! told where those are:
//!
//! ```text
//! ONTHEFLY_TEST_MODELS_DIR=/path/with/ggml-tiny-q5_1.bin \
//! ONTHEFLY_TEST_ENGLISH_WAV=/path/to/open-the-downloads-folder.wav \
//!   cargo test -p onthefly-voice --test model -- --nocapture
//! ```
//!
//! Without both variables every test here passes trivially. The WAV should
//! say "open the downloads folder".

use std::path::PathBuf;
use std::time::Duration;

use onthefly_voice::{VoiceEngine, VoiceError};

mod common {
    pub mod wav;
}

fn fixtures() -> Option<(PathBuf, Vec<f32>)> {
    let models = PathBuf::from(std::env::var_os("ONTHEFLY_TEST_MODELS_DIR")?);
    let wav = PathBuf::from(std::env::var_os("ONTHEFLY_TEST_ENGLISH_WAV")?);
    Some((models, common::wav::read_wav_16k_mono(&wav).expect("readable WAV")))
}

fn normalise(text: &str) -> String {
    text.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loads_lazily_transcribes_and_unloads_when_idle() {
    let Some((models, speech)) = fixtures() else { return };
    let engine = VoiceEngine::with_idle_unload(models, Duration::from_millis(400));
    assert!(engine.models().iter().any(|m| m.id == "tiny" && m.downloaded), "put ggml-tiny-q5_1.bin in ONTHEFLY_TEST_MODELS_DIR");
    assert_eq!(engine.loaded_model(), None, "nothing is loaded at construction");

    // Silence and a tap must not even load the model.
    assert_eq!(engine.transcribe_samples(&vec![0.0; 16_000 * 3], "tiny", "en").await.unwrap(), "");
    assert_eq!(engine.transcribe_samples(&speech[..3_000.min(speech.len())], "tiny", "en").await.unwrap(), "");
    assert_eq!(engine.loaded_model(), None);

    let text = engine.transcribe_samples(&speech, "tiny", "en").await.unwrap();
    assert_eq!(normalise(&text), "open the downloads folder");
    assert_eq!(engine.loaded_model().as_deref(), Some("tiny"));

    // A second use inside the idle window keeps the model and pushes the
    // deadline back.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let auto = engine.transcribe_samples(&speech, "tiny", "auto").await.unwrap();
    assert_eq!(normalise(&auto), "open the downloads folder");
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(engine.loaded_model().as_deref(), Some("tiny"), "the first timer must have been replaced");

    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(engine.loaded_model(), None, "the model is freed after the idle time");

    // It comes back on demand, and can be freed by hand.
    assert_eq!(normalise(&engine.transcribe_samples(&speech, "tiny", "en").await.unwrap()), "open the downloads folder");
    engine.unload();
    assert_eq!(engine.loaded_model(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unload_during_a_transcription_takes_effect_when_it_ends() {
    let Some((models, speech)) = fixtures() else { return };
    let engine = VoiceEngine::new(models);
    let worker = engine.clone();
    let job = tokio::spawn(async move { worker.transcribe_samples(&speech, "tiny", "en").await });
    // Ask for the unload while the model is loading or running.
    tokio::time::sleep(Duration::from_millis(30)).await;
    engine.unload();
    assert_eq!(normalise(&job.await.unwrap().unwrap()), "open the downloads folder");
    assert_eq!(engine.loaded_model(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switching_models_replaces_the_loaded_one() {
    let Some((models, speech)) = fixtures() else { return };
    let engine = VoiceEngine::new(models);
    if !engine.models().iter().any(|m| m.id == "base" && m.downloaded) {
        return;
    }
    engine.transcribe_samples(&speech, "tiny", "en").await.unwrap();
    assert_eq!(engine.loaded_model().as_deref(), Some("tiny"));
    let text = engine.transcribe_samples(&speech, "base", "en").await.unwrap();
    assert_eq!(normalise(&text), "open the downloads folder");
    assert_eq!(engine.loaded_model().as_deref(), Some("base"));
    assert_eq!(engine.transcribe_samples(&speech, "small-ish", "en").await, Err(VoiceError::UnknownModel("small-ish".into())));
}
