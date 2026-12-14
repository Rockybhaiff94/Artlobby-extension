//! Eight creator and broadcast caption presets with real FilmCraft-renderable styles.
//!
//! Only exposes style attributes natively rendered by FilmCraft (`font`, `font_style`, `size`,
//! `color`, `background`, `background_color`, `align`, `anchor`, `margin`, `line_spacing`,
//! `outline`, `outline_color`, `shadow`, `shadow_color`, `shadow_offset`, `highlight_color`).

use filmcraft_ext_sdk::api::CaptionStyleDto;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SegmentationConfig {
    pub words_per_caption: usize,
    pub max_chars_per_line: usize,
    pub max_lines: usize,
    pub min_duration_s: f64,
    pub max_duration_s: f64,
    pub max_cps: f64,
    pub sentence_segmentation: bool,
    pub silence_aware: bool,
    pub highlight_keywords: bool,
    pub preserve_punctuation: bool,
    pub speaker_labels: bool,
}

impl Default for SegmentationConfig {
    fn default() -> Self {
        Self {
            words_per_caption: 10,
            max_chars_per_line: 42,
            max_lines: 2,
            min_duration_s: 0.8,
            max_duration_s: 6.0,
            max_cps: 20.0,
            sentence_segmentation: true,
            silence_aware: true,
            highlight_keywords: false,
            preserve_punctuation: true,
            speaker_labels: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptionPreset {
    StandardSubtitles,
    YouTubeCaptions,
    GamingCaptions,
    PodcastCaptions,
    MinimalCaptions,
    BoldCreatorCaptions,
    HighlightedKeywordCaptions,
    SocialMediaCaptions,
}

impl CaptionPreset {
    pub const ALL: [Self; 8] = [
        Self::StandardSubtitles,
        Self::YouTubeCaptions,
        Self::GamingCaptions,
        Self::PodcastCaptions,
        Self::MinimalCaptions,
        Self::BoldCreatorCaptions,
        Self::HighlightedKeywordCaptions,
        Self::SocialMediaCaptions,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::StandardSubtitles => "standard",
            Self::YouTubeCaptions => "youtube",
            Self::GamingCaptions => "gaming",
            Self::PodcastCaptions => "podcast",
            Self::MinimalCaptions => "minimal",
            Self::BoldCreatorCaptions => "bold_creator",
            Self::HighlightedKeywordCaptions => "highlighted_keywords",
            Self::SocialMediaCaptions => "social_media",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::StandardSubtitles => "Standard Subtitles",
            Self::YouTubeCaptions => "YouTube Captions",
            Self::GamingCaptions => "Gaming Captions",
            Self::PodcastCaptions => "Podcast Captions",
            Self::MinimalCaptions => "Minimal Captions",
            Self::BoldCreatorCaptions => "Bold Creator Captions",
            Self::HighlightedKeywordCaptions => "Highlighted Keyword Captions",
            Self::SocialMediaCaptions => "Social Media Captions",
        }
    }

    pub fn from_id(id: &str) -> Self {
        Self::ALL.into_iter().find(|p| p.id() == id).unwrap_or(Self::StandardSubtitles)
    }

    pub fn defaults(self) -> (CaptionStyleDto, SegmentationConfig) {
        let base_style = CaptionStyleDto {
            font: "Inter".into(),
            font_style: "SemiBold".into(),
            size: 54.0,
            color: [255, 255, 255, 255],
            background: true,
            background_color: [0, 0, 0, 191],
            align: "center".into(),
            anchor: "bottom".into(),
            margin: 0.08,
            line_spacing: 1.25,
            outline: 0.0,
            outline_color: [0, 0, 0, 255],
            shadow: 0.0,
            shadow_color: [0, 0, 0, 180],
            shadow_offset: [2.0, 2.0],
            highlight_color: [255, 224, 64, 255],
        };
        let base_seg = SegmentationConfig::default();

        match self {
            Self::StandardSubtitles => (base_style, base_seg),
            Self::YouTubeCaptions => (
                CaptionStyleDto {
                    font_style: "Medium".into(),
                    size: 52.0,
                    background: true,
                    background_color: [12, 12, 14, 204],
                    shadow: 2.0,
                    shadow_offset: [1.0, 2.0],
                    margin: 0.08,
                    ..base_style
                },
                SegmentationConfig { words_per_caption: 10, max_chars_per_line: 38, max_lines: 2, ..base_seg },
            ),
            Self::GamingCaptions => (
                CaptionStyleDto {
                    font_style: "Bold".into(),
                    size: 66.0,
                    color: [255, 255, 255, 255],
                    background: false,
                    outline: 5.0,
                    outline_color: [10, 14, 24, 255],
                    shadow: 4.0,
                    shadow_color: [0, 0, 0, 220],
                    shadow_offset: [3.0, 3.0],
                    margin: 0.12,
                    ..base_style
                },
                SegmentationConfig {
                    words_per_caption: 4,
                    max_chars_per_line: 24,
                    max_lines: 1,
                    min_duration_s: 0.45,
                    max_duration_s: 3.0,
                    ..base_seg
                },
            ),
            Self::PodcastCaptions => (
                CaptionStyleDto {
                    font_style: "SemiBold".into(),
                    size: 58.0,
                    color: [248, 244, 232, 255],
                    background: true,
                    background_color: [18, 20, 26, 215],
                    outline: 1.5,
                    shadow: 3.0,
                    margin: 0.10,
                    line_spacing: 1.3,
                    ..base_style
                },
                SegmentationConfig {
                    words_per_caption: 9,
                    max_chars_per_line: 34,
                    max_lines: 2,
                    speaker_labels: true,
                    ..base_seg
                },
            ),
            Self::MinimalCaptions => (
                CaptionStyleDto {
                    font_style: "Regular".into(),
                    size: 46.0,
                    background: false,
                    outline: 2.0,
                    outline_color: [0, 0, 0, 200],
                    shadow: 2.0,
                    margin: 0.07,
                    ..base_style
                },
                SegmentationConfig { words_per_caption: 11, max_chars_per_line: 44, max_lines: 2, ..base_seg },
            ),
            Self::BoldCreatorCaptions => (
                CaptionStyleDto {
                    font_style: "Bold".into(),
                    size: 78.0,
                    background: false,
                    outline: 7.0,
                    outline_color: [0, 0, 0, 255],
                    shadow: 6.0,
                    shadow_color: [0, 0, 0, 230],
                    shadow_offset: [3.0, 4.0],
                    margin: 0.14,
                    ..base_style
                },
                SegmentationConfig {
                    words_per_caption: 3,
                    max_chars_per_line: 20,
                    max_lines: 1,
                    min_duration_s: 0.4,
                    max_duration_s: 2.5,
                    preserve_punctuation: false,
                    ..base_seg
                },
            ),
            Self::HighlightedKeywordCaptions => (
                CaptionStyleDto {
                    font_style: "Bold".into(),
                    size: 72.0,
                    color: [255, 255, 255, 255],
                    background: false,
                    outline: 6.0,
                    outline_color: [0, 0, 0, 255],
                    shadow: 4.0,
                    shadow_offset: [2.0, 3.0],
                    highlight_color: [255, 224, 64, 255],
                    margin: 0.14,
                    ..base_style
                },
                SegmentationConfig {
                    words_per_caption: 4,
                    max_chars_per_line: 22,
                    max_lines: 2,
                    highlight_keywords: true,
                    min_duration_s: 0.5,
                    max_duration_s: 3.0,
                    ..base_seg
                },
            ),
            Self::SocialMediaCaptions => (
                CaptionStyleDto {
                    font_style: "Bold".into(),
                    size: 68.0,
                    background: true,
                    background_color: [16, 16, 20, 175],
                    outline: 3.0,
                    shadow: 4.0,
                    margin: 0.18,
                    ..base_style
                },
                SegmentationConfig {
                    words_per_caption: 4,
                    max_chars_per_line: 24,
                    max_lines: 2,
                    min_duration_s: 0.45,
                    max_duration_s: 2.8,
                    ..base_seg
                },
            ),
        }
    }
}
