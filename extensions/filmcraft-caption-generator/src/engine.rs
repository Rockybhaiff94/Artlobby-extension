//! Transcription engine manager ported cleanly from Raunen (`js/lib/engine.js`, MIT License).
//!
//! Supports:
//! - NVIDIA GPU detection (`nvidia-smi` compute capability -> CUDA 12 / CUDA 11 / CPU fallback)
//! - `whisper.cpp` CLI engine + `Faster-Whisper` CLI option
//! - Explicit-consent model & engine downloads (Hugging Face -> ModelScope -> custom mirror)
//! - GGML magic header (`0x67676d6c`) & Git LFS pointer validation
//! - Silero VAD (`ggml-silero-v5.1.2.bin`) support
//! - Real-time progress reporting and cooperative process cancellation

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::hinglish::{ScriptMode, recommended_initial_prompt, resolve_whisper_language};
use crate::subtitles::TimedToken;

const GGML_MAGIC_LE: [u8; 4] = [0x6c, 0x6d, 0x67, 0x67]; // 'lmgg' / 0x67676d6c
const WHISPER_CPP_TAG: &str = "v1.8.3";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceMode {
    Auto,
    NvidiaGpu,
    Cpu,
}

impl DeviceMode {
    pub fn id(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::NvidiaGpu => "gpu",
            Self::Cpu => "cpu",
        }
    }
    pub fn from_id(s: &str) -> Self {
        match s {
            "gpu" => Self::NvidiaGpu,
            "cpu" => Self::Cpu,
            _ => Self::Auto,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineBackend {
    Auto,
    WhisperCpp,
    FasterWhisper,
}

impl EngineBackend {
    pub fn id(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::WhisperCpp => "whisper_cpp",
            Self::FasterWhisper => "faster_whisper",
        }
    }
    pub fn from_id(s: &str) -> Self {
        match s {
            "whisper_cpp" => Self::WhisperCpp,
            "faster_whisper" => Self::FasterWhisper,
            _ => Self::Auto,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ModelSpec {
    pub id: &'static str,
    #[allow(dead_code)]
    pub label: &'static str,
    pub size_mb: u64,
    pub hf_url: &'static str,
    pub mirror_url: &'static str,
    pub license: &'static str,
}

pub const MODEL_CATALOG: &[ModelSpec] = &[
    ModelSpec {
        id: "ggml-tiny.bin",
        label: "Whisper Tiny (~75 MB · Fastest)",
        size_mb: 75,
        hf_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.bin",
        mirror_url: "https://www.modelscope.cn/models/ggerganov/whisper.cpp/resolve/master/ggml-tiny.bin",
        license: "MIT",
    },
    ModelSpec {
        id: "ggml-base.bin",
        label: "Whisper Base (~142 MB · Balanced)",
        size_mb: 142,
        hf_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin",
        mirror_url: "https://www.modelscope.cn/models/ggerganov/whisper.cpp/resolve/master/ggml-base.bin",
        license: "MIT",
    },
    ModelSpec {
        id: "ggml-small.bin",
        label: "Whisper Small (~466 MB · Recommended)",
        size_mb: 466,
        hf_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.bin",
        mirror_url: "https://www.modelscope.cn/models/ggerganov/whisper.cpp/resolve/master/ggml-small.bin",
        license: "MIT",
    },
    ModelSpec {
        id: "ggml-medium.bin",
        label: "Whisper Medium (~1530 MB · Hindi / Hinglish Pro)",
        size_mb: 1530,
        hf_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-medium.bin",
        mirror_url: "https://www.modelscope.cn/models/ggerganov/whisper.cpp/resolve/master/ggml-medium.bin",
        license: "MIT",
    },
    ModelSpec {
        id: "ggml-large-v3-turbo.bin",
        label: "Whisper Large v3 Turbo (~1620 MB · Best Accuracy)",
        size_mb: 1620,
        hf_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo.bin",
        mirror_url: "https://www.modelscope.cn/models/ggerganov/whisper.cpp/resolve/master/ggml-large-v3-turbo.bin",
        license: "MIT",
    },
];

pub const VAD_MODEL_ID: &str = "ggml-silero-v5.1.2.bin";
pub const VAD_HF_URL: &str = "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v5.1.2.bin";

#[derive(Clone, Debug)]
pub struct GpuInfo {
    pub available: bool,
    pub name: String,
    pub variant: &'static str,
}

/// Detects NVIDIA GPU & compute capability matching Raunen (`nvidia-smi` -> cuda12 / cuda11 / openblas).
pub fn detect_gpu() -> GpuInfo {
    let Ok(out) = Command::new("nvidia-smi")
        .args(["--query-gpu=name,compute_cap", "--format=csv,noheader"])
        .output()
    else {
        return GpuInfo { available: false, name: "CPU (no NVIDIA GPU detected)".into(), variant: "openblas" };
    };
    if !out.status.success() {
        return GpuInfo { available: false, name: "CPU fallback".into(), variant: "openblas" };
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let Some(first) = text.lines().next() else {
        return GpuInfo { available: false, name: "CPU fallback".into(), variant: "openblas" };
    };
    let parts: Vec<&str> = first.split(',').map(str::trim).collect();
    let name = parts.first().copied().unwrap_or("NVIDIA GPU").to_string();
    let cc = parts.get(1).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
    let variant = if cc >= 8.0 {
        "cuda12"
    } else if cc >= 5.0 {
        "cuda11"
    } else {
        "openblas"
    };
    GpuInfo { available: cc >= 5.0, name, variant }
}

pub fn models_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("models")
}

pub fn engine_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("engine")
}

/// Validates GGML header (`0x67676d6c`) and rejects Git LFS pointer stub files (from Raunen).
pub fn is_valid_ggml_file(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut head = [0u8; 64];
    let Ok(n) = f.read(&mut head) else {
        return false;
    };
    if n < 4 || head.starts_with(b"version https://git-lfs") {
        return false;
    }
    head[0..4] == GGML_MAGIC_LE
}

/// Locates `whisper-cli` in the extension's data directory or PATH.
pub fn locate_whisper_cli(data_dir: &Path) -> Option<PathBuf> {
    let eng = engine_dir(data_dir);
    let bin_names: &[&str] = if cfg!(windows) {
        &["whisper-cli.exe", "main.exe"]
    } else {
        &["whisper-cli", "main"]
    };
    for name in bin_names {
        let local = eng.join(name);
        if local.is_file() {
            return Some(local);
        }
        let sub = eng.join("bin").join(name);
        if sub.is_file() {
            return Some(sub);
        }
    }
    for name in bin_names {
        if let Ok(status) = Command::new(name).arg("--help").stdout(Stdio::null()).stderr(Stdio::null()).status()
            && status.success()
        {
            return Some(PathBuf::from(name));
        }
    }
    None
}

pub fn locate_faster_whisper() -> Option<String> {
    let cands: &[&str] = if cfg!(windows) {
        &["faster-whisper-cli.exe", "faster-whisper-cli"]
    } else {
        &["faster-whisper-cli"]
    };
    for cmd in cands {
        if let Ok(st) = Command::new(cmd).arg("--help").stdout(Stdio::null()).stderr(Stdio::null()).status()
            && st.success()
        {
            return Some((*cmd).to_string());
        }
    }
    None
}

pub fn whisper_engine_download_info(gpu: &GpuInfo) -> (&'static str, String, u64) {
    if cfg!(windows) {
        let (asset, size_mb) = match gpu.variant {
            "cuda12" => ("whisper-cublas-12.4.0-bin-x64.zip", 480),
            "cuda11" => ("whisper-cublas-11.8.0-bin-x64.zip", 390),
            _ => ("whisper-blas-bin-x64.zip", 18),
        };
        let url = format!("https://github.com/ggml-org/whisper.cpp/releases/download/{WHISPER_CPP_TAG}/{asset}");
        ("whisper.cpp release", url, size_mb)
    } else {
        let url = format!("https://github.com/ggml-org/whisper.cpp/releases/tag/{WHISPER_CPP_TAG}");
        ("whisper.cpp release", url, 25)
    }
}

/// Downloads and extracts whisper.cpp binary zip AFTER explicit user consent.
pub fn download_whisper_engine(
    data_dir: &Path,
    gpu: &GpuInfo,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(f32, &str),
) -> Result<PathBuf, String> {
    if !cfg!(windows) {
        return Err("Automatic prebuilt whisper-cli download is configured for Windows; on Linux/macOS install `whisper-cli` via your package manager or place it in PATH.".into());
    }
    let (_, url, est_mb) = whisper_engine_download_info(gpu);
    on_progress(0.05, &format!("Downloading whisper.cpp ({est_mb} MB)…"));
    let dir = engine_dir(data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("create engine dir: {e}"))?;
    let zip_path = dir.join("whisper-engine.zip");
    download_file_with_cancel(&url, &zip_path, cancel, |frac, _| {
        on_progress(0.05 + frac * 0.75, &format!("Downloading whisper.cpp engine ({:.0}%)…", frac * 100.0));
    })?;

    on_progress(0.85, "Extracting whisper-cli…");
    let file = File::open(&zip_path).map_err(|e| format!("open downloaded zip: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("invalid zip: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().map(|n| n.into_owned()).map_err(|e| e.to_string())?;
        if entry.is_dir() || name.contains("..") {
            continue;
        }
        let Some(fname) = Path::new(&name).file_name() else {
            continue;
        };
        let out_path = dir.join(fname);
        let mut out_file = File::create(&out_path).map_err(|e| format!("extract {}: {e}", fname.to_string_lossy()))?;
        std::io::copy(&mut entry, &mut out_file).map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_file(&zip_path);
    on_progress(1.0, "whisper.cpp engine installed");
    locate_whisper_cli(data_dir).ok_or_else(|| "whisper-cli binary not found in extracted archive".into())
}

/// Downloads a Whisper GGML model AFTER explicit user consent, checking HF -> ModelScope fallback and GGML magic bytes.
pub fn download_model(
    data_dir: &Path,
    model: &ModelSpec,
    custom_mirror: &str,
    use_mirror_fallback: bool,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(f32, &str),
) -> Result<PathBuf, String> {
    let dir = models_dir(data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("create models dir: {e}"))?;
    let dest = dir.join(model.id);
    let tmp = dir.join(format!("{}.part", model.id));

    let mut urls: Vec<String> = Vec::new();
    let trimmed_custom = custom_mirror.trim();
    if !trimmed_custom.is_empty() {
        urls.push(format!("{}/{}", trimmed_custom.trim_end_matches('/'), model.id));
    }
    urls.push(model.hf_url.to_string());
    if use_mirror_fallback && !model.mirror_url.is_empty() {
        urls.push(model.mirror_url.to_string());
    }

    let mut last_err = String::new();
    for url in urls {
        on_progress(0.02, &format!("Downloading {} (~{} MB)…", model.id, model.size_mb));
        match download_file_with_cancel(&url, &tmp, cancel, |frac, msg| {
            on_progress(0.02 + frac * 0.95, msg);
        }) {
            Ok(()) => {
                if !is_valid_ggml_file(&tmp) {
                    let _ = std::fs::remove_file(&tmp);
                    last_err = format!("downloaded file from {url} failed GGML header verification");
                    continue;
                }
                std::fs::rename(&tmp, &dest).map_err(|e| format!("finalize model: {e}"))?;
                on_progress(1.0, &format!("Model `{}` ready", model.id));
                return Ok(dest);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                last_err = e;
                if cancel.load(Ordering::Relaxed) {
                    return Err("Download cancelled".into());
                }
            }
        }
    }
    Err(if last_err.is_empty() { "model download failed".into() } else { last_err })
}

fn download_file_with_cancel(
    url: &str,
    dest: &Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(f32, &str),
) -> Result<(), String> {
    let resp = ureq::get(url).call().map_err(|e| format!("HTTP request to {url} failed: {e}"))?;
    let total_len: Option<u64> = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse().ok());

    let mut reader = resp.into_body().into_reader();
    let mut out = File::create(dest).map_err(|e| format!("create file {}: {e}", dest.display()))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut downloaded: u64 = 0;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled by user".into());
        }
        let n = reader.read(&mut buf).map_err(|e| format!("download read error: {e}"))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| format!("write error: {e}"))?;
        downloaded = downloaded.saturating_add(n as u64);
        let frac = total_len.map(|t| (downloaded as f32 / t.max(1) as f32).clamp(0.0, 1.0)).unwrap_or(0.5);
        let mb = downloaded as f64 / (1024.0 * 1024.0);
        on_progress(frac, &format!("Downloaded {mb:.1} MB…"));
    }
    out.flush().map_err(|e| e.to_string())?;
    Ok(())
}

pub struct TranscribeOptions {
    pub data_dir: PathBuf,
    pub work_dir: PathBuf,
    pub wav_path: PathBuf,
    pub model_id: String,
    pub language_code: String,
    pub script: ScriptMode,
    pub backend: EngineBackend,
    pub device: DeviceMode,
    pub word_timestamps: bool,
    pub quality_beam_size: u8,
    pub use_vad: bool,
    pub local_engine_override: Option<PathBuf>,
    pub local_model_override: Option<PathBuf>,
}

/// Runs speech-to-text on `wav_path` using the configured backend (`whisper.cpp` or `Faster-Whisper`).
pub fn run_transcription(
    opts: &TranscribeOptions,
    cancel: &Arc<AtomicBool>,
    mut on_progress: impl FnMut(f32, &str),
) -> Result<Vec<TimedToken>, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Transcription cancelled by user.".into());
    }
    let backend = match opts.backend {
        EngineBackend::Auto => {
            let has_local_cli = opts.local_engine_override.as_ref().is_some_and(|p| p.is_file());
            if has_local_cli || locate_whisper_cli(&opts.data_dir).is_some() {
                EngineBackend::WhisperCpp
            } else if locate_faster_whisper().is_some() {
                EngineBackend::FasterWhisper
            } else {
                return Err("No speech-to-text engine found. Use Download required files or configure a local binary in Engine and Models.".into());
            }
        }
        other => other,
    };

    match backend {
        EngineBackend::WhisperCpp | EngineBackend::Auto => run_whisper_cpp(opts, cancel, &mut on_progress),
        EngineBackend::FasterWhisper => run_faster_whisper(opts, cancel, &mut on_progress),
    }
}

