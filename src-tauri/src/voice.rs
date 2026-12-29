//! Voice to text, entirely on this computer: whisper.cpp (whisper-rs, Vulkan on the GPU, CPU if
//! there is none) with the large-v3 model. The window records the microphone (16 kHz mono) and sends
//! the samples here; the text comes back for the user to edit before sending.
//!
//! The model (3.1 GB) is fetched once from the official whisper.cpp model repository on Hugging Face
//! when the user asks (Settings → General), checked against its published SHA-256, and kept in
//! data/models. That download is the only network call; audio never leaves the computer.
//!
//! The microphone: WebKitGTK denies it unless the app allows it. Council allows an audio-only request
//! only right after the user pressed a mic button (`arm`, valid for a few seconds); camera and screen
//! requests are always refused.

use crate::state::AppState;
use anyhow::{bail, Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

pub const MODEL_FILE: &str = "ggml-large-v3.bin";
const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3.bin";
const MODEL_SHA256: &str = "64d182b440b98d5203c4f9bd541544d84c605196c4f7b845dfa11fb23594d1e2";
const MODEL_BYTES: u64 = 3_095_033_483;
/// Ten minutes of 16 kHz audio.
const MAX_SAMPLES: usize = 16_000 * 600;

pub fn model_path(st: &AppState) -> PathBuf {
    st.paths.data.join("models").join(MODEL_FILE)
}

#[derive(Serialize)]
pub struct VoiceStatus {
    pub ready: bool,
    pub downloading: bool,
    /// 0–1 while downloading.
    pub progress: f64,
    pub error: Option<String>,
    pub model_bytes: u64,
    pub loaded: bool,
}

fn downloading() -> &'static AtomicBool {
    static D: AtomicBool = AtomicBool::new(false);
    &D
}
fn last_error() -> &'static Mutex<Option<String>> {
    static E: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    E.get_or_init(|| Mutex::new(None))
}
fn ctx_cell() -> &'static Mutex<Option<Arc<WhisperContext>>> {
    static C: OnceLock<Mutex<Option<Arc<WhisperContext>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

pub fn status(st: &AppState) -> VoiceStatus {
    let p = model_path(st);
    let part = p.with_extension("bin.part");
    let dl = downloading().load(Ordering::SeqCst);
    let progress = if dl { std::fs::metadata(&part).map(|m| m.len() as f64 / MODEL_BYTES as f64).unwrap_or(0.0) } else { 0.0 };
    VoiceStatus {
        ready: std::fs::metadata(&p).map(|m| m.len() == MODEL_BYTES).unwrap_or(false),
        downloading: dl,
        progress,
        error: last_error().lock().unwrap_or_else(|e| e.into_inner()).clone(),
        model_bytes: MODEL_BYTES,
        loaded: ctx_cell().lock().unwrap_or_else(|e| e.into_inner()).is_some(),
    }
}

fn sha256_file(p: &std::path::Path) -> Result<String> {
    let mut f = std::fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Fetch the model once (the user asked for it). Runs in the background; `status` shows progress.
pub fn start_download(st: Arc<AppState>) -> Result<()> {
    if status(&st).ready {
        return Ok(());
    }
    if downloading().swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    *last_error().lock().unwrap_or_else(|e| e.into_inner()) = None;
    tauri::async_runtime::spawn(async move {
        let r = download(&st).await;
        if let Err(e) = r {
            *last_error().lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("{e:#}"));
        }
        downloading().store(false, Ordering::SeqCst);
        crate::chats::emit_raw(&st, "voice-changed", serde_json::json!({}));
    });
    Ok(())
}

