//! Declarative UI builders for FilmCraft Caption Generator with progressive disclosure and setup flows.

use std::path::Path;

use filmcraft_ext_sdk::api::{CaptionCueInput, SelectOption, StatusTone, TimelineInfo, UiNode};
use filmcraft_ext_sdk::{
    badge, banner, button, checkbox, collapsible_group, color_picker, cue_review_list, divider,
    group, heading, log_view, muted, number_input, primary_button, progress, row, select, slider,
    tabs, text, text_input,
};

use crate::CaptionGeneratorExt;
use crate::JobProgress;
use crate::engine::{MODEL_CATALOG, VAD_MODEL_ID, is_valid_ggml_file, models_dir, whisper_engine_download_info};
use crate::engine_setup::{
    EngineSource, MANUAL_INSTALL_URL, PersistedSetup, QualityPreset, SetupStatus, model_meta,
    recommendation_summary, recommended_model_id, vad_installed, validate_local_engine_binary,
    validate_local_model_file,
};
use crate::hinglish::{SUPPORTED_LANGUAGES, ScriptMode};
use crate::presets::CaptionPreset;

fn hint(msg: &str) -> UiNode {
    muted(format!("hint:{msg}"))
}

pub(crate) struct RenderPanelCtx<'a> {
    pub data_dir: &'a Path,
    pub prog: &'a JobProgress,
    pub cues: &'a [CaptionCueInput],
    pub sel_cue: Option<usize>,
    pub logs: &'a [String],
    pub setup: &'a PersistedSetup,
    pub setup_status: &'a SetupStatus,
    pub timeline_info: Option<&'a TimelineInfo>,
}

pub(crate) fn render_main_panel(
    ext: &CaptionGeneratorExt,
    rc: RenderPanelCtx<'_>,
) -> Vec<UiNode> {
    let prog = rc.prog;
    let cues = rc.cues;
    let setup = rc.setup;
    let setup_status = rc.setup_status;
    let mut nodes = vec![heading("FilmCraft Caption Generator")];

    if let Some(tl) = rc.timeline_info {
        let sync_line = match &tl.active_sequence {
            Some(seq) => {
                let fps = if seq.frame_rate_den <= 1 {
                    format!("{} fps", seq.frame_rate_num)
                } else {
                    format!("{:.2} fps", seq.frame_rate_num as f64 / seq.frame_rate_den as f64)
                };
                format!(
                    "{} · {fps} · {:.1}s · {} clip(s) selected",
                    seq.name, seq.duration_seconds, tl.selected_clips.len()
                )
            }
            None => "No sequence open in FilmCraft.".into(),
        };
        nodes.push(muted(sync_line));
    }

    // Compact unified status banner (never overwhelming raw multi-line errors)
    if prog.running {
        nodes.push(progress(prog.fraction, &prog.status));
        nodes.push(row(vec![
            banner(StatusTone::Neutral, &prog.status),
            button("cancel_job", "Cancel", true),
        ]));
    } else if let Some(err) = &prog.error {
        let retry_btn = if ext.last_failed_download.is_some() {
            primary_button("retry_download", "Retry", true)
        } else {
            button("clear_error", "Dismiss", true)
        };
        nodes.push(row(vec![banner(StatusTone::Error, err.clone()), retry_btn]));
        if ext.last_failed_download.is_some() {
            nodes.push(row(vec![
                button(
                    format!("open_url:{MANUAL_INSTALL_URL}"),
                    "Manual Setup Instructions...",
                    true,
                ),
                button("goto_engine_tab", "Open Engine and Models", true),
            ]));
        }
    } else if !setup_status.ready {
        let action_btn = if setup.source_mode == EngineSource::Local {
            primary_button("goto_engine_tab", "Configure Local Files", true)
        } else {
            primary_button("ask_dl_required", "Download required files", true)
        };
        let summary = if setup.source_mode == EngineSource::Local {
            "Local engine or model path needs attention in Engine and Models.".to_string()
        } else {
            format!("Setup required: {}", setup_status.download_summary)
        };
        nodes.push(row(vec![banner(StatusTone::Warning, summary), action_btn]));

        if ext.confirm_required_download {
            nodes.push(render_consent_download_card(ext, setup_status));
        }
    } else {
        nodes.push(row(vec![
            banner(
                StatusTone::Good,
                format!(
                    "Engine ready · {} · {} ({})",
                    setup_status.engine_name,
                    setup_status.active_model_label,
                    setup_status.active_source
                ),
            ),
            button("goto_engine_tab", "Engine and Models", true),
        ]));
    }

    let review_label = format!("Review ({})", cues.len());
    let tab_body = match ext.active_tab {
        0 => render_generate_tab(ext, prog, setup, setup_status, rc.timeline_info),
        1 => render_review_tab(ext, cues, rc.sel_cue),
        2 => render_style_tab(ext),
        _ => render_engine_tab(ext, rc.data_dir, setup, setup_status),
    };

    nodes.push(tabs(
        "main_tabs",
        ext.active_tab,
        vec![
            ("generate", "Generate"),
            ("review", &review_label),
            ("style", "Style and Presets"),
            ("engine", "Engine and Models"),
        ],
        tab_body,
    ));
    nodes.push(divider());
    nodes.push(collapsible_group(
        "Activity Log",
        false,
        vec![log_view("logs", rc.logs.to_vec())],
    ));
    nodes
}