fn run_whisper_cpp(
    opts: &TranscribeOptions,
    cancel: &Arc<AtomicBool>,
    on_progress: &mut impl FnMut(f32, &str),
) -> Result<Vec<TimedToken>, String> {
    let bin = opts
        .local_engine_override
        .clone()
        .filter(|p| p.is_file())
        .or_else(|| locate_whisper_cli(&opts.data_dir))
        .ok_or_else(|| "whisper-cli is not installed yet. Install it from Engine and Models.".to_string())?;
    let model_path = opts
        .local_model_override
        .clone()
        .filter(|p| p.is_file())
        .unwrap_or_else(|| models_dir(&opts.data_dir).join(&opts.model_id));
    if !is_valid_ggml_file(&model_path) {
        return Err(format!("Model `{}` is missing or invalid GGML. Download or select it in Engine and Models.", opts.model_id));
    }

    let out_prefix = opts.work_dir.join("raunen-out");
    let json_path = opts.work_dir.join("raunen-out.json");
    let _ = std::fs::remove_file(&json_path);

    let mut cmd = Command::new(&bin);
    cmd.arg("-m")
        .arg(&model_path)
        .arg("-f")
        .arg(&opts.wav_path)
        .arg("-l")
        .arg(resolve_whisper_language(&opts.language_code))
        .arg("-bs")
        .arg(opts.quality_beam_size.clamp(1, 8).to_string())
        .arg("-pp")
        .arg("-ojf")
        .arg("-of")
        .arg(&out_prefix)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    if let Some(prompt) = recommended_initial_prompt(&opts.language_code, opts.script) {
        cmd.arg("--prompt").arg(prompt);
    }

    if opts.device == DeviceMode::Cpu {
        cmd.arg("-ng");
    }

    let vad_path = models_dir(&opts.data_dir).join(VAD_MODEL_ID);
    if opts.use_vad && is_valid_ggml_file(&vad_path) {
        cmd.arg("--vad").arg("-vm").arg(&vad_path);
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    on_progress(0.1, "Running whisper.cpp transcription…");
    let mut child = cmd.spawn().map_err(|e| format!("failed to launch whisper-cli: {e}"))?;
    let stderr = child.stderr.take();
    let mut stderr_tail = String::new();

    if let Some(err_pipe) = stderr {
        let reader = BufReader::new(err_pipe);
        for line in reader.lines().map_while(Result::ok) {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Transcription cancelled".into());
            }
            if let Some(pct) = parse_whisper_progress(&line) {
                on_progress(0.1 + 0.85 * (pct / 100.0), &format!("Transcribing… {pct:.0}%"));
            }
            stderr_tail = line;
        }
    }

    let status = child.wait().map_err(|e| format!("whisper-cli wait error: {e}"))?;
    if !status.success() {
        return Err(format!("whisper-cli exited with {status}: {stderr_tail}"));
    }
    if !json_path.is_file() {
        return Err("whisper-cli did not write full JSON output (`raunen-out.json`)".into());
    }
    let raw = std::fs::read_to_string(&json_path).map_err(|e| format!("read JSON output: {e}"))?;
    parse_whisper_cpp_json(&raw, opts.word_timestamps)
}

