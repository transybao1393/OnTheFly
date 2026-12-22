//! Minimal WAV reader for the examples and the model tests: PCM 16-bit or
//! 32-bit float, any channel count and rate, returned as mono.

use std::path::Path;

/// The file as 16 kHz mono.
#[allow(dead_code)]
pub fn read_wav_16k_mono(path: &Path) -> Result<Vec<f32>, String> {
    let (mono, rate) = read_wav_mono(path)?;
    Ok(onthefly_voice::resample(&mono, rate, onthefly_voice::WHISPER_SAMPLE_RATE))
}

/// The file as mono at its own sample rate.
#[allow(dead_code)]
pub fn read_wav_mono(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }
    let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);

    let (mut format, mut channels, mut rate, mut bits) = (0u16, 0usize, 0u32, 0u16);
    let mut data: Option<&[u8]> = None;
    let mut pos = 12;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let len = u32_at(pos + 4) as usize;
        let body = pos + 8;
        let end = (body + len).min(bytes.len());
        if id == b"fmt " && len >= 16 {
            format = u16_at(body);
            channels = u16_at(body + 2) as usize;
            rate = u32_at(body + 4);
            bits = u16_at(body + 14);
            // WAVE_FORMAT_EXTENSIBLE keeps the real format in the sub-format GUID.
            if format == 0xFFFE && len >= 26 {
                format = u16_at(body + 24);
            }
        } else if id == b"data" {
            data = Some(&bytes[body..end]);
        }
        pos = body + len + (len & 1);
    }
    let data = data.ok_or("no data chunk")?;
    if channels == 0 || rate == 0 {
        return Err("no fmt chunk".into());
    }
    let interleaved: Vec<f32> = match (format, bits) {
        (1, 16) => data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect(),
        (3, 32) => data.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect(),
        other => return Err(format!("unsupported WAV encoding {other:?}; use 16-bit PCM or 32-bit float")),
    };
    let mono: Vec<f32> = interleaved.chunks_exact(channels).map(|frame| frame.iter().sum::<f32>() / channels as f32).collect();
    Ok((mono, rate))
}