async fn download(st: &AppState) -> Result<()> {
    let p = model_path(st);
    std::fs::create_dir_all(p.parent().context("models folder")?)?;
    let part = p.with_extension("bin.part");
    let curl = crate::paths::which("curl").context("`curl` was not found")?;
    // -C - resumes an interrupted download.
    let out = tokio::process::Command::new(curl)
        .args(["-sS", "-L", "--fail", "--retry", "3", "-C", "-", "-o"])
        .arg(&part)
        .arg(MODEL_URL)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    if !out.status.success() {
        bail!("Download failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let part2 = part.clone();
    let sum = tauri::async_runtime::spawn_blocking(move || sha256_file(&part2)).await??;
    if sum != MODEL_SHA256 {
        let _ = std::fs::remove_file(&part);
        bail!("The downloaded model didn't match its published checksum; it was deleted. Try again.");
    }
    std::fs::rename(&part, &p)?;
    Ok(())
}

fn context(st: &AppState) -> Result<Arc<WhisperContext>> {
    let mut c = ctx_cell().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(x) = c.as_ref() {
        return Ok(x.clone());
    }
    let p = model_path(st);
    // (Not status(): it takes this same lock.)
    if std::fs::metadata(&p).map(|m| m.len() != MODEL_BYTES).unwrap_or(true) {
        bail!("The voice model isn't downloaded yet (Settings → General → Voice to text)");
    }
    let mut params = WhisperContextParameters::default();
    params.use_gpu(true).flash_attn(true);
    let ctx = WhisperContext::new_with_params(p.to_str().context("model path")?, params).map_err(|e| anyhow::anyhow!("loading the voice model: {e}"))?;
    let ctx = Arc::new(ctx);
    *c = Some(ctx.clone());
    Ok(ctx)
}

/// Load the model ahead of the first dictation (it takes a few seconds), in the background.
pub fn warm_up(st: Arc<AppState>) {
    tauri::async_runtime::spawn_blocking(move || {
        let _ = context(&st);
    });
}

/// 16 kHz mono f32 samples (little-endian bytes) → text. `hint` is a few words the speaker is likely
/// to use (project and people names), which helps with spelling.
pub fn transcribe(st: &AppState, bytes: &[u8], hint: &str, fast: bool) -> Result<String> {
    if bytes.len() % 4 != 0 || bytes.is_empty() {
        bail!("No audio");
    }
    let samples: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    if samples.len() > MAX_SAMPLES {
        bail!("Dictation is limited to 10 minutes at a time");
    }
    if samples.len() < 16_000 / 4 {
        return Ok(String::new());
    }
    let ctx = context(st)?;
    let mut state = ctx.create_state().map_err(|e| anyhow::anyhow!("{e}"))?;
    // Live captions while recording use greedy decoding (several times faster); the final pass beams.
    let mut p = if fast { FullParams::new(SamplingStrategy::Greedy { best_of: 1 }) } else { FullParams::new(SamplingStrategy::BeamSearch { beam_size: 5, patience: -1.0 }) };
    p.set_language(Some("en"));
    p.set_n_threads(std::thread::available_parallelism().map(|n| n.get() as i32).unwrap_or(4).min(8));
    p.set_print_special(false);
    p.set_print_progress(false);
    p.set_print_realtime(false);
    p.set_print_timestamps(false);
    p.set_suppress_blank(true);
    p.set_no_context(true);
    let hint = hint.chars().take(400).collect::<String>();
    if !hint.trim().is_empty() {
        p.set_initial_prompt(&hint);
    }
    state.full(p, &samples).map_err(|e| anyhow::anyhow!("transcribing: {e}"))?;
    let mut text = String::new();
    for seg in state.as_iter() {
        text.push_str(&seg.to_string());
    }
    Ok(clean(&text))
}

/// Whisper's habits on silence or noise: "[BLANK_AUDIO]", "(music)", a lone "Thank you.".
fn clean(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for ch in s.chars() {
        match ch {
            '[' | '(' => depth += 1,
            ']' | ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    let t = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if !t.chars().any(char::is_alphanumeric) || ["thank you.", "thanks for watching!", "you"].contains(&t.to_lowercase().as_str()) {
        return String::new();
    }
    t
}

// ---- microphone permission ---------------------------------------------------------------------

fn armed_until() -> &'static AtomicI64 {
    static A: AtomicI64 = AtomicI64::new(0);
    &A
}

/// The user pressed a mic button: allow one audio request in the next 10 seconds.
pub fn arm() {
    armed_until().store(crate::store::now_ms() + 10_000, Ordering::SeqCst);
}

/// Let the main window's webview use the microphone, only when armed and only for audio.
pub fn setup_webview(app: &tauri::AppHandle) {
    use tauri::Manager;
    let Some(w) = app.get_webview_window("main") else { return };
    let _ = w.with_webview(|wv| {
        use webkit2gtk::glib::prelude::Cast;
        use webkit2gtk::{PermissionRequestExt, SettingsExt, UserMediaPermissionRequest, UserMediaPermissionRequestExt, WebViewExt};
        let view = wv.inner();
        if let Some(s) = view.settings() {
            s.set_enable_media_stream(true);
        }
        view.connect_permission_request(|_, req| {
            let Some(m) = req.downcast_ref::<UserMediaPermissionRequest>() else { return false };
            let ok = m.is_for_audio_device() && !m.is_for_video_device() && armed_until().swap(0, Ordering::SeqCst) >= crate::store::now_ms();
            if ok {
                req.allow();
            } else {
                req.deny();
            }
            true
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_whisper_noise() {
        assert_eq!(clean(" [BLANK_AUDIO]"), "");
        assert_eq!(clean(" Hello (laughs) there. "), "Hello there.");
        assert_eq!(clean(" Thank you."), "");
        assert_eq!(clean(" ."), "");
        assert_eq!(clean(" Thank you for the review."), "Thank you for the review.");
    }

    /// Needs the real model; run with `cargo test voice -- --ignored` after downloading it.
    #[test]
    #[ignore]
    fn transcribes_a_tone_as_nothing_much() {
        let t = tempfile::tempdir().unwrap();
        let mut paths = crate::paths::Paths::from_env().unwrap();
        let store = crate::store::Store::open(&t.path().join("t.db")).unwrap();
        paths.config = t.path().join("config");
        let st = crate::state::AppState::new(paths, store, crate::settings::Settings::default());
        let samples: Vec<u8> = (0..16_000 * 2).flat_map(|i| ((i as f32 * 0.05).sin() * 0.01).to_le_bytes()).collect();
        let t = std::time::Instant::now();
        let r = transcribe(&st, &samples, "", false).unwrap();
        eprintln!("{r:?} in {:?}", t.elapsed());
    }
}
