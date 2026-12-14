//! Caption segmentation, reading speed control, timeline offset mapping, and SRT/WebVTT export.
//!
//! Adapted from Raunen (`js/lib/subtitles.js`, MIT License).

use filmcraft_ext_sdk::api::{AudioClipSpan, CaptionCueInput};
use serde::{Deserialize, Serialize};

use crate::hinglish::{ScriptMode, process_caption_text};
use crate::presets::SegmentationConfig;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimedToken {
    pub start_s: f64,
    pub end_s: f64,
    pub text: String,
    pub speaker: Option<String>,
}

/// Shapes raw timed tokens/segments into editable caption cues respecting reading speed,
/// silence gaps, sentence boundaries, words/chars/lines caps, and exact timeline offsets.
pub fn build_cues(
    raw_tokens: &[TimedToken],
    silence_gaps: &[(f64, f64)],
    timeline_offset_s: f64,
    spans: &[AudioClipSpan],
    lang_code: &str,
    script: ScriptMode,
    cfg: &SegmentationConfig,
) -> Vec<CaptionCueInput> {
    if raw_tokens.is_empty() {
        return Vec::new();
    }

    let mut clean_tokens: Vec<TimedToken> = Vec::with_capacity(raw_tokens.len());
    for tok in raw_tokens {
        let t = process_caption_text(&tok.text, lang_code, script, cfg.preserve_punctuation);
        if t.is_empty() || is_non_speech_artifact(&t) {
            continue;
        }
        clean_tokens.push(TimedToken {
            start_s: tok.start_s.max(0.0),
            end_s: tok.end_s.max(tok.start_s + 0.05),
            text: t,
            speaker: tok.speaker.clone(),
        });
    }

    if clean_tokens.is_empty() {
        return Vec::new();
    }

    let max_total_chars = cfg.max_chars_per_line.max(10) * cfg.max_lines.clamp(1, 3);
    let mut cues: Vec<CaptionCueInput> = Vec::new();
    let mut group: Vec<TimedToken> = Vec::new();

    for (idx, tok) in clean_tokens.iter().enumerate() {
        if let Some(prev) = group.last() {
            let gap = (tok.start_s - prev.end_s).max(0.0);
            let speaker_changed = cfg.speaker_labels && tok.speaker != prev.speaker;
            let in_silence_gap = cfg.silence_aware
                && (gap >= 0.45
                    || silence_gaps
                        .iter()
                        .any(|&(gs, ge)| prev.end_s <= ge + 0.05 && tok.start_s >= gs - 0.05 && (ge - gs) >= 0.35));
            let group_span_s = prev.end_s - group[0].start_s;
            let cur_text = join_tokens(&group);
            let next_len = cur_text.chars().count() + 1 + tok.text.chars().count();
            let word_count = group.iter().map(|t| t.text.split_whitespace().count()).sum::<usize>();
            let ended_sentence = cfg.sentence_segmentation && ends_sentence(&prev.text);

            let should_flush = speaker_changed
                || in_silence_gap
                || ended_sentence
                || next_len > max_total_chars
                || word_count >= cfg.words_per_caption.max(1)
                || group_span_s >= cfg.max_duration_s.max(cfg.min_duration_s);

            if should_flush && !group.is_empty() {
                cues.push(flush_group(&group, cfg, idx, &clean_tokens));
                group.clear();
            }
        }
        group.push(tok.clone());
    }
    if !group.is_empty() {
        cues.push(flush_group(&group, cfg, clean_tokens.len(), &clean_tokens));
    }

    // Clamp & enforce reading speed + min/max durations and avoid overlaps before mapping to timeline.
    normalize_cue_timings(&mut cues, cfg);

    // Map WAV-relative timestamps to exact FilmCraft timeline timestamps (multi-clip & offset aware).
    for cue in &mut cues {
        let mid = 0.5 * (cue.start_seconds + cue.end_seconds);
        let base_tl = map_wav_time_to_timeline(mid, timeline_offset_s, spans);
        let shift = base_tl - mid;
        cue.start_seconds = (cue.start_seconds + shift).max(0.0);
        cue.end_seconds = (cue.end_seconds + shift).max(cue.start_seconds + cfg.min_duration_s.max(0.1));
    }

    // Guarantee monotonic non-overlapping order after clip boundary mapping.
    cues.sort_by(|a, b| a.start_seconds.total_cmp(&b.start_seconds));
    for i in 1..cues.len() {
        if cues[i - 1].end_seconds > cues[i].start_seconds {
            let trimmed = cues[i].start_seconds;
            if trimmed - cues[i - 1].start_seconds >= 0.15 {
                cues[i - 1].end_seconds = trimmed;
            } else {
                cues[i].start_seconds = cues[i - 1].end_seconds;
                cues[i].end_seconds = cues[i].end_seconds.max(cues[i].start_seconds + 0.15);
            }
        }
    }

    cues
}

