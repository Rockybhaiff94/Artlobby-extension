//! FilmCraft Caption Generator — Standalone Official Extension built on Raunen (MIT).
//!
//! Communicates exclusively through the official FilmCraft Extension API (`filmcraft-ext-sdk`).

mod caption_panel;
mod engine;
mod engine_setup;
mod hinglish;
mod presets;
mod subtitles;
mod wav;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use filmcraft_ext_sdk::api::{
    AudioClipSpan, AudioSelectionKind, CaptionCueInput, CaptionStyleDto, ExportCaptionsParams,
    ExtractAudioParams, HostEvent, InsertCaptionsParams, TimelineInfo, UiEvent, UiTree,
};
use filmcraft_ext_sdk::{Extension, HostContext, SdkResult, serve_stdio};
use serde_json::{Value, json};

use crate::engine::{
    DeviceMode, EngineBackend, GpuInfo, MODEL_CATALOG, ModelSpec, TranscribeOptions, VAD_HF_URL,
    VAD_MODEL_ID, detect_gpu, download_model, download_whisper_engine, locate_faster_whisper,
    locate_whisper_cli, models_dir, run_transcription,
};
use crate::engine_setup::{
    EngineSource, PersistedSetup, QualityPreset, delete_downloaded_model, evaluate_setup,
    validate_local_engine_binary, validate_local_model_file,
};
use crate::hinglish::ScriptMode;
use crate::presets::{CaptionPreset, SegmentationConfig};