fn render_consent_download_card(
    ext: &CaptionGeneratorExt,
    setup_status: &SetupStatus,
) -> UiNode {
    group(
        "Download Required Speech-to-Text Files",
        vec![
            text(format!(
                "Downloads needed (~{} MB total): {}",
                setup_status.download_total_mb, setup_status.download_summary
            )),
            muted("Files are downloaded directly from official GitHub & Hugging Face releases (MIT license) and stay local to FilmCraft."),
            checkbox(
                "dl_consent_check",
                format!(
                    "I agree to download these open-source files (~{} MB)",
                    setup_status.download_total_mb
                ),
                ext.setup_consent_checked,
            ),
            hint("Consent is remembered for future setup downloads."),
            row(vec![
                primary_button(
                    "confirm_dl_required",
                    "Download Now",
                    ext.setup_consent_checked,
                ),
                button("cancel_dl_required", "Cancel", true),
            ]),
        ],
    )
}

fn render_generate_tab(
    ext: &CaptionGeneratorExt,
    prog: &JobProgress,
    setup: &PersistedSetup,
    setup_status: &SetupStatus,
    tl: Option<&TimelineInfo>,
) -> Vec<UiNode> {
    let source_opts = vec![
        SelectOption::new("selected_clips", "Selected Audio or Video Clip(s)"),
        SelectOption::new("active_sequence", "Entire Active Sequence"),
        SelectOption::new("in_out", "Selected Timeline Range (In -> Out)"),
        SelectOption::new("selected_media", "Selected Project Audio or Video Item"),
    ];
    let lang_opts: Vec<_> = SUPPORTED_LANGUAGES
        .iter()
        .map(|l| SelectOption::new(l.code, l.label))
        .collect();
    let script_opts: Vec<_> = ScriptMode::ALL
        .iter()
        .map(|s| SelectOption::new(s.id(), s.label()))
        .collect();
    let preset_opts: Vec<_> = CaptionPreset::ALL
        .iter()
        .map(|p| SelectOption::new(p.id(), p.label()))
        .collect();
    let quality_opts: Vec<_> = QualityPreset::SELECTABLE
        .iter()
        .map(|q| SelectOption::new(q.id(), q.label()))
        .chain(if setup.quality_preset == QualityPreset::Custom {
            Some(SelectOption::new("custom", "Custom"))
        } else {
            None
        })
        .collect();
    let model_opts: Vec<_> = MODEL_CATALOG
        .iter()
        .map(|m| {
            let meta = model_meta(m.id);
            SelectOption::new(m.id, format!("{} (~{} MB · {})", meta.short_name, m.size_mb, meta.speed))
        })
        .collect();
    let device_opts = vec![
        SelectOption::new("auto", format!("Auto ({})", ext.gpu.name)),
        SelectOption::new("gpu", "NVIDIA GPU (CUDA)"),
        SelectOption::new("cpu", "CPU Fallback"),
    ];

    let is_hindi_or_hinglish = matches!(ext.language.as_str(), "hinglish" | "hi-Latn" | "hi-Deva");
    let language_row = if is_hindi_or_hinglish {
        row(vec![
            select("language", "Language", &ext.language, lang_opts),
            select("script_mode", "Output Script", ext.script_mode.id(), script_opts),
        ])
    } else {
        select("language", "Language", &ext.language, lang_opts)
    };

    let gen_label = if prog.running {
        "Generating Captions..."
    } else if !setup_status.ready {
        "Generate Captions (Finish Setup Above First)"
    } else {
        "Generate Captions"
    };

    let source_hint = match ext.audio_source.as_str() {
        "selected_clips" => {
            let n = tl.map_or(0, |t| t.selected_clips.iter().filter(|c| c.has_audio).count());
            if n > 0 {
                hint(&format!("{n} selected timeline clip(s) with audio ready."))
            } else {
                hint("No clip with audio selected on timeline — select a clip or choose Entire Active Sequence.")
            }
        }
        "active_sequence" => {
            let n = tl.map_or(0, |t| t.audio_clips.len());
            hint(&format!("Transcribes enabled audio tracks across the active sequence ({n} audio clip(s))."))
        }
        "in_out" => hint("Transcribes sequence audio between Mark In and Mark Out points."),
        _ => hint("Transcribes the selected audio or video item from the Project panel."),
    };

    vec![
        group(
            "",
            vec![
                select("audio_source", "Audio Source", &ext.audio_source, source_opts),
                source_hint,
                language_row,
                select("preset", "Caption Preset", ext.preset.id(), preset_opts),
            ],
        ),
        row(vec![primary_button(
            "generate_btn",
            gen_label,
            !prog.running && setup_status.ready,
        )]),
        collapsible_group(
            "Advanced",
            false,
            vec![
                select(
                    "quality_preset",
                    "Quality",
                    setup.quality_preset.id(),
                    quality_opts,
                ),
                hint("Balanced picks the best model and beam settings automatically."),
                select("model_id", "Whisper Model", &ext.model_id, model_opts),
                hint("Small or Base is recommended for Hinglish; larger models improve accuracy."),
                select("device", "Processing Device", ext.device.id(), device_opts),
                hint("Auto uses NVIDIA CUDA when available and falls back to CPU."),
                number_input("quality_beam", "Beam Size", f64::from(ext.quality_beam), 1.0, 8.0, 1.0),
                hint("Beam Size: higher is more accurate but slower."),
                checkbox("word_timestamps", "Word-level Timestamps", ext.word_timestamps),
                hint("Times each word individually for tighter sync and phrase breaks."),
                checkbox("use_vad", "Silence Handling (Silero VAD)", ext.use_vad),
                hint("Skips non-speech silence so timestamps stay locked to dialogue."),
                checkbox("speaker_labels", "Speaker Labels", ext.seg.speaker_labels),
                hint("Includes speaker tags when speaker changes are detected."),
            ],
        ),
        collapsible_group(
            "Caption Segmentation",
            false,
            vec![
                row(vec![button("reset_segmentation", "Reset to Preset", true)]),
                text("Length"),
                number_input("seg_words", "Words per Caption", ext.seg.words_per_caption as f64, 1.0, 24.0, 1.0),
                hint("Target maximum words per subtitle before starting the next cue."),
                number_input("seg_chars", "Characters per Line", ext.seg.max_chars_per_line as f64, 12.0, 80.0, 1.0),
                hint("Maximum characters per line before wrapping text."),
                number_input("seg_lines", "Max Lines", ext.seg.max_lines as f64, 1.0, 3.0, 1.0),
                hint("Maximum lines stacked in a single caption."),
                divider(),
                text("Timing"),
                slider("seg_min_dur", "Min Duration", ext.seg.min_duration_s, 0.2, 3.0, " s"),
                hint("Shortest time a caption remains visible on screen."),
                slider("seg_max_dur", "Max Duration", ext.seg.max_duration_s, 1.0, 12.0, " s"),
                hint("Longest time before splitting a continuous phrase."),
                slider("seg_cps", "Reading Speed", ext.seg.max_cps, 8.0, 35.0, " ch/s"),
                hint("Maximum comfortable reading speed in characters per second."),
                divider(),
                text("Smart splitting"),
                checkbox("seg_sentence", "Sentence Segmentation", ext.seg.sentence_segmentation),
                hint("Start a new caption cleanly after sentence-ending punctuation."),
                checkbox("seg_silence", "Silence-Aware Split", ext.seg.silence_aware),
                hint("Prefer splitting captions at natural pauses in speech."),
                checkbox("seg_punct", "Keep Punctuation", ext.seg.preserve_punctuation),
                hint("Keep commas, periods, and question marks in generated captions."),
                checkbox("seg_highlight", "Highlight Keywords (<mark>)", ext.seg.highlight_keywords),
                hint("Emphasize salient words using the preset highlight colour."),
            ],
        ),
    ]
}