fn run_faster_whisper(
    opts: &TranscribeOptions,
    cancel: &Arc<AtomicBool>,
    on_progress: &mut impl FnMut(f32, &str),
) -> Result<Vec<TimedToken>, String> {
    let bin = opts
        .local_engine_override
        .as_ref()
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .or_else(locate_faster_whisper)
        .ok_or_else(|| "faster-whisper-cli not found on PATH".to_string())?;
    let json_dir = opts.work_dir.join("fw-out");
    std::fs::create_dir_all(&json_dir).map_err(|e| e.to_string())?;

    let mut cmd = Command::new(bin);
    cmd.arg(&opts.wav_path)
        .arg("--output_dir")
        .arg(&json_dir)
        .arg("--output_format")
        .arg("json")
        .arg("--language")
        .arg(resolve_whisper_language(&opts.language_code))
        .arg("--word_timestamps")
        .arg(if opts.word_timestamps { "True" } else { "False" })
        .arg("--device")
        .arg(match opts.device {
            DeviceMode::Cpu => "cpu",
            _ => "auto",
        });

    on_progress(0.1, "Running Faster-Whisper…");
    let mut child = cmd.spawn().map_err(|e| format!("spawn faster-whisper-cli: {e}"))?;
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Transcription cancelled".into());
        }
        match child.try_wait() {
            Ok(Some(st)) => {
                if !st.success() {
                    return Err(format!("faster-whisper-cli failed with {st}"));
                }
                break;
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(120)),
            Err(e) => return Err(e.to_string()),
        }
    }

    let stem = opts.wav_path.file_stem().and_then(|s| s.to_str()).unwrap_or("audio");
    let json_path = json_dir.join(format!("{stem}.json"));
    let raw = std::fs::read_to_string(&json_path).map_err(|e| format!("read faster-whisper JSON: {e}"))?;
    parse_faster_whisper_json(&raw, opts.word_timestamps)
}

