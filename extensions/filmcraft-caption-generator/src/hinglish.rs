//! Multilingual, Hindi (Devanagari & Roman), and Hinglish mixed-script caption handling.
//!
//! Carefully preserves naturally spoken Hindi-English combinations without blindly converting English
//! words to Devanagari or mutating meaning.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScriptMode {
    /// Preserve natural Whisper output (ideal when using English + Roman Hinglish prompts).
    #[default]
    AutoPreserve,
    /// Keep Hindi words in Devanagari while keeping natural English terms untouched.
    Devanagari,
    /// Transliterate any Devanagari words into Roman script (Hinglish) while keeping ASCII English untouched.
    RomanHinglish,
}

impl ScriptMode {
    pub const ALL: [Self; 3] = [Self::AutoPreserve, Self::Devanagari, Self::RomanHinglish];

    pub fn id(self) -> &'static str {
        match self {
            Self::AutoPreserve => "auto",
            Self::Devanagari => "devanagari",
            Self::RomanHinglish => "roman",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::AutoPreserve => "Auto / Mixed Script",
            Self::Devanagari => "Devanagari (Hindi Script)",
            Self::RomanHinglish => "Romanized Hinglish (Latin)",
        }
    }

    pub fn from_id(s: &str) -> Self {
        match s {
            "devanagari" => Self::Devanagari,
            "roman" => Self::RomanHinglish,
            _ => Self::AutoPreserve,
        }
    }
}

pub struct LanguageEntry {
    pub code: &'static str,
    pub label: &'static str,
    pub whisper_lang: &'static str,
}

pub const SUPPORTED_LANGUAGES: &[LanguageEntry] = &[
    LanguageEntry { code: "auto", label: "Auto-detect", whisper_lang: "auto" },
    LanguageEntry { code: "en", label: "English", whisper_lang: "en" },
    LanguageEntry { code: "hinglish", label: "Hinglish (Hindi + English Mix)", whisper_lang: "hi" },
    LanguageEntry { code: "hi-Latn", label: "Hindi (Roman Script)", whisper_lang: "hi" },
    LanguageEntry { code: "hi-Deva", label: "Hindi (Devanagari)", whisper_lang: "hi" },
    LanguageEntry { code: "es", label: "Spanish", whisper_lang: "es" },
    LanguageEntry { code: "fr", label: "French", whisper_lang: "fr" },
    LanguageEntry { code: "de", label: "German", whisper_lang: "de" },
    LanguageEntry { code: "ja", label: "Japanese", whisper_lang: "ja" },
    LanguageEntry { code: "ko", label: "Korean", whisper_lang: "ko" },
    LanguageEntry { code: "zh", label: "Chinese", whisper_lang: "zh" },
    LanguageEntry { code: "pt", label: "Portuguese", whisper_lang: "pt" },
    LanguageEntry { code: "ar", label: "Arabic", whisper_lang: "ar" },
    LanguageEntry { code: "ru", label: "Russian", whisper_lang: "ru" },
    LanguageEntry { code: "it", label: "Italian", whisper_lang: "it" },
    LanguageEntry { code: "nl", label: "Dutch", whisper_lang: "nl" },
    LanguageEntry { code: "tr", label: "Turkish", whisper_lang: "tr" },
    LanguageEntry { code: "id", label: "Indonesian", whisper_lang: "id" },
    LanguageEntry { code: "bn", label: "Bengali", whisper_lang: "bn" },
    LanguageEntry { code: "ta", label: "Tamil", whisper_lang: "ta" },
    LanguageEntry { code: "te", label: "Telugu", whisper_lang: "te" },
    LanguageEntry { code: "mr", label: "Marathi", whisper_lang: "mr" },
    LanguageEntry { code: "pa", label: "Punjabi", whisper_lang: "pa" },
    LanguageEntry { code: "ur", label: "Urdu", whisper_lang: "ur" },
];

pub fn resolve_whisper_language(code: &str) -> &'static str {
    SUPPORTED_LANGUAGES
        .iter()
        .find(|e| e.code == code)
        .map(|e| e.whisper_lang)
        .unwrap_or("auto")
}