fn render_review_tab(
    ext: &CaptionGeneratorExt,
    cues: &[CaptionCueInput],
    sel_cue: Option<usize>,
) -> Vec<UiNode> {
    let review_items: Vec<_> = cues
        .iter()
        .enumerate()
        .map(|(i, c)| filmcraft_ext_sdk::api::CueReviewItem {
            index: i,
            start_seconds: c.start_seconds,
            end_seconds: c.end_seconds,
            text: c.text.clone(),
            speaker: c.speaker.clone(),
        })
        .collect();

    vec![
        group(
            "Timeline Insertion",
            vec![
                text_input("track_name", "Track Name", &ext.track_name, "AI Captions"),
                checkbox("replace_track", "Replace existing captions on target track", ext.replace_track),
                row(vec![primary_button("add_to_timeline", "Add Captions to Timeline", !cues.is_empty())]),
            ],
        ),
        collapsible_group(
            "Find and Replace in Review",
            false,
            vec![
                text_input("find_text", "Find", &ext.find_text, "Word to find..."),
                text_input("replace_text", "Replace", &ext.replace_text, "Replacement..."),
                button("replace_all_btn", "Replace All", !cues.is_empty() && !ext.find_text.is_empty()),
            ],
        ),
        cue_review_list("review_cues", review_items, sel_cue, true),
        group(
            "Export Subtitle File",
            vec![
                select(
                    "export_format",
                    "Format",
                    &ext.export_format,
                    vec![
                        SelectOption::new("srt", "SubRip (.srt)"),
                        SelectOption::new("vtt", "WebVTT (.vtt)"),
                    ],
                ),
                text_input("export_filename", "Work Dir Output File", &ext.export_filename, "captions.srt"),
                checkbox("export_bom", "Include UTF-8 BOM", ext.export_bom),
                button("export_captions", "Export Captions", !cues.is_empty()),
            ],
        ),
    ]
}

