//! The loaded Whisper model and one transcription pass.

use std::path::Path;

use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

use crate::VoiceError;
use crate::audio::WHISPER_SAMPLE_RATE;

/// whisper.cpp scales well to a few threads and poorly beyond; leaving cores
/// free also keeps the rest of the desktop responsive.
const MAX_THREADS: usize = 4;

/// whisper.cpp rejects or mishandles clips right at the one-second mark, so
/// short commands are padded with silence to a little over that.
const MIN_SAMPLES: usize = (WHISPER_SAMPLE_RATE as usize * 11) / 10;

/// A model in memory. Dropping this frees all of it (weights, GPU buffers,
/// decoder state).
pub(crate) struct Loaded {
    pub id: &'static str,
    // Declared before the context so it is dropped first.
    state: WhisperState,
    _context: WhisperContext,
    /// The language found for the recording in progress, reused by the live
    /// previews that follow so each one costs a single pass.
    hint: Option<&'static str>,
    /// How the language of the last pass was decided, for diagnostics.
    pub language_note: String,
}

impl Loaded {
    pub fn load(id: &'static str, path: &Path) -> Result<Self, VoiceError> {
        // Without this whisper.cpp prints dozens of lines to stderr per load.
        whisper_rs::install_logging_hooks();
        let fail = |e: whisper_rs::WhisperError| {
            VoiceError::Transcribe(format!(
                "could not load the {id} model ({e:?}); the file may be damaged, delete it and download it again"
            ))
        };
        let context = open(path).map_err(fail)?;
        let state = context.create_state().map_err(fail)?;
        Ok(Self {
            id,
            state,
            _context: context,
            hint: None,
            language_note: String::new(),
        })
    }

    /// Transcribe 16 kHz mono audio. `language` is "auto" or a code Whisper
    /// knows (already validated by the caller).
    ///
    /// `preview` is a live look at a recording still in progress: it reuses
    /// the language found by the previous preview. The final pass always
    /// decides the language afresh, from the whole recording.
    pub fn transcribe(
        &mut self,
        mut samples: Vec<f32>,
        language: &str,
        preview: bool,
        names: Option<&[String]>,
    ) -> Result<String, VoiceError> {
        if samples.len() < MIN_SAMPLES {
            samples.resize(MIN_SAMPLES, 0.0);
        }
        // "auto" picks between the languages OnTheFly supports. Whisper's own
        // detection chooses from 99 and, on a short command, readily lands
        // on Icelandic or Spanish.
        let detected = match (language == "auto", preview, self.hint) {
            (false, _, _) => {
                self.language_note = format!("{language} (set by the user)");
                None
            }
            (true, true, Some(hint)) => Some(hint),
            (true, _, _) => self.detect(&samples),
        };
        self.hint = if preview { detected } else { None };
        let language = detected.unwrap_or(language);
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(thread_count() as i32);
        params.set_language(Some(language));
        params.set_translate(false);
        // One utterance in, one line of text out.
        params.set_single_segment(true);
        params.set_no_timestamps(true);
        params.set_no_context(true);
        // Names to expect, spelled as they should be written.
        let expected = names.map(|own| crate::vocabulary::prompt(language, own));
        if let Some(expected) = &expected {
            params.set_initial_prompt(expected);
        }
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

        let seconds = samples.len() as f32 / crate::WHISPER_SAMPLE_RATE as f32;
        self.state
            .full(params, &samples)
            .map_err(|e| VoiceError::Transcribe(format!("{e:?}")))?;
        drop(samples);

        let mut text = String::new();
        let mut no_speech = 0.0f32;
        for segment in self.state.as_iter() {
            no_speech = no_speech.max(segment.no_speech_probability());
            if let Ok(part) = segment.to_str_lossy() {
                text.push_str(&part);
            }
        }
        // For the trace log, lengths only: tells an empty result that the
        // model produced nothing from one that was filtered out afterwards.
        let raw = text.trim().chars().count();
        let text = clean_transcript(&text, no_speech);
        if !preview {
            self.language_note.push_str(&format!(
                "; {seconds:.1} s of speech, {raw} raw characters, no-speech {no_speech:.2}"
            ));
        }
        // Nobody speaks this fast: over a clip too short to hold the words,
        // the model has recited the expected names or invented a sentence.
        if text.chars().count() as f32 > MAX_CHARS_PER_SECOND * seconds.max(0.5) {
            return Ok(String::new());
        }
        Ok(text)
    }
}

