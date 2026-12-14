//! Engine and model availability detection, recommendations, local validation, and setup persistence.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::engine::{
    DeviceMode, EngineBackend, GpuInfo, MODEL_CATALOG, VAD_MODEL_ID, is_valid_ggml_file,
    locate_faster_whisper, locate_whisper_cli, models_dir, whisper_engine_download_info,
};

const SETUP_STATE_FILE: &str = "engine-setup.json";
pub const MANUAL_INSTALL_URL: &str = "https://github.com/ggml-org/whisper.cpp/releases";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EngineSource {
    #[default]
    Downloaded,
    Local,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QualityPreset {
    Fast,
    #[default]
    Balanced,
    Best,
    Custom,
}

impl QualityPreset {
    pub const SELECTABLE: [Self; 3] = [Self::Fast, Self::Balanced, Self::Best];

    pub fn id(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Balanced => "balanced",
            Self::Best => "best",
            Self::Custom => "custom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fast => "Fast (Lower latency)",
            Self::Balanced => "Balanced (Recommended)",
            Self::Best => "Best (Highest accuracy)",
            Self::Custom => "Custom",
        }
    }

    pub fn from_id(id: &str) -> Self {
        match id {
            "fast" => Self::Fast,
            "balanced" => Self::Balanced,
            "best" => Self::Best,
            _ => Self::Custom,
        }
    }

    pub fn resolved_params(self, gpu: &GpuInfo, language: &str) -> (&'static str, u8) {
        match self {
            Self::Fast => ("ggml-tiny.bin", 1),
            Self::Balanced => {
                if gpu.available {
                    ("ggml-small.bin", 2)
                } else {
                    ("ggml-base.bin", 2)
                }
            }
            Self::Best => {
                let is_hinglish = matches!(language, "hinglish" | "hi-Latn" | "hi-Deva");
                if gpu.available || is_hinglish {
                    ("ggml-medium.bin", 5)
                } else {
                    ("ggml-small.bin", 5)
                }
            }
            Self::Custom => ("ggml-small.bin", 2),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ModelCatalogMeta {
    pub short_name: &'static str,
    pub speed: &'static str,
    pub accuracy: &'static str,
    pub hinglish_hint: &'static str,
}

pub fn model_meta(id: &str) -> ModelCatalogMeta {
    match id {
        "ggml-tiny.bin" => ModelCatalogMeta {
            short_name: "Tiny",
            speed: "Fastest",
            accuracy: "Basic accuracy",
            hinglish_hint: "Good for quick English drafts",
        },
        "ggml-base.bin" => ModelCatalogMeta {
            short_name: "Base",
            speed: "Very fast",
            accuracy: "Good accuracy",
            hinglish_hint: "Recommended for Hinglish on CPU",
        },
        "ggml-small.bin" => ModelCatalogMeta {
            short_name: "Small",
            speed: "Fast",
            accuracy: "High accuracy",
            hinglish_hint: "Recommended for Hinglish & CUDA GPU",
        },
        "ggml-medium.bin" => ModelCatalogMeta {
            short_name: "Medium",
            speed: "Moderate",
            accuracy: "Very high accuracy",
            hinglish_hint: "Best for complex Hindi/Hinglish with GPU",
        },
        "ggml-large-v3-turbo.bin" => ModelCatalogMeta {
            short_name: "Large v3 Turbo",
            speed: "GPU recommended",
            accuracy: "Studio accuracy",
            hinglish_hint: "Highest multilingual precision",
        },
        _ => ModelCatalogMeta {
            short_name: "Custom Model",
            speed: "Custom",
            accuracy: "Custom",
            hinglish_hint: "User-supplied GGML file",
        },
    }
}

pub fn recommended_model_id(gpu: &GpuInfo, _language: &str) -> &'static str {
    if gpu.available {
        "ggml-small.bin"
    } else {
        "ggml-base.bin"
    }
}

pub fn recommendation_summary(gpu: &GpuInfo, language: &str) -> String {
    let is_hi = matches!(language, "hinglish" | "hi-Latn" | "hi-Deva");
    if gpu.available {
        if is_hi {
            "CUDA GPU detected: Small (~466 MB) is recommended for crisp Hinglish & Hindi captions (Medium for extra precision).".into()
        } else {
            format!("CUDA GPU detected ({}): Small (~466 MB) is recommended.", gpu.name)
        }
    } else if is_hi {
        "CPU mode: Base (~142 MB) is recommended for fast Hinglish transcription, or Small (~466 MB) for higher Hinglish accuracy.".into()
    } else {
        "CPU mode: Base (~142 MB) gives the best speed-to-accuracy balance.".into()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PersistedSetup {
    pub source_mode: EngineSource,
    pub consent_granted: bool,
    pub quality_preset: QualityPreset,
    pub local_engine_path: String,
    pub local_model_path: String,
}

impl PersistedSetup {
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(SETUP_STATE_FILE);
        std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, data_dir: &Path) -> Result<(), String> {
        let _ = std::fs::create_dir_all(data_dir);
        let path = data_dir.join(SETUP_STATE_FILE);
        let json = serde_json::to_vec_pretty(self).map_err(|e| format!("serialize setup: {e}"))?;
        std::fs::write(&path, json).map_err(|e| format!("write {}: {e}", path.display()))
    }
}

pub fn validate_local_engine_binary(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter or browse to a local speech engine executable first.".into());
    }
    let path = PathBuf::from(trimmed);
    if !path.is_file() {
        return Err(format!("Engine binary not found at `{}`.", path.display()));
    }
    #[cfg(windows)]
    {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "exe" | "bat" | "cmd" | "") {
            return Err("Selected engine file must be an executable (.exe).".into());
        }
    }
    Ok(path)
}

pub fn validate_local_model_file(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter or browse to a local GGML .bin model file first.".into());
    }
    let path = PathBuf::from(trimmed);
    if !path.is_file() {
        return Err(format!("Model file not found at `{}`.", path.display()));
    }
    if !is_valid_ggml_file(&path) {
        return Err("Selected file is not a valid Whisper GGML model (bad header or Git LFS stub).".into());
    }
    Ok(path)
}