fn render_style_tab(ext: &CaptionGeneratorExt) -> Vec<UiNode> {
    let preset_opts: Vec<_> = CaptionPreset::ALL
        .iter()
        .map(|p| SelectOption::new(p.id(), p.label()))
        .collect();
    vec![
        row(vec![
            select("preset", "Active Preset", ext.preset.id(), preset_opts),
            button("reset_style_preset", "Reset Preset", true),
        ]),
        group("Live Caption Preview", Vec::new()),
        group(
            "Typography",
            vec![
                text_input("style_font", "Font Family", &ext.style.font, "Inter"),
                select(
                    "style_font_style",
                    "Weight",
                    &ext.style.font_style,
                    vec![
                        SelectOption::new("Regular", "Regular"),
                        SelectOption::new("Medium", "Medium"),
                        SelectOption::new("SemiBold", "SemiBold"),
                        SelectOption::new("Bold", "Bold"),
                    ],
                ),
                slider("style_size", "Font Size", f64::from(ext.style.size), 18.0, 140.0, " px"),
                slider("style_line_spacing", "Line Spacing", f64::from(ext.style.line_spacing), 0.9, 2.5, "x"),
            ],
        ),
        group(
            "Placement",
            vec![
                select(
                    "style_align",
                    "Align",
                    &ext.style.align,
                    vec![
                        SelectOption::new("left", "Left"),
                        SelectOption::new("center", "Center"),
                        SelectOption::new("right", "Right"),
                    ],
                ),
                select(
                    "style_anchor",
                    "Anchor",
                    &ext.style.anchor,
                    vec![
                        SelectOption::new("top", "Top"),
                        SelectOption::new("middle", "Middle"),
                        SelectOption::new("bottom", "Bottom"),
                    ],
                ),
                slider("style_margin", "Edge Margin", f64::from(ext.style.margin), 0.0, 0.45, ""),
            ],
        ),
        group(
            "Colours",
            vec![
                color_picker("style_color", "Text Colour", ext.style.color),
                checkbox("style_bg", "Background Box", ext.style.background),
                color_picker("style_bg_color", "Background Colour", ext.style.background_color),
            ],
        ),
        group(
            "Effects",
            vec![
                slider("style_outline", "Outline Width", f64::from(ext.style.outline), 0.0, 20.0, " px"),
                color_picker("style_outline_color", "Outline Colour", ext.style.outline_color),
                slider("style_shadow", "Shadow Softness", f64::from(ext.style.shadow), 0.0, 20.0, " px"),
                color_picker("style_shadow_color", "Shadow Colour", ext.style.shadow_color),
                slider("style_shadow_dx", "Shadow Offset X", f64::from(ext.style.shadow_offset[0]), -24.0, 24.0, " px"),
                slider("style_shadow_dy", "Shadow Offset Y", f64::from(ext.style.shadow_offset[1]), -24.0, 24.0, " px"),
                color_picker("style_highlight_color", "Keyword Highlight Colour", ext.style.highlight_color),
            ],
        ),
    ]
}

