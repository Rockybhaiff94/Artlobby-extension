//! WAV decoding, Raunen 16-tap Blackman-windowed polyphase sinc resampler (16 kHz mono),
//! -1.0 dBFS peak normalizer, range slicing, and silence detection.
//!
//! Adapted from Raunen (`js/lib/wav.js`, MIT License).

use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::Path;

pub const TARGET_SAMPLE_RATE: u32 = 16_000;
const SINC_TAPS: isize = 16;

#[derive(Clone, Debug)]
pub struct DecodedAudio {
    pub sample_rate: u32,
    pub mono: Vec<f32>,
}

/// Reads any PCM-16, PCM-24, PCM-32, or IEEE Float32 WAV file into mono f32 samples in `[-1.0, 1.0]`.
pub fn read_wav_mono(path: &Path) -> Result<DecodedAudio, String> {
    let mut reader = BufReader::new(File::open(path).map_err(|e| format!("open WAV {}: {e}", path.display()))?);
    let mut header = [0u8; 12];
    reader.read_exact(&mut header).map_err(|e| format!("read WAV header: {e}"))?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return Err("invalid WAV header (expected RIFF/WAVE)".into());
    }

    let mut audio_format: u16 = 0;
    let mut channels: u16 = 0;
    let mut sample_rate: u32 = 0;
    let mut bits_per_sample: u16 = 0;
    let mut raw_data: Option<Vec<u8>> = None;

    loop {
        let mut chunk_hdr = [0u8; 8];
        if reader.read_exact(&mut chunk_hdr).is_err() {
            break;
        }
        let cid = &chunk_hdr[0..4];
        let clen = u32::from_le_bytes([chunk_hdr[4], chunk_hdr[5], chunk_hdr[6], chunk_hdr[7]]) as usize;
        if cid == b"fmt " {
            let mut fmt_buf = vec![0u8; clen];
            reader.read_exact(&mut fmt_buf).map_err(|e| format!("read fmt chunk: {e}"))?;
            if fmt_buf.len() < 16 {
                return Err("WAV fmt chunk shorter than 16 bytes".into());
            }
            audio_format = u16::from_le_bytes([fmt_buf[0], fmt_buf[1]]);
            channels = u16::from_le_bytes([fmt_buf[2], fmt_buf[3]]);
            sample_rate = u32::from_le_bytes([fmt_buf[4], fmt_buf[5], fmt_buf[6], fmt_buf[7]]);
            bits_per_sample = u16::from_le_bytes([fmt_buf[14], fmt_buf[15]]);
        } else if cid == b"data" {
            let mut buf = vec![0u8; clen];
            reader.read_exact(&mut buf).map_err(|e| format!("read data chunk: {e}"))?;
            raw_data = Some(buf);
            if clen % 2 == 1 {
                let _ = reader.read_exact(&mut [0u8; 1]);
            }
            break;
        } else {
            let skip = clen + (clen % 2);
            let mut discard = vec![0u8; skip.min(64 * 1024)];
            let mut rem = skip;
            while rem > 0 {
                let n = rem.min(discard.len());
                reader.read_exact(&mut discard[..n]).map_err(|e| format!("skip chunk: {e}"))?;
                rem -= n;
            }
        }
    }

    let data = raw_data.ok_or_else(|| "WAV missing data chunk".to_string())?;
    if channels == 0 || sample_rate == 0 {
        return Err("invalid WAV channel count or sample rate".into());
    }
    let ch = usize::from(channels);
    let mono = match (audio_format, bits_per_sample) {
        (1, 16) => {
            let frames = data.len() / (2 * ch);
            let mut out = Vec::with_capacity(frames);
            for f in 0..frames {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let i = (f * ch + c) * 2;
                    let s = i16::from_le_bytes([data[i], data[i + 1]]) as f32 / 32768.0;
                    sum += s;
                }
                out.push(sum / ch as f32);
            }
            out
        }
        (1, 24) => {
            let frames = data.len() / (3 * ch);
            let mut out = Vec::with_capacity(frames);
            for f in 0..frames {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let i = (f * ch + c) * 3;
                    let sign = if data[i + 2] & 0x80 != 0 { 0xFF } else { 0x00 };
                    let s = i32::from_le_bytes([data[i], data[i + 1], data[i + 2], sign]) as f32 / 8_388_608.0;
                    sum += s;
                }
                out.push(sum / ch as f32);
            }
            out
        }
        (1, 32) => {
            let frames = data.len() / (4 * ch);
            let mut out = Vec::with_capacity(frames);
            for f in 0..frames {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let i = (f * ch + c) * 4;
                    let s = i32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as f32 / 2_147_483_648.0;
                    sum += s;
                }
                out.push(sum / ch as f32);
            }
            out
        }
        (3, 32) => {
            let frames = data.len() / (4 * ch);
            let mut out = Vec::with_capacity(frames);
            for f in 0..frames {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let i = (f * ch + c) * 4;
                    let s = f32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
                    sum += s;
                }
                out.push(sum / ch as f32);
            }
            out
        }
        _ => return Err(format!("unsupported WAV format code={audio_format} bits={bits_per_sample}")),
    };

    Ok(DecodedAudio { sample_rate, mono })
}