fn parse_whisper_progress(line: &str) -> Option<f32> {
    let pos = line.find("progress =")?;
    let rest = &line[pos + "progress =".len()..];
    let num_str = rest.trim().strip_suffix('%').unwrap_or(rest.trim());
    num_str.trim().parse::<f32>().ok().map(|v| v.clamp(0.0, 100.0))
}

/// Parses `whisper-cli -ojf` JSON output (segments + word-level timestamps).
pub fn parse_whisper_cpp_json(raw: &str, prefer_words: bool) -> Result<Vec<TimedToken>, String> {
    let root: serde_json::Value = serde_json::from_str(raw).map_err(|e| format!("parse whisper JSON: {e}"))?;
    let segments = root
        .get("transcription")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "missing `transcription` array in whisper.cpp output".to_string())?;

    let mut out = Vec::new();
    for seg in segments {
        if prefer_words && let Some(tokens) = seg.get("tokens").and_then(|v| v.as_array()) {
            let mut extracted_any = false;
            for tok in tokens {
                let text = tok.get("text").and_then(|v| v.as_str()).unwrap_or("");
                if text.starts_with("[_") || text.trim().is_empty() {
                    continue;
                }
                let start_ms = tok.pointer("/offsets/from").and_then(|v| v.as_i64()).unwrap_or(0);
                let end_ms = tok.pointer("/offsets/to").and_then(|v| v.as_i64()).unwrap_or(start_ms + 100);
                out.push(TimedToken {
                    start_s: (start_ms as f64) / 1000.0,
                    end_s: (end_ms as f64) / 1000.0,
                    text: text.trim().to_string(),
                    speaker: None,
                });
                extracted_any = true;
            }
            if extracted_any {
                continue;
            }
        }
        let text = seg.get("text").and_then(|v| v.as_str()).unwrap_or("").trim();
        if text.is_empty() {
            continue;
        }
        let start_ms = seg.pointer("/offsets/from").and_then(|v| v.as_i64()).unwrap_or(0);
        let end_ms = seg.pointer("/offsets/to").and_then(|v| v.as_i64()).unwrap_or(start_ms + 1000);
        out.push(TimedToken {
            start_s: (start_ms as f64) / 1000.0,
            end_s: (end_ms as f64) / 1000.0,
            text: text.to_string(),
            speaker: None,
        });
    }
    Ok(out)
}