pub fn delete_downloaded_model(data_dir: &Path, model_id: &str) -> Result<(), String> {
    if model_id.contains("..") || model_id.contains('/') || model_id.contains('\\') || model_id.is_empty() {
        return Err("Invalid model filename.".into());
    }
    let target = models_dir(data_dir).join(model_id);
    if !target.is_file() {
        return Err(format!("Model `{model_id}` is not installed."));
    }
    std::fs::remove_file(&target).map_err(|e| format!("Failed to delete `{model_id}`: {e}"))
}

#[derive(Clone, Debug)]
pub struct SetupStatus {
    pub engine_ready: bool,
    pub model_ready: bool,
    pub ready: bool,
    pub active_source: &'static str,
    pub engine_name: String,
    pub active_model_label: String,
    pub need_engine_dl: bool,
    pub need_model_dl: bool,
    pub download_summary: String,
    pub download_total_mb: u64,
    pub engine_override: Option<PathBuf>,
    pub model_override: Option<PathBuf>,
}

pub fn evaluate_setup(
    data_dir: &Path,
    backend: EngineBackend,
    device: DeviceMode,
    gpu: &GpuInfo,
    model_id: &str,
    setup: &PersistedSetup,
) -> SetupStatus {
    let local_bin = validate_local_engine_binary(&setup.local_engine_path).ok();
    let local_mod = validate_local_model_file(&setup.local_model_path).ok();
    let use_local = setup.source_mode == EngineSource::Local;

    let dl_whisper = locate_whisper_cli(data_dir);
    let fw_bin = locate_faster_whisper();

    let (engine_ready, engine_name, engine_override, using_fw) = if use_local {
        if let Some(p) = &local_bin {
            (true, format!("Local ({})", p.file_name().and_then(|n| n.to_str()).unwrap_or("binary")), Some(p.clone()), false)
        } else {
            (false, "Local binary not configured".into(), None, false)
        }
    } else {
        match backend {
            EngineBackend::FasterWhisper => {
                if let Some(cmd) = fw_bin {
                    (true, format!("Faster-Whisper ({cmd})"), None, true)
                } else {
                    (false, "Faster-Whisper missing".into(), None, false)
                }
            }
            EngineBackend::WhisperCpp => {
                if dl_whisper.is_some() {
                    (true, "whisper.cpp".into(), None, false)
                } else {
                    (false, "whisper.cpp missing".into(), None, false)
                }
            }
            EngineBackend::Auto => {
                if dl_whisper.is_some() {
                    (true, "whisper.cpp".into(), None, false)
                } else if let Some(cmd) = fw_bin {
                    (true, format!("Faster-Whisper ({cmd})"), None, true)
                } else {
                    (false, "No speech-to-text engine found".into(), None, false)
                }
            }
        }
    };

    let dl_model_path = models_dir(data_dir).join(model_id);
    let dl_model_ok = is_valid_ggml_file(&dl_model_path);

    let (model_ready, active_model_label, model_override) = if using_fw {
        (true, model_meta(model_id).short_name.to_string(), None)
    } else if use_local {
        if let Some(p) = &local_mod {
            let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("Local Model");
            (true, format!("Local ({fname})"), Some(p.clone()))
        } else {
            (false, "Local model missing".into(), None)
        }
    } else if dl_model_ok {
        (true, model_meta(model_id).short_name.to_string(), None)
    } else {
        (false, format!("{} missing", model_meta(model_id).short_name), None)
    };

    let need_engine_dl = !engine_ready && !use_local && backend != EngineBackend::FasterWhisper;
    let need_model_dl = !model_ready && !use_local && !using_fw;
    let (_, _, eng_mb) = whisper_engine_download_info(gpu);
    let mod_mb = MODEL_CATALOG
        .iter()
        .find(|m| m.id == model_id)
        .map(|m| m.size_mb)
        .unwrap_or(142);

    let mut parts = Vec::new();
    let mut total_mb = 0u64;
    if need_engine_dl {
        parts.push(format!("whisper.cpp (~{eng_mb} MB)"));
        total_mb += eng_mb;
    }
    if need_model_dl {
        parts.push(format!("Whisper {} (~{mod_mb} MB)", model_meta(model_id).short_name));
        total_mb += mod_mb;
    }
    let download_summary = if parts.is_empty() {
        String::new()
    } else {
        parts.join(" + ")
    };

    let dev_tag = match device {
        DeviceMode::Cpu => "CPU",
        DeviceMode::NvidiaGpu => "CUDA GPU",
        DeviceMode::Auto if gpu.available => "CUDA GPU",
        DeviceMode::Auto => "CPU",
    };
    let active_source = if engine_ready && model_ready {
        if use_local { "Local" } else { "Downloaded" }
    } else {
        "Setup Required"
    };

    SetupStatus {
        engine_ready,
        model_ready,
        ready: engine_ready && model_ready,
        active_source,
        engine_name: format!("{engine_name} ({dev_tag})"),
        active_model_label,
        need_engine_dl,
        need_model_dl,
        download_summary,
        download_total_mb: total_mb,
        engine_override,
        model_override,
    }
}