/// Provides non-intrusive initial prompts guiding Whisper's script without fabricating content.
pub fn recommended_initial_prompt(lang_code: &str, script: ScriptMode) -> Option<String> {
    match (lang_code, script) {
        ("hinglish", ScriptMode::RomanHinglish | ScriptMode::AutoPreserve) | ("hi-Latn", _) => Some(
            "Namaste friends, aaj ki video mein hum project editing, timeline sync, aur audio settings cover karenge.".into(),
        ),
        ("hinglish", ScriptMode::Devanagari) | ("hi-Deva", ScriptMode::Devanagari) => {
            Some("नमस्ते दोस्तों, आज हम project setup और timeline editing के बारे में बात करेंगे।".into())
        }
        ("hi-Deva", ScriptMode::RomanHinglish) => Some(
            "Namaste doston, aaj hum natural Hindi aur English mix baat kar rahe hain.".into(),
        ),
        _ => None,
    }
}

/// Applies script normalization conservatively without altering English words or semantic meaning.
pub fn process_caption_text(raw: &str, lang_code: &str, script: ScriptMode, preserve_punctuation: bool) -> String {
    let mut text = raw.trim().to_string();
    let effective_script = if script == ScriptMode::AutoPreserve && matches!(lang_code, "hinglish" | "hi-Latn") {
        ScriptMode::RomanHinglish
    } else {
        script
    };

    if effective_script == ScriptMode::RomanHinglish && contains_devanagari(&text) {
        text = devanagari_to_roman(&text);
    }

    if !preserve_punctuation {
        text = strip_trailing_punctuation(&text);
    }

    collapse_spaces(&text)
}

fn contains_devanagari(s: &str) -> bool {
    s.chars().any(|c| ('\u{0900}'..='\u{097F}').contains(&c))
}

/// Clean Devanagari -> conversational Roman Hinglish transliterator.
/// Purely preserves all ASCII/English words, numbers, markup tags, and punctuation untouched.
pub fn devanagari_to_roman(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    let mut buf = String::new();

    for ch in input.chars() {
        if ('\u{0900}'..='\u{097F}').contains(&ch) {
            buf.push(ch);
        } else {
            if !buf.is_empty() {
                out.push_str(&transliterate_deva_word(&buf));
                buf.clear();
            }
            out.push(ch);
        }
    }
    if !buf.is_empty() {
        out.push_str(&transliterate_deva_word(&buf));
    }
    out
}

fn is_matra_or_mark(c: char) -> bool {
    matches!(
        c,
        '\u{093E}'..='\u{094D}' | '\u{0901}'..='\u{0903}' | '\u{093C}' | '\u{0962}' | '\u{0963}'
    )
}

fn consonant_roman(c: char) -> Option<&'static str> {
    Some(match c {
        'क' => "k", 'ख' => "kh", 'ग' => "g", 'घ' => "gh", 'ङ' => "ng",
        'च' => "ch", 'छ' => "chh", 'ज' => "j", 'झ' => "jh", 'ञ' => "ny",
        'ट' => "t", 'ठ' => "th", 'ड' => "d", 'ढ' => "dh", 'ण' => "n",
        'त' => "t", 'थ' => "th", 'द' => "d", 'ध' => "dh", 'न' => "n",
        'प' => "p", 'फ' => "ph", 'ब' => "b", 'भ' => "bh", 'म' => "m",
        'य' => "y", 'र' => "r", 'ल' => "l", 'व' => "v",
        'श' => "sh", 'ष' => "sh", 'स' => "s", 'ह' => "h", 'ळ' => "l",
        '\u{0958}' => "q", '\u{0959}' => "kh", '\u{095A}' => "gh", '\u{095B}' => "z",
        '\u{095C}' => "r", '\u{095D}' => "rh", '\u{095E}' => "f", '\u{095F}' => "y",
        _ => return None,
    })
}

fn vowel_roman(c: char) -> Option<&'static str> {
    Some(match c {
        'अ' => "a", 'आ' => "aa", 'इ' => "i", 'ई' => "ee", 'उ' => "u", 'ऊ' => "oo",
        'ऋ' => "ri", 'ए' => "e", 'ऐ' => "ai", 'ओ' => "o", 'औ' => "au",
        _ => return None,
    })
}

fn matra_roman(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{093E}' => "aa", // ा
        '\u{093F}' => "i",  // ि
        '\u{0940}' => "ee", // ी
        '\u{0941}' => "u",  // ु
        '\u{0942}' => "oo", // ू
        '\u{0943}' => "ri", // ृ
        '\u{0947}' => "e",  // े
        '\u{0948}' => "ai", // ै
        '\u{094B}' => "o",  // ो
        '\u{094C}' => "au", // ौ
        '\u{0945}' => "ae", // ॅ
        '\u{0949}' => "o",  // ऑ
        _ => return None,
    })
}