pub fn parse_faster_whisper_json(raw: &str, prefer_words: bool) -> Result<Vec<TimedToken>, String> {
    let root: serde_json::Value = serde_json::from_str(raw).map_err(|e| format!("parse faster-whisper JSON: {e}"))?;
    let segments = root
        .get("segments")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "missing `segments` array in faster-whisper output".to_string())?;

    let mut out = Vec::new();
    for seg in segments {
        if prefer_words && let Some(words) = seg.get("words").and_then(|v| v.as_array()) {
            let mut any = false;
            for w in words {
                let text = w.get("word").and_then(|v| v.as_str()).unwrap_or("").trim();
                if text.is_empty() {
                    continue;
                }
                let s = w.get("start").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let e = w.get("end").and_then(|v| v.as_f64()).unwrap_or(s + 0.2);
                out.push(TimedToken { start_s: s, end_s: e, text: text.to_string(), speaker: None });
                any = true;
            }
            if any {
                continue;
            }
        }
        let text = seg.get("text").and_then(|v| v.as_str()).unwrap_or("").trim();
        if !text.is_empty() {
            let s = seg.get("start").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let e = seg.get("end").and_then(|v| v.as_f64()).unwrap_or(s + 1.0);
            out.push(TimedToken { start_s: s, end_s: e, text: text.to_string(), speaker: None });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_whisper_cpp_word_tokens_and_checks_ggml_magic() {
        let json = r#"{
            "transcription": [
                {
                    "offsets": { "from": 100, "to": 1400 },
                    "text": " Kal meeting hai",
                    "tokens": [
                        { "text": " Kal", "offsets": { "from": 100, "to": 450 } },
                        { "text": " meeting", "offsets": { "from": 450, "to": 900 } },
                        { "text": " hai", "offsets": { "from": 900, "to": 1350 } }
                    ]
                }
            ]
        }"#;
        let tokens = parse_whisper_cpp_json(json, true).unwrap();
        assert_eq!(tokens.len(), 3);
        assert_eq!(tokens[1].text, "meeting");
        assert!((tokens[1].start_s - 0.45).abs() < 0.001);

        let tmp = tempfile::tempdir().unwrap();
        let bad = tmp.path().join("lfs.bin");
        std::fs::write(&bad, b"version https://git-lfs.github.com/spec/v1\n").unwrap();
        assert!(!is_valid_ggml_file(&bad));

        let good = tmp.path().join("valid.bin");
        std::fs::write(&good, b"lmgg\x01\x00\x00\x00").unwrap();
        assert!(is_valid_ggml_file(&good));
    }

    #[test]
    fn cancellation_aborts_before_spawning_backend() {
        let tmp = tempfile::tempdir().unwrap();
        let wav = tmp.path().join("in.wav");
        let models = models_dir(tmp.path());
        std::fs::create_dir_all(&models).unwrap();
        let model = models.join("ggml-tiny.bin");
        std::fs::write(&model, b"lmgg\x01\x00\x00\x00").unwrap();
        std::fs::write(&wav, b"RIFF").unwrap();

        let opts = TranscribeOptions {
            data_dir: tmp.path().to_path_buf(),
            work_dir: tmp.path().to_path_buf(),
            wav_path: wav,
            model_id: "ggml-tiny.bin".into(),
            language_code: "en".into(),
            script: ScriptMode::AutoPreserve,
            backend: EngineBackend::Auto,
            device: DeviceMode::Cpu,
            word_timestamps: true,
            quality_beam_size: 1,
            use_vad: false,
            local_engine_override: None,
            local_model_override: None,
        };
        let cancel = std::sync::Arc::new(AtomicBool::new(true));
        let err = run_transcription(&opts, &cancel, |_, _| {}).unwrap_err();
        assert!(err.to_ascii_lowercase().contains("cancel"), "unexpected error: {err}");
    }
}