fn map_wav_time_to_timeline(wav_t: f64, fallback_offset: f64, spans: &[AudioClipSpan]) -> f64 {
    if spans.is_empty() {
        return wav_t + fallback_offset;
    }
    for sp in spans {
        let end = sp.wav_offset_seconds + sp.duration_seconds;
        if wav_t >= sp.wav_offset_seconds - 0.05 && wav_t <= end + 0.05 {
            return sp.timeline_start_seconds + (wav_t - sp.wav_offset_seconds);
        }
    }
    // Outside known spans (e.g., boundary spillover): anchor from nearest preceding span or fallback offset.
    if let Some(prev) = spans.iter().rev().find(|sp| sp.wav_offset_seconds <= wav_t) {
        return prev.timeline_start_seconds + (wav_t - prev.wav_offset_seconds);
    }
    wav_t + fallback_offset
}

fn flush_group(group: &[TimedToken], cfg: &SegmentationConfig, next_idx: usize, all: &[TimedToken]) -> CaptionCueInput {
    let raw_text = join_tokens(group);
    let mut wrapped = wrap_lines(&raw_text, cfg.max_chars_per_line.max(10), cfg.max_lines.clamp(1, 3));
    if cfg.highlight_keywords {
        wrapped = highlight_salient_word(&wrapped);
    }
    let start = group[0].start_s;
    let mut end = group.last().map(|t| t.end_s).unwrap_or(start + cfg.min_duration_s);

    // Enforce reading speed (`max_cps`) by extending into available gap if needed.
    let char_count = wrapped.chars().count().max(1) as f64;
    let desired_dur = (char_count / cfg.max_cps.max(4.0))
        .max(cfg.min_duration_s)
        .min(cfg.max_duration_s);
    if end - start < desired_dur {
        let next_start = all.get(next_idx).map(|t| t.start_s).unwrap_or(start + desired_dur);
        end = (start + desired_dur).min(next_start).max(end);
    }

    let speaker = if cfg.speaker_labels {
        group[0].speaker.clone()
    } else {
        None
    };

    CaptionCueInput {
        start_seconds: start,
        end_seconds: end,
        start_ticks: None,
        end_ticks: None,
        text: wrapped,
        speaker,
    }
}

fn normalize_cue_timings(cues: &mut [CaptionCueInput], cfg: &SegmentationConfig) {
    let n = cues.len();
    for i in 0..n {
        let min_end = cues[i].start_seconds + cfg.min_duration_s.clamp(0.1, 2.0);
        let max_end = cues[i].start_seconds + cfg.max_duration_s.max(1.0);
        cues[i].end_seconds = cues[i].end_seconds.clamp(min_end, max_end);
        if i + 1 < n && cues[i].end_seconds > cues[i + 1].start_seconds {
            let clamped = cues[i + 1].start_seconds;
            if clamped > cues[i].start_seconds + 0.12 {
                cues[i].end_seconds = clamped;
            } else {
                cues[i + 1].start_seconds = cues[i].end_seconds;
            }
        }
    }
}

fn join_tokens(tokens: &[TimedToken]) -> String {
    let mut out = String::new();
    for tok in tokens {
        let t = tok.text.trim();
        if t.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(t);
    }
    out
}