/// Raunen 16-tap Blackman-windowed sinc resampler.
pub fn resample_polyphase_sinc(samples: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if samples.is_empty() || from_rate == 0 || to_rate == 0 || from_rate == to_rate {
        return samples.to_vec();
    }
    let ratio = f64::from(from_rate) / f64::from(to_rate);
    let out_len = ((samples.len() as f64) / ratio).round().max(1.0) as usize;
    let cutoff = if to_rate < from_rate { (f64::from(to_rate) / f64::from(from_rate)).min(1.0) } else { 1.0 };
    let n_len = (2 * SINC_TAPS) as f64;
    let src_len = samples.len() as isize;
    let mut out = Vec::with_capacity(out_len);

    for i in 0..out_len {
        let src_pos = (i as f64) * ratio;
        let center = src_pos.floor() as isize;
        let mut acc = 0.0f64;
        let mut norm = 0.0f64;
        for tap in (-SINC_TAPS + 1)..=SINC_TAPS {
            let idx = center + tap;
            if idx < 0 || idx >= src_len {
                continue;
            }
            let x = src_pos - idx as f64;
            let sinc = if x.abs() < 1e-7 {
                cutoff
            } else {
                let pi_x = std::f64::consts::PI * x * cutoff;
                cutoff * pi_x.sin() / pi_x
            };
            let w_pos = (tap + SINC_TAPS) as f64 / n_len;
            let blackman = 0.42
                - 0.5 * (2.0 * std::f64::consts::PI * w_pos).cos()
                + 0.08 * (4.0 * std::f64::consts::PI * w_pos).cos();
            let weight = sinc * blackman;
            acc += f64::from(samples[idx as usize]) * weight;
            norm += weight;
        }
        let val = if norm.abs() > 1e-8 { acc / norm } else { 0.0 };
        out.push((val as f32).clamp(-1.0, 1.0));
    }
    out
}

/// Normalizes audio in-place so peak level reaches `target_dbfs` (e.g. `-1.0`).
pub fn peak_normalize(samples: &mut [f32], target_dbfs: f32) -> f32 {
    let peak = samples.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    if peak <= 1e-6 {
        return peak;
    }
    let target = 10.0f32.powf(target_dbfs / 20.0);
    let gain = target / peak;
    if (gain - 1.0).abs() > 0.01 {
        for s in samples.iter_mut() {
            *s = (*s * gain).clamp(-1.0, 1.0);
        }
    }
    target
}

pub fn write_pcm16_wav(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    let data_bytes = (samples.len() * 2) as u32;
    let mut file = File::create(path).map_err(|e| format!("create WAV {}: {e}", path.display()))?;
    file.write_all(b"RIFF").map_err(|e| e.to_string())?;
    file.write_all(&(36 + data_bytes).to_le_bytes()).map_err(|e| e.to_string())?;
    file.write_all(b"WAVE").map_err(|e| e.to_string())?;
    file.write_all(b"fmt ").map_err(|e| e.to_string())?;
    file.write_all(&16u32.to_le_bytes()).map_err(|e| e.to_string())?;
    file.write_all(&1u16.to_le_bytes()).map_err(|e| e.to_string())?;
    file.write_all(&1u16.to_le_bytes()).map_err(|e| e.to_string())?;
    file.write_all(&sample_rate.to_le_bytes()).map_err(|e| e.to_string())?;
    file.write_all(&(sample_rate * 2).to_le_bytes()).map_err(|e| e.to_string())?;
    file.write_all(&2u16.to_le_bytes()).map_err(|e| e.to_string())?;
    file.write_all(&16u16.to_le_bytes()).map_err(|e| e.to_string())?;
    file.write_all(b"data").map_err(|e| e.to_string())?;
    file.write_all(&data_bytes.to_le_bytes()).map_err(|e| e.to_string())?;
    let mut pcm = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        let q = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        pcm.extend_from_slice(&q.to_le_bytes());
    }
    file.write_all(&pcm).map_err(|e| e.to_string())?;
    Ok(())
}

