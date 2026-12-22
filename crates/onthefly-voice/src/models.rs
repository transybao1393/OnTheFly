//! The model catalogue: quantised GGML files from the official
//! `ggerganov/whisper.cpp` repository on Hugging Face, pinned to one commit.

use std::path::{Path, PathBuf};

/// Commit of `ggerganov/whisper.cpp` on Hugging Face that every URL is pinned
/// to, so a later push to that repository cannot change what users download.
const HF_COMMIT: &str = "5359861c739e955e79d9a303bcbc70fb988958b1";

pub(crate) struct ModelSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub file: &'static str,
    pub size_bytes: u64,
    /// Lower-case hex SHA-256 of the file.
    pub sha256: &'static str,
    pub note: &'static str,
}

impl ModelSpec {
    pub fn url(&self) -> String {
        format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/{HF_COMMIT}/{}", self.file)
    }

    pub fn path(&self, models_dir: &Path) -> PathBuf {
        models_dir.join(self.file)
    }

    /// Cheap check: the file is there and has the catalogue size. The hash is
    /// verified once, when the download finishes.
    pub fn is_downloaded(&self, models_dir: &Path) -> bool {
        std::fs::metadata(self.path(models_dir)).map(|m| m.is_file() && m.len() == self.size_bytes).unwrap_or(false)
    }

    pub fn size_mb(&self) -> u32 {
        (self.size_bytes as f64 / 1_000_000.0).round() as u32
    }
}

/// All four are multilingual, so "auto" language detection works with each.
pub(crate) const CATALOGUE: &[ModelSpec] = &[
    ModelSpec {
        id: "tiny",
        name: "Tiny",
        file: "ggml-tiny-q5_1.bin",
        size_bytes: 32_152_673,
        sha256: "818710568da3ca15689e31a743197b520007872ff9576237bda97bd1b469c3d7",
        note: "Fastest and lightest. Fine for short English commands, weak in other languages.",
    },
    ModelSpec {
        id: "base",
        name: "Base",
        file: "ggml-base-q5_1.bin",
        size_bytes: 59_707_625,
        sha256: "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898",
        note: "Recommended default: quick, with good English accuracy.",
    },
    ModelSpec {
        id: "small",
        name: "Small",
        file: "ggml-small-q5_1.bin",
        size_bytes: 190_085_487,
        sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
        note: "Clearly better for languages other than English, such as Vietnamese. Slower.",
    },
    ModelSpec {
        id: "large-v3-turbo",
        name: "Large v3 Turbo",
        file: "ggml-large-v3-turbo-q5_0.bin",
        size_bytes: 574_041_195,
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
        note: "Best accuracy in every language. Needs the most memory; best with a GPU or Apple Silicon.",
    },
];

pub(crate) fn find(id: &str) -> Option<&'static ModelSpec> {
    CATALOGUE.iter().find(|m| m.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_is_well_formed() {
        for (i, m) in CATALOGUE.iter().enumerate() {
            assert_eq!(m.sha256.len(), 64);
            assert!(m.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
            assert!(m.file.starts_with("ggml-") && m.file.ends_with(".bin"));
            assert!(m.url().starts_with("https://huggingface.co/ggerganov/whisper.cpp/resolve/"));
            assert!(CATALOGUE[..i].iter().all(|other| other.id != m.id && other.file != m.file));
        }
        // The shared settings default must exist here.
        assert!(find(&onthefly_types::Settings::default().voice_model).is_some());
        assert!(find("nope").is_none());
    }
}