fn render_engine_tab(
    ext: &CaptionGeneratorExt,
    data_dir: &Path,
    setup: &PersistedSetup,
    setup_status: &SetupStatus,
) -> Vec<UiNode> {
    let rec_id = recommended_model_id(&ext.gpu, &ext.language);
    let backend_opts = vec![
        SelectOption::new("auto", "Auto (whisper.cpp -> Faster-Whisper)"),
        SelectOption::new("whisper_cpp", "whisper.cpp (GGML CUDA/CPU)"),
        SelectOption::new("faster_whisper", "Faster-Whisper CLI"),
    ];
    let (_, _, eng_mb) = whisper_engine_download_info(&ext.gpu);

    let mut nodes = vec![
        group(
            "Engine Status and Hardware",
            vec![
                row(vec![
                    badge(
                        if setup_status.ready { StatusTone::Good } else { StatusTone::Warning },
                        if setup_status.ready { "Engine ready" } else { "Setup incomplete" },
                    ),
                    text(format!(
                        "Active Source: {} · Binary {} · Model {}",
                        setup_status.active_source,
                        if setup_status.engine_ready { "OK" } else { "Missing" },
                        if setup_status.model_ready { "OK" } else { "Missing" }
                    )),
                ]),
                text(format!("Detected Accelerator: {} (variant: {})", ext.gpu.name, ext.gpu.variant)),
                muted(recommendation_summary(&ext.gpu, &ext.language)),
                select("backend", "Engine Backend", ext.backend.id(), backend_opts),
                row(vec![
                    button("ask_dl_engine", format!("Download whisper.cpp (~{eng_mb} MB)"), true),
                    button(format!("open_url:{MANUAL_INSTALL_URL}"), "Manual Instructions...", true),
                ]),
            ],
        ),
    ];

    if ext.confirm_download_engine {
        let (src, url, mb) = whisper_engine_download_info(&ext.gpu);
        nodes.push(group(
            "Confirm Engine Download",
            vec![
                banner(StatusTone::Warning, format!("Download ~{mb} MB from {src}? URL: {url}")),
                row(vec![
                    primary_button("confirm_dl_engine", "Confirm Download Engine", true),
                    button("cancel_dl_engine", "Cancel", true),
                ]),
            ],
        ));
    }

    if let Some(mid) = &ext.confirm_download_model {
        let (mb, lic) = MODEL_CATALOG
            .iter()
            .find(|m| m.id == mid)
            .map(|m| (m.size_mb, m.license))
            .unwrap_or((1, "MIT"));
        nodes.push(group(
            "Confirm Model Download",
            vec![
                banner(StatusTone::Warning, format!("Download `{mid}` (~{mb} MB, {lic} license)?")),
                row(vec![
                    primary_button("confirm_dl_model", format!("Download {mid}"), true),
                    button("cancel_dl_model", "Cancel", true),
                ]),
            ],
        ));
    }

    let mut model_rows = Vec::new();
    for m in MODEL_CATALOG {
        let meta = model_meta(m.id);
        let installed = is_valid_ggml_file(&models_dir(data_dir).join(m.id));
        let is_selected = ext.model_id == m.id && setup.source_mode == EngineSource::Downloaded;
        let is_recommended = m.id == rec_id || m.id == "ggml-small.bin" || m.id == "ggml-base.bin";

        let rec_tag = if m.id == rec_id {
            " · Recommended"
        } else if is_recommended && matches!(m.id, "ggml-small.bin" | "ggml-base.bin") {
            " · Recommended for Hinglish"
        } else {
            ""
        };

        let mut btns = Vec::new();
        if installed {
            if is_selected {
                btns.push(badge(StatusTone::Good, "Selected"));
            } else {
                btns.push(primary_button(format!("select_model:{}", m.id), "Select", true));
            }
            btns.push(button(format!("delete_model:{}", m.id), "Delete", true));
        } else {
            btns.push(primary_button(
                format!("ask_dl_model:{}", m.id),
                format!("Download ({} MB)", m.size_mb),
                true,
            ));
        }

        model_rows.push(group(
            format!("{} (~{} MB{rec_tag})", meta.short_name, m.size_mb),
            vec![
                muted(format!("Speed: {} · Accuracy: {} · {}", meta.speed, meta.accuracy, meta.hinglish_hint)),
                row(btns),
            ],
        ));
    }

    let vad_ok = vad_installed(data_dir);
    model_rows.push(group(
        "Silero VAD v5.1.2 (~1 MB)",
        vec![
            muted("Improves silence-aware caption breaks around pauses."),
            row(vec![
                if vad_ok {
                    badge(StatusTone::Good, "Installed")
                } else {
                    badge(StatusTone::Neutral, "Optional")
                },
                if vad_ok {
                    button(format!("delete_model:{VAD_MODEL_ID}"), "Delete", true)
                } else {
                    button(format!("ask_dl_model:{VAD_MODEL_ID}"), "Download (~1 MB)", true)
                },
            ]),
        ],
    ));

    nodes.push(group("Available Models", model_rows));

    let local_bin_valid = validate_local_engine_binary(&setup.local_engine_path).is_ok();
    let local_mod_valid = validate_local_model_file(&setup.local_model_path).is_ok();

    nodes.push(group(
        "Use Local Model and Binary",
        vec![
            muted("Use your own existing whisper-cli executable and GGML .bin model without downloading."),
            row(vec![
                button("browse_local_engine", "Browse Engine...", true),
                button("browse_local_model", "Browse Model...", true),
            ]),
            text_input(
                "local_engine_path",
                "Local Engine Binary",
                &setup.local_engine_path,
                "C:/tools/whisper-cli.exe",
            ),
            text_input(
                "local_model_path",
                "Local Model (.bin)",
                &setup.local_model_path,
                "C:/models/ggml-small.bin",
            ),
            row(vec![
                primary_button(
                    "save_local_setup",
                    "Use Local Model",
                    !setup.local_engine_path.trim().is_empty() && !setup.local_model_path.trim().is_empty(),
                ),
                button(
                    "use_downloaded_source",
                    "Use Downloaded Files",
                    setup.source_mode == EngineSource::Local,
                ),
            ]),
            muted(format!(
                "Local check: binary {}, model {}",
                if local_bin_valid { "valid" } else { "not verified" },
                if local_mod_valid { "valid GGML" } else { "not verified" }
            )),
        ],
    ));

    nodes.push(collapsible_group(
        "Mirror Settings (Optional)",
        false,
        vec![
            text_input(
                "custom_mirror",
                "Custom Mirror Base URL",
                &ext.custom_mirror,
                "https://your-mirror.example/whisper",
            ),
            checkbox(
                "use_mirror_fallback",
                "Fallback to ModelScope if Hugging Face fails",
                ext.use_mirror_fallback,
            ),
        ],
    ));

    nodes
}