fn transliterate_deva_word(word: &str) -> String {
    // Handle frequent Hinglish irregulars for natural readability before character fallback.
    match word {
        "मैं" => return "main".into(),
        "मेरा" => return "mera".into(),
        "मेरी" => return "meri".into(),
        "मेरे" => return "mere".into(),
        "हूँ" => return "hoon".into(),
        "है" => return "hai".into(),
        "हैं" => return "hain".into(),
        "था" => return "tha".into(),
        "थी" => return "thi".into(),
        "थे" => return "the".into(),
        "नहीं" => return "nahi".into(),
        "हाँ" => return "haan".into(),
        "क्या" => return "kya".into(),
        "और" => return "aur".into(),
        "के" => return "ke".into(),
        "की" => return "ki".into(),
        "का" => return "ka".into(),
        "को" => return "ko".into(),
        "में" => return "mein".into(),
        "से" => return "se".into(),
        "पर" => return "par".into(),
        "यह" | "ये" => return "yeh".into(),
        "वह" | "वो" => return "woh".into(),
        "कर" => return "kar".into(),
        "तो" => return "toh".into(),
        "भी" => return "bhi".into(),
        "ही" => return "hi".into(),
        _ => {}
    }

    let chars: Vec<char> = word.chars().collect();
    let mut out = String::with_capacity(chars.len() * 2);
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        // Handle nukta consonant digraphs (e.g. फ + ़ -> f).
        if i + 1 < chars.len() && chars[i + 1] == '\u{093C}' {
            let base = match ch {
                'क' => "q", 'ख' => "kh", 'ग' => "gh", 'ज' => "z", 'ड' => "r", 'ढ' => "rh", 'फ' => "f",
                _ => consonant_roman(ch).unwrap_or(""),
            };
            out.push_str(base);
            i += 2;
            let has_following_matra = i < chars.len() && is_matra_or_mark(chars[i]);
            if !has_following_matra && i < chars.len() {
                out.push('a');
            }
            continue;
        }

        if let Some(c_str) = consonant_roman(ch) {
            out.push_str(c_str);
            let next = chars.get(i + 1).copied();
            match next {
                Some('\u{094D}') => {
                    // Virama (halant): suppress inherent schwa and consume virama.
                    i += 2;
                }
                Some(m) if matra_roman(m).is_some() => {
                    out.push_str(matra_roman(m).unwrap_or(""));
                    i += 2;
                }
                _ => {
                    // Hindi conversational schwa deletion at word end.
                    if i + 1 < chars.len() {
                        out.push('a');
                    }
                    i += 1;
                }
            }
        } else if let Some(v_str) = vowel_roman(ch) {
            out.push_str(v_str);
            i += 1;
        } else if matches!(ch, '\u{0901}' | '\u{0902}') {
            out.push('n');
            i += 1;
        } else if ch == '\u{0903}' {
            out.push('h');
            i += 1;
        } else if matches!(ch, '।' | '॥') {
            out.push('.');
            i += 1;
        } else if let Some(d) = ch.to_digit(10) {
            // Devanagari digits ०..९
            out.push_str(&d.to_string());
            i += 1;
        } else {
            i += 1;
        }
    }
    out
}

fn strip_trailing_punctuation(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, ',' | '.' | ';' | ':'))
        .collect()
}

fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for word in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hinglish_preserves_english_words_and_converts_devanagari() {
        let mixed = "नमस्ते everyone, कल project timeline review है।";
        let roman = process_caption_text(mixed, "hinglish", ScriptMode::RomanHinglish, true);
        assert!(roman.contains("everyone"));
        assert!(roman.contains("project timeline review"));
        assert!(roman.contains("namaste"));
        assert!(roman.contains("kal"));
        assert!(roman.contains("hai"));

        let english = "Please export this sequence at 23.976 fps.";
        assert_eq!(process_caption_text(english, "hinglish", ScriptMode::RomanHinglish, true), english);

        let deva = "नमस्ते दोस्तों";
        assert_eq!(process_caption_text(deva, "hi-Deva", ScriptMode::Devanagari, true), deva);
    }
}