#[derive(Clone, Debug, Default)]
pub(crate) struct JobProgress {
    pub running: bool,
    pub fraction: f32,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FailedDownload {
    Required,
    EngineOnly,
    Model(String),
}

struct SharedState {
    progress: JobProgress,
    cues: Vec<CaptionCueInput>,
    selected_cue: Option<usize>,
    last_wav_path: Option<PathBuf>,
    last_offset_seconds: f64,
    last_spans: Vec<AudioClipSpan>,
    logs: Vec<String>,
    failed_download: Option<FailedDownload>,
}

pub(crate) struct CaptionGeneratorExt {
    pub active_tab: usize,
    pub audio_source: String,
    pub audio_source_user_set: bool,
    pub language: String,
    pub script_mode: ScriptMode,
    pub preset: CaptionPreset,
    pub seg: SegmentationConfig,
    pub style: CaptionStyleDto,
    pub model_id: String,
    pub backend: EngineBackend,
    pub device: DeviceMode,
    pub word_timestamps: bool,
    pub quality_beam: u8,
    pub use_vad: bool,
    pub track_name: String,
    pub replace_track: bool,
    pub export_format: String,
    pub export_filename: String,
    pub export_bom: bool,
    pub find_text: String,
    pub replace_text: String,
    pub custom_mirror: String,
    pub use_mirror_fallback: bool,
    pub confirm_required_download: bool,
    pub setup_consent_checked: bool,
    pub confirm_download_engine: bool,
    pub confirm_download_model: Option<String>,
    pub last_failed_download: Option<FailedDownload>,
    pub gpu: GpuInfo,
    pub setup: PersistedSetup,
    shared: Arc<Mutex<SharedState>>,
    cancel_flag: Arc<AtomicBool>,
}

impl CaptionGeneratorExt {
    fn new() -> Self {
        let gpu = detect_gpu();
        let (style, seg) = CaptionPreset::StandardSubtitles.defaults();
        let language = "hinglish".to_string();
        let (default_model, default_beam) = QualityPreset::Balanced.resolved_params(&gpu, &language);
        Self {
            active_tab: 0,
            audio_source: "selected_clips".into(),
            audio_source_user_set: false,
            language,
            script_mode: ScriptMode::AutoPreserve,
            preset: CaptionPreset::StandardSubtitles,
            seg,
            style,
            model_id: default_model.into(),
            backend: EngineBackend::Auto,
            device: DeviceMode::Auto,
            word_timestamps: true,
            quality_beam: default_beam,
            use_vad: true,
            track_name: "AI Captions".into(),
            replace_track: false,
            export_format: "srt".into(),
            export_filename: "captions.srt".into(),
            export_bom: false,
            find_text: String::new(),
            replace_text: String::new(),
            custom_mirror: String::new(),
            use_mirror_fallback: true,
            confirm_required_download: false,
            setup_consent_checked: false,
            confirm_download_engine: false,
            confirm_download_model: None,
            last_failed_download: None,
            gpu,
            setup: PersistedSetup::default(),
            shared: Arc::new(Mutex::new(SharedState {
                progress: JobProgress::default(),
                cues: Vec::new(),
                selected_cue: None,
                last_wav_path: None,
                last_offset_seconds: 0.0,
                last_spans: Vec::new(),
                logs: vec!["FilmCraft Caption Generator (Raunen-based) initialized.".into()],
                failed_download: None,
            })),
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    fn apply_preset(&mut self, preset: CaptionPreset) {
        self.preset = preset;
        let (style, seg) = preset.defaults();
        self.style = style;
        self.seg = seg;
    }

    fn apply_quality_preset(&mut self, preset: QualityPreset, data_dir: Option<&Path>) {
        self.setup.quality_preset = preset;
        if preset != QualityPreset::Custom {
            let (mid, beam) = preset.resolved_params(&self.gpu, &self.language);
            self.model_id = mid.into();
            self.quality_beam = beam;
        }
        if let Some(dir) = data_dir {
            let _ = self.setup.save(dir);
        }
    }

    fn start_generate(&mut self, ctx: &HostContext) -> SdkResult<()> {
        if let Ok(g) = self.shared.lock()
            && g.progress.running
        {
            return Ok(());
        }

        let status = evaluate_setup(
            &ctx.data_dir,
            self.backend,
            self.device,
            &self.gpu,
            &self.model_id,
            &self.setup,
        );
        if !status.ready {
            if let Ok(mut g) = self.shared.lock() {
                g.progress = JobProgress {
                    running: false,
                    fraction: 0.0,
                    status: "Setup required".into(),
                    error: Some("Download required files or select a local model first.".into()),
                };
                g.failed_download = None;
            }
            return Ok(());
        }

        let tl = ctx.timeline_info().ok();
        if !self.audio_source_user_set {
            self.audio_source = preferred_audio_source(tl.as_ref()).into();
        }
        let source_kind = match self.audio_source.as_str() {
            "active_sequence" => AudioSelectionKind::ActiveSequence,
            "in_out" => AudioSelectionKind::SequenceInOut,
            "selected_media" => AudioSelectionKind::ProjectItems { item_ids: Vec::new() },
            _ => AudioSelectionKind::SelectedClips,
        };

        self.cancel_flag.store(false, Ordering::Relaxed);
        if let Ok(mut g) = self.shared.lock() {
            g.failed_download = None;
            g.progress = JobProgress {
                running: true,
                fraction: 0.05,
                status: "Extracting audio from FilmCraft...".into(),
                error: None,
            };
            g.logs.push("Extracting source audio via FilmCraft Extension API...".into());
        }
        let _ = ctx.invalidate_panel("main");

        let extract_res = ctx.extract_audio(&ExtractAudioParams {
            source: source_kind,
            sample_rate: wav::TARGET_SAMPLE_RATE,
            mono: true,
            normalize_dbfs: Some(-1.0),
            output_name: "raunen-source.wav".into(),
        });

        let extracted = match extract_res {
            Ok(res) => res,
            Err(err) => {
                let raw = err.to_string();
                let friendly = format_api_error(&raw);
                if let Ok(mut g) = self.shared.lock() {
                    g.progress = JobProgress {
                        running: false,
                        fraction: 0.0,
                        status: "Audio extraction failed".into(),
                        error: Some(friendly),
                    };
                    g.logs.push(format!("Error: {raw}"));
                }
                return Ok(());
            }
        };

        let ctx_bg = ctx.clone();
        let shared = Arc::clone(&self.shared);
        let cancel = Arc::clone(&self.cancel_flag);
        let data_dir = ctx.data_dir.clone();
        let work_dir = ctx.work_dir.clone();
        let model_id = self.model_id.clone();
        let language_code = self.language.clone();
        let script = self.script_mode;
        let backend = self.backend;
        let device = self.device;
        let word_timestamps = self.word_timestamps;
        let quality_beam_size = self.quality_beam;
        let use_vad = self.use_vad;
        let seg = self.seg.clone();
        let local_engine_override = status.engine_override;
        let local_model_override = status.model_override;

        thread::spawn(move || {
            let src_wav = PathBuf::from(&extracted.wav_path);
            let prepared_wav = work_dir.join("raunen-16k.wav");
            if let Err(err) = wav::prepare_for_whisper(&src_wav, &prepared_wav, true) {
                finish_error(&shared, &ctx_bg, format!("Audio resample failed: {err}"), None);
                return;
            }
            let silence_gaps = if seg.silence_aware {
                wav::read_wav_mono(&prepared_wav)
                    .map(|d| wav::detect_silence_gaps(&d.mono, d.sample_rate, -38.0, 380))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };

            let opts = TranscribeOptions {
                data_dir,
                work_dir,
                wav_path: prepared_wav.clone(),
                model_id,
                language_code: language_code.clone(),
                script,
                backend,
                device,
                word_timestamps,
                quality_beam_size,
                use_vad,
                local_engine_override,
                local_model_override,
            };

            let tokens_res = run_transcription(&opts, &cancel, |frac, msg| {
                if let Ok(mut g) = shared.lock() {
                    g.progress.fraction = frac;
                    g.progress.status = msg.to_string();
                }
                let _ = ctx_bg.invalidate_panel("main");
            });

            match tokens_res {
                Ok(tokens) => {
                    let cues = subtitles::build_cues(
                        &tokens,
                        &silence_gaps,
                        extracted.offset_seconds,
                        &extracted.spans,
                        &language_code,
                        script,
                        &seg,
                    );
                    let count = cues.len();
                    if let Ok(mut g) = shared.lock() {
                        g.cues = cues;
                        g.selected_cue = if count > 0 { Some(0) } else { None };
                        g.last_wav_path = Some(prepared_wav);
                        g.last_offset_seconds = extracted.offset_seconds;
                        g.last_spans = extracted.spans;
                        g.progress = JobProgress {
                            running: false,
                            fraction: 1.0,
                            status: format!("Generated {count} caption(s)"),
                            error: None,
                        };
                        g.logs.push(format!("Transcription finished: {count} synchronized captions."));
                    }
                    let _ = ctx_bg.toast("info", "Caption Generator", &format!("Generated {count} captions."));
                    let _ = ctx_bg.invalidate_panel("main");
                }
                Err(err) => {
                    finish_error(&shared, &ctx_bg, err, None);
                }
            }
        });

        Ok(())
    }

    fn regenerate_cue(&mut self, index: usize, ctx: &HostContext) {
        let (cue_opt, wav_opt, tl_offset) = {
            let Ok(g) = self.shared.lock() else { return };
            (g.cues.get(index).cloned(), g.last_wav_path.clone(), g.last_offset_seconds)
        };
        let (Some(cue), Some(wav_path)) = (cue_opt, wav_opt) else {
            return;
        };
        let status = evaluate_setup(
            &ctx.data_dir,
            self.backend,
            self.device,
            &self.gpu,
            &self.model_id,
            &self.setup,
        );
        let rel_start = (cue.start_seconds - tl_offset - 0.4).max(0.0);
        let rel_end = (cue.end_seconds - tl_offset + 0.4).max(rel_start + 0.5);
        let slice_path = ctx.work_dir.join("regen-slice.wav");
        if let Err(err) = wav::slice_wav_range(&wav_path, &slice_path, rel_start, rel_end) {
            if let Ok(mut g) = self.shared.lock() {
                g.logs.push(format!("Regenerate slice failed: {err}"));
            }
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let opts = TranscribeOptions {
            data_dir: ctx.data_dir.clone(),
            work_dir: ctx.work_dir.clone(),
            wav_path: slice_path,
            model_id: self.model_id.clone(),
            language_code: self.language.clone(),
            script: self.script_mode,
            backend: self.backend,
            device: self.device,
            word_timestamps: false,
            quality_beam_size: self.quality_beam,
            use_vad: false,
            local_engine_override: status.engine_override,
            local_model_override: status.model_override,
        };
        if let Ok(tokens) = run_transcription(&opts, &cancel, |_, _| {}) {
            let text_raw = tokens.into_iter().map(|t| t.text).collect::<Vec<_>>().join(" ");
            let updated = hinglish::process_caption_text(
                &text_raw,
                &self.language,
                self.script_mode,
                self.seg.preserve_punctuation,
            );
            if !updated.is_empty()
                && let Ok(mut g) = self.shared.lock()
            {
                let wrapped = subtitles::wrap_lines(&updated, self.seg.max_chars_per_line, self.seg.max_lines);
                if let Some(slot) = g.cues.get_mut(index) {
                    slot.text = wrapped.clone();
                }
                g.logs.push(format!("Regenerated cue #{}: {wrapped}", index + 1));
            }
        }
    }

    fn insert_cues_to_timeline(&mut self, ctx: &HostContext) {
        let cues = {
            let Ok(g) = self.shared.lock() else { return };
            g.cues.clone()
        };
        if cues.is_empty() {
            return;
        }
        let res = ctx.insert_captions(&InsertCaptionsParams {
            track_name: Some(self.track_name.clone()),
            track_id: None,
            language: self.language.clone(),
            format: "Subtitle".into(),
            replace_track: self.replace_track,
            style: Some(self.style.clone()),
            cues,
            undo_label: Some("AI Caption Generator: Add Captions".into()),
        });
        match res {
            Ok(out) => {
                if let Ok(mut g) = self.shared.lock() {
                    g.logs.push(format!(
                        "Inserted {} editable captions onto track #{} in sequence #{}.",
                        out.inserted_count, out.track_id, out.sequence_id
                    ));
                }
                let _ = ctx.toast(
                    "info",
                    "Caption Generator",
                    &format!("Added {} editable captions to timeline.", out.inserted_count),
                );
            }
            Err(err) => {
                if let Ok(mut g) = self.shared.lock() {
                    g.progress.error = Some(err.to_string());
                    g.logs.push(format!("Timeline insert failed: {err}"));
                }
            }
        }
    }

    fn export_cues(&mut self, ctx: &HostContext) {
        let cues = {
            let Ok(g) = self.shared.lock() else { return };
            g.cues.clone()
        };
        if cues.is_empty() {
            return;
        }
        let res = ctx.export_captions(&ExportCaptionsParams {
            track_id: None,
            format: self.export_format.clone(),
            path: self.export_filename.clone(),
            cues: Some(cues),
            language: Some(self.language.clone()),
            bom: self.export_bom,
        });
        match res {
            Ok(out) => {
                if let Ok(mut g) = self.shared.lock() {
                    g.logs.push(format!(
                        "Exported {} cues ({} bytes) -> {}",
                        out.captions, out.bytes, out.path
                    ));
                }
                let _ = ctx.toast(
                    "info",
                    "Caption Export",
                    &format!("Exported {} ({} captions)", out.path, out.captions),
                );
            }
            Err(err) => {
                if let Ok(mut g) = self.shared.lock() {
                    g.progress.error = Some(err.to_string());
                }
            }
        }
    }

    fn start_required_download(&mut self, ctx: &HostContext) {
        self.confirm_required_download = false;
        self.setup.consent_granted = true;
        self.setup_consent_checked = true;
        let _ = self.setup.save(&ctx.data_dir);

        let status = evaluate_setup(
            &ctx.data_dir,
            self.backend,
            self.device,
            &self.gpu,
            &self.model_id,
            &self.setup,
        );
        let need_engine = status.need_engine_dl;
        let need_model = status.need_model_dl;
        if !need_engine && !need_model {
            return;
        }

        let model_spec = MODEL_CATALOG
            .iter()
            .find(|m| m.id == self.model_id)
            .cloned()
            .unwrap_or_else(|| MODEL_CATALOG[1].clone());

        self.cancel_flag.store(false, Ordering::Relaxed);
        let shared = Arc::clone(&self.shared);
        let cancel = Arc::clone(&self.cancel_flag);
        let ctx_bg = ctx.clone();
        let gpu = self.gpu.clone();
        let data_dir = ctx.data_dir.clone();
        let custom_mirror = self.custom_mirror.clone();
        let use_fallback = self.use_mirror_fallback;

        if let Ok(mut g) = shared.lock() {
            g.failed_download = None;
            g.progress = JobProgress {
                running: true,
                fraction: 0.02,
                status: format!("Preparing download (~{} MB)...", status.download_total_mb),
                error: None,
            };
        }

        thread::spawn(move || {
            if need_engine {
                let res = download_whisper_engine(&data_dir, &gpu, &cancel, |frac, msg| {
                    let overall = if need_model { frac * 0.5 } else { frac };
                    if let Ok(mut g) = shared.lock() {
                        g.progress.fraction = overall;
                        g.progress.status = msg.to_string();
                    }
                    let _ = ctx_bg.invalidate_panel("main");
                });
                match res {
                    Ok(p) => {
                        if let Ok(mut g) = shared.lock() {
                            g.logs.push(format!("Installed whisper.cpp at {}", p.display()));
                        }
                    }
                    Err(e) => {
                        finish_error(&shared, &ctx_bg, e, Some(FailedDownload::Required));
                        return;
                    }
                }
            }

            if need_model {
                let res = download_model(
                    &data_dir,
                    &model_spec,
                    &custom_mirror,
                    use_fallback,
                    &cancel,
                    |frac, msg| {
                        let overall = if need_engine { 0.5 + frac * 0.5 } else { frac };
                        if let Ok(mut g) = shared.lock() {
                            g.progress.fraction = overall;
                            g.progress.status = msg.to_string();
                        }
                        let _ = ctx_bg.invalidate_panel("main");
                    },
                );
                match res {
                    Ok(p) => {
                        if let Ok(mut g) = shared.lock() {
                            g.logs.push(format!("Installed verified GGML model at {}", p.display()));
                        }
                    }
                    Err(e) => {
                        finish_error(&shared, &ctx_bg, e, Some(FailedDownload::Required));
                        return;
                    }
                }
            }

            if let Ok(mut g) = shared.lock() {
                g.failed_download = None;
                g.progress = JobProgress {
                    running: false,
                    fraction: 1.0,
                    status: "Engine ready".into(),
                    error: None,
                };
            }
            let _ = ctx_bg.toast("info", "Caption Generator", "Speech engine and model installed successfully.");
            let _ = ctx_bg.invalidate_panel("main");
        });
    }

    fn start_engine_download(&mut self, ctx: &HostContext) {
        self.confirm_download_engine = false;
        self.cancel_flag.store(false, Ordering::Relaxed);
        let shared = Arc::clone(&self.shared);
        let cancel = Arc::clone(&self.cancel_flag);
        let ctx_bg = ctx.clone();
        let gpu = self.gpu.clone();
        let data_dir = ctx.data_dir.clone();
        if let Ok(mut g) = shared.lock() {
            g.failed_download = None;
            g.progress = JobProgress {
                running: true,
                fraction: 0.02,
                status: "Downloading whisper.cpp engine...".into(),
                error: None,
            };
        }
        thread::spawn(move || {
            let res = download_whisper_engine(&data_dir, &gpu, &cancel, |frac, msg| {
                if let Ok(mut g) = shared.lock() {
                    g.progress.fraction = frac;
                    g.progress.status = msg.to_string();
                }
                let _ = ctx_bg.invalidate_panel("main");
            });
            match res {
                Ok(p) => {
                    if let Ok(mut g) = shared.lock() {
                        g.failed_download = None;
                        g.progress = JobProgress {
                            running: false,
                            fraction: 1.0,
                            status: "whisper.cpp installed".into(),
                            error: None,
                        };
                        g.logs.push(format!("Installed whisper.cpp at {}", p.display()));
                    }
                }
                Err(e) => {
                    finish_error(&shared, &ctx_bg, e, Some(FailedDownload::EngineOnly));
                }
            }
            let _ = ctx_bg.invalidate_panel("main");
        });
    }

    fn start_model_download(&mut self, model_id: &str, ctx: &HostContext) {
        self.confirm_download_model = None;
        let spec: Option<ModelSpec> = if model_id == VAD_MODEL_ID {
            Some(ModelSpec {
                id: VAD_MODEL_ID,
                label: "Silero VAD v5.1.2 (~1 MB)",
                size_mb: 1,
                hf_url: VAD_HF_URL,
                mirror_url: "",
                license: "MIT",
            })
        } else {
            MODEL_CATALOG.iter().find(|m| m.id == model_id).cloned()
        };
        let Some(spec) = spec else { return };
        let mid_owned = model_id.to_string();
        self.cancel_flag.store(false, Ordering::Relaxed);
        let shared = Arc::clone(&self.shared);
        let cancel = Arc::clone(&self.cancel_flag);
        let ctx_bg = ctx.clone();
        let data_dir = ctx.data_dir.clone();
        let custom_mirror = self.custom_mirror.clone();
        let use_fallback = self.use_mirror_fallback;

        if let Ok(mut g) = shared.lock() {
            g.failed_download = None;
            g.progress = JobProgress {
                running: true,
                fraction: 0.02,
                status: format!("Downloading {}...", spec.id),
                error: None,
            };
        }
        thread::spawn(move || {
            let res = download_model(&data_dir, &spec, &custom_mirror, use_fallback, &cancel, |frac, msg| {
                if let Ok(mut g) = shared.lock() {
                    g.progress.fraction = frac;
                    g.progress.status = msg.to_string();
                }
                let _ = ctx_bg.invalidate_panel("main");
            });
            match res {
                Ok(p) => {
                    if let Ok(mut g) = shared.lock() {
                        g.failed_download = None;
                        g.progress = JobProgress {
                            running: false,
                            fraction: 1.0,
                            status: format!("Installed {}", spec.id),
                            error: None,
                        };
                        g.logs.push(format!("Downloaded verified GGML model to {}", p.display()));
                    }
                }
                Err(e) => {
                    finish_error(&shared, &ctx_bg, e, Some(FailedDownload::Model(mid_owned)));
                }
            }
            let _ = ctx_bg.invalidate_panel("main");
        });
    }
}

fn finish_error(
    shared: &Arc<Mutex<SharedState>>,
    ctx: &HostContext,
    msg: String,
    failed_dl: Option<FailedDownload>,
) {
    if let Ok(mut g) = shared.lock() {
        g.failed_download = failed_dl;
        g.progress = JobProgress {
            running: false,
            fraction: 0.0,
            status: "Error".into(),
            error: Some(msg.clone()),
        };
        g.logs.push(msg.clone());
    }
    let _ = ctx.toast("error", "Caption Generator", &msg);
    let _ = ctx.invalidate_panel("main");
}

impl Extension for CaptionGeneratorExt {
    fn init(&mut self, ctx: &HostContext, settings: Value) -> SdkResult<()> {
        self.setup = PersistedSetup::load(&ctx.data_dir);
        self.setup_consent_checked = self.setup.consent_granted;
        self.apply_quality_preset(self.setup.quality_preset, None);

        if let Some(b) = settings.get("backend").and_then(Value::as_str) {
            self.backend = EngineBackend::from_id(b);
        }
        if let Some(m) = settings.get("modelId").and_then(Value::as_str) {
            self.model_id = m.to_string();
        }
        if let Some(u) = settings.get("customMirrorUrl").and_then(Value::as_str) {
            self.custom_mirror = u.to_string();
        }
        if let Some(f) = settings.get("useMirrorFallback").and_then(Value::as_bool) {
            self.use_mirror_fallback = f;
        }
        let _ = (locate_whisper_cli(&ctx.data_dir), locate_faster_whisper(), models_dir(&ctx.data_dir));
        Ok(())
    }

    fn render_panel(&mut self, _panel_id: &str, ctx: &HostContext) -> SdkResult<UiTree> {
        let info = ctx.timeline_info().ok();
        if !self.audio_source_user_set {
            self.audio_source = preferred_audio_source(info.as_ref()).into();
        }
        let (prog, cues, sel_cue, logs, failed_dl) = {
            let g = self
                .shared
                .lock()
                .map_err(|_| filmcraft_ext_sdk::SdkError::Runtime("state lock poisoned".into()))?;
            (
                g.progress.clone(),
                g.cues.clone(),
                g.selected_cue,
                g.logs.clone(),
                g.failed_download.clone(),
            )
        };
        self.last_failed_download = failed_dl;
        let setup_status = evaluate_setup(
            &ctx.data_dir,
            self.backend,
            self.device,
            &self.gpu,
            &self.model_id,
            &self.setup,
        );
        let nodes = caption_panel::render_main_panel(
            self,
            caption_panel::RenderPanelCtx {
                data_dir: &ctx.data_dir,
                prog: &prog,
                cues: &cues,
                sel_cue,
                logs: &logs,
                setup: &self.setup,
                setup_status: &setup_status,
                timeline_info: info.as_ref(),
            },
        );
        Ok(UiTree::new(nodes))
    }

    fn on_panel_event(&mut self, panel_id: &str, event: UiEvent, ctx: &HostContext) -> SdkResult<Option<UiTree>> {
        match event {
            UiEvent::TabSelected { id, index } if id == "main_tabs" => {
                self.active_tab = index;
                return Ok(Some(self.render_panel(panel_id, ctx)?));
            }
            UiEvent::ButtonClicked { id } => {
                match id.as_str() {
                    "generate_btn" => {
                        self.start_generate(ctx)?;
                    }
                    "cancel_job" => {
                        self.cancel_flag.store(true, Ordering::Relaxed);
                    }
                    "clear_error" => {
                        if let Ok(mut g) = self.shared.lock() {
                            g.progress.error = None;
                            g.failed_download = None;
                        }
                    }
                    "goto_engine_tab" => {
                        self.active_tab = 3;
                    }
                    "add_to_timeline" => {
                        self.insert_cues_to_timeline(ctx);
                    }
                    "export_captions" => {
                        self.export_cues(ctx);
                    }
                    "replace_all_btn" => {
                        if !self.find_text.is_empty()
                            && let Ok(mut g) = self.shared.lock()
                        {
                            for c in &mut g.cues {
                                c.text = c.text.replace(&self.find_text, &self.replace_text);
                            }
                        }
                    }
                    "reset_segmentation" => {
                        let (_, def_seg) = self.preset.defaults();
                        self.seg = def_seg;
                    }
                    "reset_style_preset" => {
                        let (def_style, _) = self.preset.defaults();
                        self.style = def_style;
                    }
                    "ask_dl_required" => {
                        if self.setup.consent_granted {
                            self.start_required_download(ctx);
                        } else {
                            self.confirm_required_download = true;
                        }
                    }
                    "confirm_dl_required" => {
                        self.start_required_download(ctx);
                    }
                    "cancel_dl_required" => {
                        self.confirm_required_download = false;
                    }
                    "retry_download" => {
                        let target = self
                            .shared
                            .lock()
                            .ok()
                            .and_then(|g| g.failed_download.clone());
                        match target {
                            Some(FailedDownload::Required) => self.start_required_download(ctx),
                            Some(FailedDownload::EngineOnly) => self.start_engine_download(ctx),
                            Some(FailedDownload::Model(mid)) => self.start_model_download(&mid, ctx),
                            None => {}
                        }
                    }
                    "ask_dl_engine" => {
                        self.confirm_download_engine = true;
                    }
                    "confirm_dl_engine" => {
                        self.start_engine_download(ctx);
                    }
                    "cancel_dl_engine" => {
                        self.confirm_download_engine = false;
                    }
                    "confirm_dl_model" => {
                        if let Some(m) = self.confirm_download_model.clone() {
                            self.start_model_download(&m, ctx);
                        }
                    }
                    "cancel_dl_model" => {
                        self.confirm_download_model = None;
                    }
                    "save_local_setup" => {
                        match (
                            validate_local_engine_binary(&self.setup.local_engine_path),
                            validate_local_model_file(&self.setup.local_model_path),
                        ) {
                            (Ok(bin), Ok(mod_p)) => {
                                self.setup.source_mode = EngineSource::Local;
                                let _ = self.setup.save(&ctx.data_dir);
                                if let Ok(mut g) = self.shared.lock() {
                                    g.progress.error = None;
                                    g.logs.push(format!(
                                        "Saved local setup: binary {}, model {}",
                                        bin.display(),
                                        mod_p.display()
                                    ));
                                }
                                let _ = ctx.toast("info", "Caption Generator", "Saved local speech engine and model.");
                            }
                            (Err(e), _) | (_, Err(e)) => {
                                if let Ok(mut g) = self.shared.lock() {
                                    g.progress.error = Some(e);
                                }
                            }
                        }
                    }
                    "use_downloaded_source" => {
                        self.setup.source_mode = EngineSource::Downloaded;
                        let _ = self.setup.save(&ctx.data_dir);
                    }
                    other if other.starts_with("ask_dl_model:") => {
                        if let Some(mid) = other.strip_prefix("ask_dl_model:") {
                            if self.setup.consent_granted {
                                self.start_model_download(mid, ctx);
                            } else {
                                self.confirm_download_model = Some(mid.to_string());
                            }
                        }
                    }
                    other if other.starts_with("select_model:") => {
                        if let Some(mid) = other.strip_prefix("select_model:") {
                            self.model_id = mid.to_string();
                            self.setup.source_mode = EngineSource::Downloaded;
                            self.setup.quality_preset = QualityPreset::Custom;
                            let _ = self.setup.save(&ctx.data_dir);
                        }
                    }
                    other if other.starts_with("delete_model:") => {
                        if let Some(mid) = other.strip_prefix("delete_model:") {
                            match delete_downloaded_model(&ctx.data_dir, mid) {
                                Ok(()) => {
                                    if let Ok(mut g) = self.shared.lock() {
                                        g.logs.push(format!("Deleted downloaded model `{mid}`."));
                                    }
                                }
                                Err(e) => {
                                    if let Ok(mut g) = self.shared.lock() {
                                        g.progress.error = Some(e);
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
                return Ok(Some(self.render_panel(panel_id, ctx)?));
            }
            UiEvent::ValueChanged { id, value } => {
                handle_value_changed(self, &ctx.data_dir, &id, value);
                return Ok(Some(self.render_panel(panel_id, ctx)?));
            }
            UiEvent::CueTextEdited { index, text, .. } => {
                if let Ok(mut g) = self.shared.lock()
                    && let Some(cue) = g.cues.get_mut(index)
                {
                    cue.text = text;
                }
                return Ok(Some(self.render_panel(panel_id, ctx)?));
            }
            UiEvent::CueTimingEdited { index, start_seconds, end_seconds, .. } => {
                if let Ok(mut g) = self.shared.lock()
                    && let Some(cue) = g.cues.get_mut(index)
                {
                    cue.start_seconds = start_seconds;
                    cue.end_seconds = end_seconds;
                }
                return Ok(Some(self.render_panel(panel_id, ctx)?));
            }
            UiEvent::CueAction { index, action, .. } => {
                match action {
                    filmcraft_ext_sdk::api::CueItemAction::Select => {
                        if let Ok(mut g) = self.shared.lock() {
                            g.selected_cue = Some(index);
                        }
                    }
                    filmcraft_ext_sdk::api::CueItemAction::Seek => {
                        if let Ok(g) = self.shared.lock()
                            && let Some(c) = g.cues.get(index)
                        {
                            let _ = ctx.execute_command("playhead.set", json!({ "seconds": c.start_seconds }));
                        }
                    }
                    filmcraft_ext_sdk::api::CueItemAction::Split => {
                        if let Ok(mut g) = self.shared.lock()
                            && let Some(c) = g.cues.get(index)
                            && let Some((left, right)) = subtitles::split_cue_mid(c)
                        {
                            g.cues[index] = left;
                            g.cues.insert(index + 1, right);
                        }
                    }
                    filmcraft_ext_sdk::api::CueItemAction::MergeNext => {
                        if let Ok(mut g) = self.shared.lock()
                            && index + 1 < g.cues.len()
                        {
                            let next = g.cues.remove(index + 1);
                            let cur = &mut g.cues[index];
                            cur.end_seconds = cur.end_seconds.max(next.end_seconds);
                            cur.text = format!(
                                "{} {}",
                                cur.text.replace('\n', " "),
                                next.text.replace('\n', " ")
                            );
                        }
                    }
                    filmcraft_ext_sdk::api::CueItemAction::Delete => {
                        if let Ok(mut g) = self.shared.lock()
                            && index < g.cues.len()
                        {
                            g.cues.remove(index);
                        }
                    }
                    filmcraft_ext_sdk::api::CueItemAction::Regenerate => {
                        self.regenerate_cue(index, ctx);
                    }
                }
                return Ok(Some(self.render_panel(panel_id, ctx)?));
            }
            _ => {}
        }
        Ok(None)
    }

    fn on_command(&mut self, command_id: &str, _args: Value, ctx: &HostContext) -> SdkResult<Value> {
        if command_id == "generateFromSelection" {
            self.start_generate(ctx)?;
            return Ok(json!({ "started": true }));
        }
        Ok(Value::Null)
    }

    fn on_host_event(&mut self, _event: HostEvent, ctx: &HostContext) {
        let _ = ctx.invalidate_panel("main");
    }
}

fn handle_value_changed(ext: &mut CaptionGeneratorExt, data_dir: &Path, id: &str, value: Value) {
    match id {
        "audio_source" => if let Some(s) = value.as_str() {
            ext.audio_source = s.into();
            ext.audio_source_user_set = true;
        },
        "language" => if let Some(s) = value.as_str() {
            ext.language = s.into();
            if ext.setup.quality_preset != QualityPreset::Custom {
                ext.apply_quality_preset(ext.setup.quality_preset, Some(data_dir));
            }
        },
        "script_mode" => if let Some(s) = value.as_str() { ext.script_mode = ScriptMode::from_id(s); },
        "preset" => if let Some(s) = value.as_str() { ext.apply_preset(CaptionPreset::from_id(s)); },
        "quality_preset" => if let Some(s) = value.as_str() {
            let q = QualityPreset::from_id(s);
            ext.apply_quality_preset(q, Some(data_dir));
        },
        "model_id" => if let Some(s) = value.as_str() {
            ext.model_id = s.into();
            ext.setup.quality_preset = QualityPreset::Custom;
            let _ = ext.setup.save(data_dir);
        },
        "device" => if let Some(s) = value.as_str() { ext.device = DeviceMode::from_id(s); },
        "backend" => if let Some(s) = value.as_str() { ext.backend = EngineBackend::from_id(s); },
        "word_timestamps" => if let Some(b) = value.as_bool() { ext.word_timestamps = b; },
        "use_vad" => if let Some(b) = value.as_bool() { ext.use_vad = b; },
        "quality_beam" => if let Some(n) = value.as_f64() {
            ext.quality_beam = (n.round() as u8).clamp(1, 8);
            ext.setup.quality_preset = QualityPreset::Custom;
            let _ = ext.setup.save(data_dir);
        },
        "speaker_labels" => if let Some(b) = value.as_bool() { ext.seg.speaker_labels = b; },
        "dl_consent_check" => if let Some(b) = value.as_bool() { ext.setup_consent_checked = b; },
        "local_engine_path" => if let Some(s) = value.as_str() {
            ext.setup.local_engine_path = s.into();
            let _ = ext.setup.save(data_dir);
        },
        "local_model_path" => if let Some(s) = value.as_str() {
            ext.setup.local_model_path = s.into();
            let _ = ext.setup.save(data_dir);
        },
        "seg_words" => if let Some(n) = value.as_f64() { ext.seg.words_per_caption = (n.round() as usize).clamp(1, 24); },
        "seg_chars" => if let Some(n) = value.as_f64() { ext.seg.max_chars_per_line = (n.round() as usize).clamp(12, 80); },
        "seg_lines" => if let Some(n) = value.as_f64() { ext.seg.max_lines = (n.round() as usize).clamp(1, 3); },
        "seg_min_dur" => if let Some(n) = value.as_f64() { ext.seg.min_duration_s = n; },
        "seg_max_dur" => if let Some(n) = value.as_f64() { ext.seg.max_duration_s = n; },
        "seg_cps" => if let Some(n) = value.as_f64() { ext.seg.max_cps = n; },
        "seg_sentence" => if let Some(b) = value.as_bool() { ext.seg.sentence_segmentation = b; },
        "seg_silence" => if let Some(b) = value.as_bool() { ext.seg.silence_aware = b; },
        "seg_punct" => if let Some(b) = value.as_bool() { ext.seg.preserve_punctuation = b; },
        "seg_highlight" => if let Some(b) = value.as_bool() { ext.seg.highlight_keywords = b; },
        "track_name" => if let Some(s) = value.as_str() { ext.track_name = s.into(); },
        "replace_track" => if let Some(b) = value.as_bool() { ext.replace_track = b; },
        "export_format" => if let Some(s) = value.as_str() {
            ext.export_format = s.into();
            ext.export_filename = if s == "vtt" { "captions.vtt".into() } else { "captions.srt".into() };
        },
        "export_filename" => if let Some(s) = value.as_str() { ext.export_filename = s.into(); },
        "export_bom" => if let Some(b) = value.as_bool() { ext.export_bom = b; },
        "find_text" => if let Some(s) = value.as_str() { ext.find_text = s.into(); },
        "replace_text" => if let Some(s) = value.as_str() { ext.replace_text = s.into(); },
        "custom_mirror" => if let Some(s) = value.as_str() { ext.custom_mirror = s.into(); },
        "use_mirror_fallback" => if let Some(b) = value.as_bool() { ext.use_mirror_fallback = b; },
        "style_font" => if let Some(s) = value.as_str() { ext.style.font = s.into(); },
        "style_font_style" => if let Some(s) = value.as_str() { ext.style.font_style = s.into(); },
        "style_size" => if let Some(n) = value.as_f64() { ext.style.size = n as f32; },
        "style_line_spacing" => if let Some(n) = value.as_f64() { ext.style.line_spacing = n as f32; },
        "style_align" => if let Some(s) = value.as_str() { ext.style.align = s.into(); },
        "style_anchor" => if let Some(s) = value.as_str() { ext.style.anchor = s.into(); },
        "style_margin" => if let Some(n) = value.as_f64() { ext.style.margin = n as f32; },
        "style_bg" => if let Some(b) = value.as_bool() { ext.style.background = b; },
        "style_outline" => if let Some(n) = value.as_f64() { ext.style.outline = n as f32; },
        "style_shadow" => if let Some(n) = value.as_f64() { ext.style.shadow = n as f32; },
        "style_shadow_dx" => if let Some(n) = value.as_f64() { ext.style.shadow_offset[0] = n as f32; },
        "style_shadow_dy" => if let Some(n) = value.as_f64() { ext.style.shadow_offset[1] = n as f32; },
        "style_color" => if let Some(rgba) = parse_rgba(&value) { ext.style.color = rgba; },
        "style_bg_color" => if let Some(rgba) = parse_rgba(&value) { ext.style.background_color = rgba; },
        "style_outline_color" => if let Some(rgba) = parse_rgba(&value) { ext.style.outline_color = rgba; },
        "style_shadow_color" => if let Some(rgba) = parse_rgba(&value) { ext.style.shadow_color = rgba; },
        "style_highlight_color" => if let Some(rgba) = parse_rgba(&value) { ext.style.highlight_color = rgba; },
        _ => {}
    }
}

fn preferred_audio_source(tl: Option<&TimelineInfo>) -> &'static str {
    let Some(info) = tl else {
        return "selected_clips";
    };
    if info.selected_clips.iter().any(|c| c.has_audio) {
        "selected_clips"
    } else if !info.audio_clips.is_empty()
        || info.active_sequence.as_ref().is_some_and(|s| s.duration_seconds > 0.0)
    {
        "active_sequence"
    } else if !info.selected_media_items.is_empty() {
        "selected_media"
    } else {
        "selected_clips"
    }
}

fn format_api_error(raw: &str) -> String {
    let mut msg = raw.trim();
    loop {
        if let Some(rest) = msg.strip_prefix("host RPC error ")
            && let Some((_, after)) = rest.split_once(": ")
        {
            msg = after.trim();
            continue;
        }
        if let Some(rest) = msg.strip_prefix("package error:") {
            msg = rest.trim();
            continue;
        }
        break;
    }
    let lower = msg.to_ascii_lowercase();
    if lower.contains("no selected audio clips") {
        "No audio clip (or video clip with audio) is selected on the timeline. Select a clip or choose \"Entire Active Sequence\" in Audio Source.".into()
    } else if lower.contains("no active sequence") {
        "No sequence is open in FilmCraft. Open a sequence before generating captions.".into()
    } else if lower.contains("in/out range is empty") {
        "The timeline In/Out range is empty. Mark In and Out points or choose \"Entire Active Sequence\".".into()
    } else if lower.contains("no project item specified or selected") {
        "Select an audio or video item in the Project panel first, or switch Audio Source.".into()
    } else if lower.contains("has no audio stream") {
        "The selected item has no audio stream to transcribe.".into()
    } else {
        msg.to_string()
    }
}

fn parse_rgba(v: &Value) -> Option<[u8; 4]> {
    let arr = v.as_array()?;
    if arr.len() != 4 {
        return None;
    }
    Some([
        arr[0].as_u64()? as u8,
        arr[1].as_u64()? as u8,
        arr[2].as_u64()? as u8,
        arr[3].as_u64()? as u8,
    ])
}

fn main() {
    let ext = CaptionGeneratorExt::new();
    if let Err(err) = serve_stdio(ext) {
        eprintln!("filmcraft-caption-generator error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caption_panel_progressive_disclosure_and_segmentation_controls() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let mut ext = CaptionGeneratorExt::new();
        let prog = JobProgress::default();
        let status = evaluate_setup(
            &data_dir,
            ext.backend,
            ext.device,
            &ext.gpu,
            &ext.model_id,
            &ext.setup,
        );

        let tree_hi = UiTree::new(caption_panel::render_main_panel(
            &ext,
            caption_panel::RenderPanelCtx {
                data_dir: &data_dir,
                prog: &prog,
                cues: &[],
                sel_cue: None,
                logs: &[],
                setup: &ext.setup,
                setup_status: &status,
                timeline_info: None,
            },
        ));
        let hi_json = serde_json::to_string(&tree_hi).unwrap();
        assert!(hi_json.contains("script_mode"));
        assert!(hi_json.contains("Download required files"));
        assert!(hi_json.contains("seg_words"));
        assert!(hi_json.contains("seg_punct"));
        assert!(hi_json.contains("quality_preset"));

        handle_value_changed(&mut ext, &data_dir, "language", json!("en"));
        let tree_en = UiTree::new(caption_panel::render_main_panel(
            &ext,
            caption_panel::RenderPanelCtx {
                data_dir: &data_dir,
                prog: &prog,
                cues: &[],
                sel_cue: None,
                logs: &[],
                setup: &ext.setup,
                setup_status: &status,
                timeline_info: None,
            },
        ));
        let en_json = serde_json::to_string(&tree_en).unwrap();
        assert!(!en_json.contains("script_mode"));
    }

    #[test]
    fn smart_audio_default_and_friendly_rpc_errors() {
        use filmcraft_ext_sdk::api::{ClipSummary, SequenceSummary};

        let seq_with_audio = TimelineInfo {
            project_open: true,
            project_name: "Demo".into(),
            project_path: None,
            active_sequence: Some(SequenceSummary {
                id: 1,
                name: "Main".into(),
                active: true,
                frame_rate_num: 24,
                frame_rate_den: 1,
                drop_frame: false,
                sample_rate: 48_000,
                width: 1920,
                height: 1080,
                duration_ticks: 240000,
                duration_seconds: 10.0,
                playhead_ticks: 0,
                playhead_seconds: 0.0,
                mark_in_ticks: None,
                mark_out_ticks: None,
                video_tracks: 1,
                audio_tracks: 1,
                caption_tracks: 0,
            }),
            selected_clips: vec![],
            audio_clips: vec![ClipSummary {
                clip_id: 10,
                item_id: 20,
                name: "Dialogue.wav".into(),
                track_id: 1,
                track_name: "A1".into(),
                track_kind: "audio".into(),
                start_ticks: 0,
                duration_ticks: 240000,
                source_in_ticks: 0,
                start_seconds: 0.0,
                duration_seconds: 10.0,
                source_in_seconds: 0.0,
                speed: 1.0,
                enabled: true,
                selected: false,
                has_audio: true,
            }],
            selected_media_items: vec![],
        };
        assert_eq!(preferred_audio_source(Some(&seq_with_audio)), "active_sequence");

        let mut with_selected = seq_with_audio.clone();
        with_selected.selected_clips.push(seq_with_audio.audio_clips[0].clone());
        assert_eq!(preferred_audio_source(Some(&with_selected)), "selected_clips");

        let clean = format_api_error("host RPC error -32000: package error: no selected audio clips (or video clips with audio) found");
        assert!(!clean.contains("RPC"));
        assert!(clean.contains("Entire Active Sequence"));
    }
}