impl Loaded {
    /// Which of Vietnamese, English and Japanese this audio most likely is. `None` when
    /// detection fails, leaving Whisper to its own guess.
    fn detect(&mut self, samples: &[f32]) -> Option<&'static str> {
        let threads = thread_count();
        self.state.pcm_to_mel(samples, threads).ok()?;
        let (_, probabilities) = self.state.lang_detect(0, threads).ok()?;
        let of = |code: &str| {
            whisper_rs::get_lang_id(code).and_then(|id| probabilities.get(id as usize).copied())
        };
        let (vi, en, ja) = (of("vi")?, of("en")?, of("ja").unwrap_or(0.0));
        let chosen = choose_language(vi, en, ja);
        self.language_note =
            format!("{chosen} (Vietnamese {vi:.3}, English {en:.3}, Japanese {ja:.3})");
        Some(chosen)
    }
}

/// Whisper leans towards English on short clips, and a Vietnamese command
/// full of app names ("mở Safari", "vào Gmail") sounds half English to it.
/// So English has to win clearly; otherwise it is Vietnamese.
const ENGLISH_MUST_LEAD_BY: f32 = 3.0;

/// Japanese sounds like neither of the others, so it only has to be the
/// likeliest of the three, and clearly likelier than Vietnamese.
const JAPANESE_MUST_LEAD_VIETNAMESE_BY: f32 = 2.0;

/// "Automatic" means one of the three languages OnTheFly is built around;
/// Whisper's own guess over a hundred languages lands on Spanish or
/// Icelandic for a short command.
fn choose_language(vietnamese: f32, english: f32, japanese: f32) -> &'static str {
    if japanese > english && japanese > vietnamese * JAPANESE_MUST_LEAD_VIETNAMESE_BY {
        "ja"
    } else if english > vietnamese * ENGLISH_MUST_LEAD_BY {
        "en"
    } else {
        "vi"
    }
}

fn open(path: &Path) -> Result<WhisperContext, whisper_rs::WhisperError> {
    // Flash attention is faster and uses less memory; the only thing it
    // excludes is DTW token timestamps, which are not used here.
    let mut params = WhisperContextParameters::default();
    params.flash_attn(true);
    // Escape hatch for a misbehaving GPU driver, and a way to measure the
    // CPU path on a machine that has a GPU.
    if std::env::var_os("ONTHEFLY_VOICE_CPU").is_some() {
        params.use_gpu(false);
    }

    // Non-ASCII paths are fine on Windows too: whisper.cpp widens the UTF-8
    // path itself when built with MSVC.
    WhisperContext::new_with_params(path, params)
}

fn thread_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(1, MAX_THREADS)
}

/// Is `code` something `set_language` accepts?
pub(crate) fn is_known_language(code: &str) -> bool {
    // whisper.cpp logs unknown codes to stderr unless the hooks are in place.
    whisper_rs::install_logging_hooks();
    code == "auto" || (!code.contains('\0') && whisper_rs::get_lang_id(code).is_some())
}

/// Phrases Whisper tends to invent over noise. Compared against the whole
/// transcript (lower-case, punctuation removed) and only when the model
/// itself thought the clip was probably not speech.
const PHANTOM_PHRASES: &[&str] = &[
    "thank you",
    "thanks",
    "thank you very much",
    "thanks for watching",
    "thank you for watching",
    "you",
    "bye",
    "bye bye",
    "so",
    "okay",
    "i",
    "the",
];

/// Subtitle credits from the training data. Never something a user dictates,
/// so these are dropped wherever they appear.
const PHANTOM_CREDITS: &[&str] = &[
    "amara.org",
    "ghiền mì gõ",
    "subscribe cho kênh",
    "la la school",
    "subtitles by",
    "thanks for watching",
];

const NO_SPEECH_SUSPICIOUS: f32 = 0.5;