/// Balanced two/three-line wrapper matching Raunen's line balancing (`subtitles.js`).
pub fn wrap_lines(text: &str, max_chars: usize, max_lines: usize) -> String {
    let clean = text.trim();
    if clean.chars().count() <= max_chars || max_lines <= 1 {
        return clean.to_string();
    }

    let words: Vec<&str> = clean.split_whitespace().collect();
    if words.len() <= 1 {
        return clean.to_string();
    }

    if max_lines == 2 && clean.chars().count() <= max_chars * 2 {
        // Choose split closest to visual midpoint with both lines <= max_chars.
        let total = clean.chars().count();
        let mut best_idx = words.len() / 2;
        let mut best_diff = usize::MAX;
        for split in 1..words.len() {
            let l1 = words[..split].join(" ");
            let l2 = words[split..].join(" ");
            if l1.chars().count() <= max_chars && l2.chars().count() <= max_chars {
                let diff = l1.chars().count().abs_diff(l2.chars().count());
                if diff < best_diff {
                    best_diff = diff;
                    best_idx = split;
                }
            } else {
                let overflow = l1.chars().count().saturating_sub(max_chars)
                    + l2.chars().count().saturating_sub(max_chars)
                    + total;
                if overflow < best_diff && best_diff == usize::MAX {
                    best_idx = split;
                }
            }
        }
        let l1 = words[..best_idx].join(" ");
        let l2 = words[best_idx..].join(" ");
        return format!("{l1}\n{l2}");
    }

    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for w in words {
        let cand_len = if cur.is_empty() { w.chars().count() } else { cur.chars().count() + 1 + w.chars().count() };
        if !cur.is_empty() && cand_len > max_chars && lines.len() + 1 < max_lines {
            lines.push(std::mem::take(&mut cur));
            cur.push_str(w);
        } else {
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(w);
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines.join("\n")
}

/// Adds `<mark>word</mark>` around the most salient content word per cue for Keyword Highlight preset.
pub fn highlight_salient_word(text: &str) -> String {
    if text.contains("<mark>") {
        return text.to_string();
    }
    const STOP: &[&str] = &[
        "the", "and", "that", "this", "with", "from", "have", "what", "your", "they", "mein", "hain", "nahi",
        "kya", "aur", "par", "toh", "hai", "hum",
    ];
    let mut best_word: Option<&str> = None;
    let mut best_score: usize = 0;

    for token in text.split_whitespace() {
        let trimmed = token.trim_matches(|c: char| !c.is_alphanumeric());
        let len = trimmed.chars().count();
        if len >= 4 && !STOP.contains(&trimmed.to_ascii_lowercase().as_str()) && len > best_score {
            best_score = len;
            best_word = Some(token);
        }
    }

    let Some(target) = best_word else {
        return text.to_string();
    };
    // Replace only first occurrence cleanly.
    if let Some(pos) = text.find(target) {
        let mut out = String::with_capacity(text.len() + 13);
        out.push_str(&text[..pos]);
        out.push_str("<mark>");
        out.push_str(target);
        out.push_str("</mark>");
        out.push_str(&text[pos + target.len()..]);
        out
    } else {
        text.to_string()
    }
}

fn ends_sentence(s: &str) -> bool {
    let t = s.trim_end();
    t.ends_with('.') || t.ends_with('?') || t.ends_with('!') || t.ends_with('।')
}

fn is_non_speech_artifact(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "[blank_audio]" | "(blank audio)" | "[music]" | "[applause]" | "[silence]" | "(music)"
    )
}

/// Splits one cue at its text/time midpoint for the Review Panel.
pub fn split_cue_mid(cue: &CaptionCueInput) -> Option<(CaptionCueInput, CaptionCueInput)> {
    let words: Vec<&str> = cue.text.split_whitespace().collect();
    if words.len() < 2 {
        return None;
    }
    let mid_word = words.len() / 2;
    let ratio = mid_word as f64 / words.len() as f64;
    let mid_time = cue.start_seconds + (cue.end_seconds - cue.start_seconds) * ratio;
    let left = CaptionCueInput {
        start_seconds: cue.start_seconds,
        end_seconds: mid_time,
        start_ticks: None,
        end_ticks: None,
        text: words[..mid_word].join(" "),
        speaker: cue.speaker.clone(),
    };
    let right = CaptionCueInput {
        start_seconds: mid_time,
        end_seconds: cue.end_seconds,
        start_ticks: None,
        end_ticks: None,
        text: words[mid_word..].join(" "),
        speaker: cue.speaker.clone(),
    };
    Some((left, right))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_synchronized_hinglish_cues_with_offset_and_clip_gaps() {
        let tokens = vec![
            TimedToken { start_s: 0.2, end_s: 0.7, text: "नमस्ते".into(), speaker: None },
            TimedToken { start_s: 0.7, end_s: 1.2, text: "doston,".into(), speaker: None },
            // Next token starts after a 3-second clip gap in WAV (at wav t = 4.2s)
            TimedToken { start_s: 4.2, end_s: 4.8, text: "timeline".into(), speaker: None },
            TimedToken { start_s: 4.8, end_s: 5.5, text: "sync".into(), speaker: None },
            TimedToken { start_s: 5.5, end_s: 6.1, text: "complete.".into(), speaker: None },
        ];
        let spans = vec![
            AudioClipSpan {
                clip_id: Some(1),
                item_id: Some(10),
                name: "Clip A".into(),
                timeline_start_ticks: 0,
                timeline_start_seconds: 10.0,
                duration_seconds: 2.0,
                source_in_seconds: 3.0,
                wav_offset_seconds: 0.0,
            },
            AudioClipSpan {
                clip_id: Some(2),
                item_id: Some(10),
                name: "Clip B".into(),
                timeline_start_ticks: 0,
                timeline_start_seconds: 14.0,
                duration_seconds: 3.0,
                source_in_seconds: 8.0,
                wav_offset_seconds: 4.0,
            },
        ];

        let cfg = SegmentationConfig { highlight_keywords: true, ..Default::default() };
        let cues = build_cues(&tokens, &[], 10.0, &spans, "hinglish", ScriptMode::RomanHinglish, &cfg);
        assert_eq!(cues.len(), 2);
        assert!(cues[0].text.to_ascii_lowercase().contains("namaste"));
        assert!((cues[0].start_seconds - 10.2).abs() < 0.05);
        assert!((cues[1].start_seconds - 14.2).abs() < 0.05);
        assert!(cues[1].text.contains("<mark>timeline</mark>"));
    }

    #[test]
    fn segments_long_recording_and_splits_cues_cleanly() {
        let mut tokens = Vec::new();
        // Simulate a 120-second recording (240 words across alternating clauses)
        for i in 0..240 {
            let start = i as f64 * 0.5;
            let text = if i % 8 == 7 { "complete." } else if i % 3 == 0 { "आज" } else { "recording" };
            tokens.push(TimedToken {
                start_s: start,
                end_s: start + 0.42,
                text: text.into(),
                speaker: None,
            });
        }
        let cues_roman = build_cues(&tokens, &[], 5.0, &[], "hinglish", ScriptMode::AutoPreserve, &SegmentationConfig::default());
        assert!(cues_roman.len() >= 25, "expected >= 25 segments for 120s audio, got {}", cues_roman.len());
        assert!((cues_roman[0].start_seconds - 5.0).abs() < 0.001);
        assert!(cues_roman.iter().all(|c| c.end_seconds > c.start_seconds));
        // AutoPreserve + hinglish Romanizes Devanagari Hindi while leaving English words untouched
        assert!(cues_roman[0].text.to_ascii_lowercase().contains("aaj") && cues_roman[0].text.contains("recording"));

        // Devanagari mode preserves Hindi Devanagari AND keeps English `recording` untouched
        let cues_deva = build_cues(&tokens, &[], 5.0, &[], "hinglish", ScriptMode::Devanagari, &SegmentationConfig::default());
        assert!(cues_deva[0].text.contains("आज") && cues_deva[0].text.contains("recording"));

        // Non-overlapping ascending timestamps across entire 2-minute timeline
        for w in cues_roman.windows(2) {
            assert!(w[1].start_seconds >= w[0].end_seconds - 0.001);
        }

        // Review split preserves midpoint and text
        let (a, b) = split_cue_mid(&cues_roman[0]).unwrap();
        assert!(a.end_seconds <= b.start_seconds + 0.001);
        assert!(!a.text.is_empty() && !b.text.is_empty());
    }
}