/// Prepares a Whisper-ready 16 kHz mono WAV from any WAV source, optionally normalizing to -1 dBFS.
pub fn prepare_for_whisper(src: &Path, dst: &Path, normalize: bool) -> Result<f64, String> {
    let decoded = read_wav_mono(src)?;
    let mut mono_16k = resample_polyphase_sinc(&decoded.mono, decoded.sample_rate, TARGET_SAMPLE_RATE);
    if normalize {
        peak_normalize(&mut mono_16k, -1.0);
    }
    let dur = mono_16k.len() as f64 / f64::from(TARGET_SAMPLE_RATE);
    write_pcm16_wav(dst, &mono_16k, TARGET_SAMPLE_RATE)?;
    Ok(dur)
}

/// Extracts `[start_sec, end_sec]` out of a prepared 16 kHz mono WAV for segment re-transcription.
pub fn slice_wav_range(src: &Path, dst: &Path, start_sec: f64, end_sec: f64) -> Result<(), String> {
    let decoded = read_wav_mono(src)?;
    let sr = f64::from(decoded.sample_rate);
    let a = ((start_sec.max(0.0) * sr).floor() as usize).min(decoded.mono.len());
    let b = ((end_sec.max(start_sec) * sr).ceil() as usize).min(decoded.mono.len());
    let slice = &decoded.mono[a..b];
    write_pcm16_wav(dst, slice, decoded.sample_rate)
}

/// Detects silent intervals (for silence-aware cue segmentation fallback when VAD binary is absent).
pub fn detect_silence_gaps(samples: &[f32], sample_rate: u32, threshold_db: f32, min_silence_ms: u32) -> Vec<(f64, f64)> {
    if samples.is_empty() || sample_rate == 0 {
        return Vec::new();
    }
    let threshold_lin = 10.0f32.powf(threshold_db / 20.0);
    let win = (sample_rate as usize / 50).max(1); // 20 ms windows
    let min_windows = ((u64::from(min_silence_ms) * u64::from(sample_rate)) / (1000 * win as u64)).max(1) as usize;
    let mut gaps = Vec::new();
    let mut silent_start: Option<usize> = None;

    for (idx, chunk) in samples.chunks(win).enumerate() {
        let rms = (chunk.iter().map(|&x| x * x).sum::<f32>() / chunk.len() as f32).sqrt();
        if rms < threshold_lin {
            if silent_start.is_none() {
                silent_start = Some(idx);
            }
        } else if let Some(s) = silent_start.take()
            && idx - s >= min_windows
        {
            let t0 = (s * win) as f64 / f64::from(sample_rate);
            let t1 = (idx * win) as f64 / f64::from(sample_rate);
            gaps.push((t0, t1));
        }
    }
    if let Some(s) = silent_start {
        let total = samples.len() / win;
        if total > s + min_windows {
            let t0 = (s * win) as f64 / f64::from(sample_rate);
            let t1 = samples.len() as f64 / f64::from(sample_rate);
            gaps.push((t0, t1));
        }
    }
    gaps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polyphase_sinc_resamples_48k_to_16k_and_normalizes() {
        let mut sine = Vec::with_capacity(48_000);
        for i in 0..48_000 {
            let t = i as f32 / 48_000.0;
            sine.push(0.25 * (2.0 * std::f32::consts::PI * 440.0 * t).sin());
        }
        let mut out = resample_polyphase_sinc(&sine, 48_000, 16_000);
        assert_eq!(out.len(), 16_000);
        let peak = peak_normalize(&mut out, -1.0);
        assert!(peak > 0.85 && peak <= 0.90);

        let tmp = tempfile::tempdir().unwrap();
        let wav = tmp.path().join("tone.wav");
        write_pcm16_wav(&wav, &out, 16_000).unwrap();
        let sliced = tmp.path().join("slice.wav");
        slice_wav_range(&wav, &sliced, 0.25, 0.75).unwrap();
        let dec = read_wav_mono(&sliced).unwrap();
        assert_eq!(dec.sample_rate, 16_000);
        assert!((dec.mono.len() as f64 / 16_000.0 - 0.5).abs() < 0.02);
    }
}