/// Fast speech is about 15 to 20 characters a second in the languages
/// offered; more than this was not said.
const MAX_CHARS_PER_SECOND: f32 = 30.0;

/// Tidy the raw model output and drop the usual non-speech inventions.
pub(crate) fn clean_transcript(raw: &str, no_speech_probability: f32) -> String {
    // Remove sound annotations such as "[BLANK_AUDIO]", "(music)", "*sigh*".
    let mut text = String::with_capacity(raw.len());
    let mut closer: Option<char> = None;
    for c in raw.chars() {
        match closer {
            Some(end) if c == end => closer = None,
            Some(_) => {}
            None => match c {
                '[' => closer = Some(']'),
                '(' => closer = Some(')'),
                '*' => closer = Some('*'),
                '♪' | '♫' => {}
                _ => text.push(c),
            },
        }
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");

    let lower = text.to_lowercase();
    if PHANTOM_CREDITS.iter().any(|credit| lower.contains(credit)) {
        return String::new();
    }
    let bare: String = lower
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect();
    let bare = bare.split_whitespace().collect::<Vec<_>>().join(" ");
    if bare.is_empty() {
        return String::new();
    }
    if no_speech_probability >= NO_SPEECH_SUSPICIOUS && PHANTOM_PHRASES.contains(&bare.as_str()) {
        return String::new();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_whitespace_and_annotations() {
        assert_eq!(
            clean_transcript(" Open the downloads folder.\n", 0.0),
            "Open the downloads folder."
        );
        assert_eq!(clean_transcript("[BLANK_AUDIO]", 0.0), "");
        assert_eq!(clean_transcript(" (silence) ", 0.0), "");
        assert_eq!(
            clean_transcript("[Music] Open  Safari (laughs)", 0.0),
            "Open Safari"
        );
        assert_eq!(clean_transcript("*sighs* ♪ ♪", 0.0), "");
        assert_eq!(clean_transcript(" ... ", 0.0), "");
        assert_eq!(clean_transcript("", 0.9), "");
    }

    #[test]
    fn drops_phantom_phrases_only_when_the_model_doubts_itself() {
        assert_eq!(clean_transcript(" Thank you.", 0.8), "");
        assert_eq!(clean_transcript(" Thank you.", 0.1), "Thank you.");
        assert_eq!(clean_transcript(" you", 0.6), "");
        // A real command is kept even with a high no-speech score.
        assert_eq!(
            clean_transcript(" Close this window", 0.9),
            "Close this window"
        );
    }

    #[test]
    fn drops_subtitle_credits_always() {
        assert_eq!(
            clean_transcript("Subtitles by the Amara.org community", 0.0),
            ""
        );
        assert_eq!(
            clean_transcript(
                "Hãy subscribe cho kênh Ghiền Mì Gõ Để không bỏ lỡ những video hấp dẫn",
                0.0
            ),
            ""
        );
        assert_eq!(
            clean_transcript("Mở thư mục tải về", 0.0),
            "Mở thư mục tải về"
        );
    }

    #[test]
    fn english_has_to_win_clearly() {
        assert_eq!(choose_language(0.40, 0.45, 0.0), "vi");
        assert_eq!(choose_language(0.20, 0.55, 0.0), "vi");
        assert_eq!(choose_language(0.10, 0.60, 0.0), "en");
        assert_eq!(choose_language(0.0, 0.0, 0.0), "vi");
        assert_eq!(choose_language(0.001, 0.9, 0.0), "en");
        // Japanese when it leads both; not on a near tie with Vietnamese.
        assert_eq!(choose_language(0.05, 0.10, 0.80), "ja");
        assert_eq!(choose_language(0.30, 0.05, 0.40), "vi");
        assert_eq!(choose_language(0.02, 0.60, 0.30), "en");
    }

    #[test]
    fn language_codes() {
        assert!(is_known_language("auto"));
        assert!(is_known_language("en"));
        assert!(is_known_language("vi"));
        assert!(!is_known_language("xx"));
        assert!(!is_known_language(""));
        assert!(!is_known_language("e\0n"));
    }

    #[test]
    fn never_asks_for_more_than_four_threads() {
        assert!((1..=MAX_THREADS).contains(&thread_count()));
    }
}