pub fn vad_installed(data_dir: &Path) -> bool {
    is_valid_ggml_file(&models_dir(data_dir).join(VAD_MODEL_ID))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_local_model_and_persists_setup_source() {
        let tmp = tempfile::tempdir().unwrap();
        let gpu = GpuInfo { available: false, name: "CPU".into(), variant: "openblas" };
        let initial = evaluate_setup(
            tmp.path(),
            EngineBackend::Auto,
            DeviceMode::Auto,
            &gpu,
            "ggml-base.bin",
            &PersistedSetup::default(),
        );
        assert!(!initial.ready);
        assert!(initial.need_engine_dl);
        assert!(initial.need_model_dl);
        assert_eq!(initial.active_source, "Setup Required");

        let bin = tmp.path().join(if cfg!(windows) { "whisper-cli.exe" } else { "whisper-cli" });
        let model = tmp.path().join("custom.bin");
        std::fs::write(&bin, b"MZ").unwrap();
        std::fs::write(&model, b"lmgg\x01\x00\x00\x00").unwrap();

        let setup = PersistedSetup {
            source_mode: EngineSource::Local,
            consent_granted: true,
            quality_preset: QualityPreset::Balanced,
            local_engine_path: bin.to_string_lossy().into_owned(),
            local_model_path: model.to_string_lossy().into_owned(),
        };
        setup.save(tmp.path()).unwrap();
        let loaded = PersistedSetup::load(tmp.path());
        assert_eq!(loaded.source_mode, EngineSource::Local);

        let ready = evaluate_setup(
            tmp.path(),
            EngineBackend::Auto,
            DeviceMode::Auto,
            &gpu,
            "ggml-base.bin",
            &loaded,
        );
        assert!(ready.ready);
        assert_eq!(ready.active_source, "Local");
        assert!(ready.engine_override.is_some());
        assert!(ready.model_override.is_some());
    }

    #[test]
    fn hinglish_recommendation_adapts_to_gpu_and_quality_presets() {
        let cpu = GpuInfo { available: false, name: "CPU".into(), variant: "openblas" };
        let gpu = GpuInfo { available: true, name: "RTX 4070".into(), variant: "cuda12" };
        assert_eq!(recommended_model_id(&cpu, "hinglish"), "ggml-base.bin");
        assert_eq!(recommended_model_id(&gpu, "hinglish"), "ggml-small.bin");
        assert_eq!(QualityPreset::Balanced.resolved_params(&cpu, "hinglish"), ("ggml-base.bin", 2));
        assert_eq!(QualityPreset::Balanced.resolved_params(&gpu, "hinglish"), ("ggml-small.bin", 2));
        assert_eq!(QualityPreset::Fast.resolved_params(&gpu, "en"), ("ggml-tiny.bin", 1));
    }
}
