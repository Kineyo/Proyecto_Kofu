//! `llama-server` child process lifecycle manager (auto-start when `models/*.gguf` exists).

use std::env;
use std::fs;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use thiserror::Error;

/// Default chat model for CPU-only builds (`LiquidAI/LFM3-1.7B`).
pub const CPU_CHAT_MODEL_ID: &str = "hf.co/LiquidAI/LFM3-1.7B-GGUF:Q4_K_M";
/// Default document-generation model (hot-swapped in when generating Word/PPTX).
pub const DOC_MUDA_MODEL_ID: &str = "hf.co/shebxyd/gemma-3-270m-muda-rag-gguf";

/// Role requested when resolving or hot-swapping local GGUF models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelRole {
    Chat,
    Document,
}

/// Returns `true` when Kofu is running in CPU-only mode:
/// - compiled with `--features cpu-only`, OR
/// - `KOFU_VARIANT=cpu` env var, OR
/// - `VARIANT.txt` next to `exec_dir` containing `variant=cpu`.
pub fn is_cpu_only_build(exec_dir: &Path) -> bool {
    if cfg!(feature = "cpu-only") {
        return true;
    }
    if env::var("KOFU_VARIANT")
        .map(|v| v.trim().eq_ignore_ascii_case("cpu"))
        .unwrap_or(false)
    {
        return true;
    }
    if let Ok(raw) = fs::read_to_string(exec_dir.join("VARIANT.txt")) {
        if raw.lines().any(|l| l.trim().eq_ignore_ascii_case("variant=cpu")) {
            return true;
        }
    }
    false
}

/// Finds the best local `.gguf` file inside `models_dir` for the given [`ModelRole`].
///
/// - In CPU-only mode: prefers `lfm3` for [`ModelRole::Chat`] and `gemma-3-270m-muda` / `muda`
///   for [`ModelRole::Document`].
/// - Falls back to the first matching `.gguf` if the preferred role model is not yet downloaded.
pub fn find_role_gguf(models_dir: &Path, role: ModelRole, cpu_only: bool) -> Option<PathBuf> {
    let ggufs = list_ggufs_in_dir(models_dir);
    if ggufs.is_empty() {
        return None;
    }
    let name_of = |p: &Path| {
        p.file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default()
    };
    match role {
        ModelRole::Chat if cpu_only => ggufs
            .iter()
            .find(|p| name_of(p).contains("lfm3"))
            .cloned()
            .or_else(|| ggufs.into_iter().next()),
        ModelRole::Document => ggufs
            .iter()
            .find(|p| {
                let n = name_of(p);
                n.contains("gemma-3-270m-muda") || n.contains("muda-rag")
            })
            .or_else(|| ggufs.iter().find(|p| name_of(p).contains("muda")))
            .cloned()
            .or_else(|| ggufs.into_iter().next()),
        ModelRole::Chat => ggufs.into_iter().next(),
    }
}

/// Errors raised while managing `llama-server`.
#[derive(Debug, Error)]
pub enum LlamaServerError {
    #[error("failed to spawn llama-server at {path}: {source}")]
    Spawn {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Thread-safe runtime state shared between [`LlamaServerManager`] and [`crate::llm_client::LlmClient`].
#[derive(Debug)]
pub struct LlamaRuntimeState {
    pub active: AtomicBool,
    pub base_url: RwLock<String>,
    pub active_model: RwLock<Option<String>>,
}

impl LlamaRuntimeState {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            active: AtomicBool::new(false),
            base_url: RwLock::new(base_url.into()),
            active_model: RwLock::new(None),
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn get_base_url(&self) -> String {
        self.base_url
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_base_url(&self, url: impl Into<String>) {
        let mut guard = self.base_url.write().unwrap_or_else(|e| e.into_inner());
        *guard = url.into();
    }

    pub fn get_active_model(&self) -> Option<String> {
        self.active_model
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_active_model(&self, model: Option<String>) {
        let mut guard = self.active_model.write().unwrap_or_else(|e| e.into_inner());
        *guard = model;
    }

    pub fn mark_active(&self, base_url: &str, model: Option<String>) {
        self.set_base_url(base_url);
        self.set_active_model(model);
        self.active.store(true, Ordering::Release);
    }

    pub fn mark_inactive(&self) {
        self.active.store(false, Ordering::Release);
        self.set_active_model(None);
    }
}

impl Default for LlamaRuntimeState {
    fn default() -> Self {
        Self::new("http://127.0.0.1:11435")
    }
}

/// Configuration for [`LlamaServerManager`].
#[derive(Debug, Clone)]
pub struct LlamaServerConfig {
    pub bin_dir: PathBuf,
    pub models_dir: PathBuf,
    pub host: String,
    pub port: u16,
    pub ctx_size: u32,
    pub explicit_model: Option<PathBuf>,
}

impl LlamaServerConfig {
    pub fn new(bin_dir: PathBuf, models_dir: PathBuf) -> Self {
        Self {
            bin_dir,
            models_dir,
            host: "127.0.0.1".to_string(),
            port: 11435,
            ctx_size: 8192,
            explicit_model: None,
        }
    }

    pub fn base_url(&self) -> String {
        format!("http://{}:{}", self.host, self.port)
    }
}

/// Manages a local `llama-server` subprocess and cleans it up on [`Drop`].
pub struct LlamaServerManager {
    config: LlamaServerConfig,
    child: Option<Child>,
    state: Arc<LlamaRuntimeState>,
}

impl LlamaServerManager {
    pub fn new(config: LlamaServerConfig) -> Self {
        let state = Arc::new(LlamaRuntimeState::new(config.base_url()));
        Self {
            config,
            child: None,
            state,
        }
    }

    pub fn with_state(config: LlamaServerConfig, state: Arc<LlamaRuntimeState>) -> Self {
        state.set_base_url(config.base_url());
        Self {
            config,
            child: None,
            state,
        }
    }

    pub fn state(&self) -> Arc<LlamaRuntimeState> {
        Arc::clone(&self.state)
    }

    pub fn config(&self) -> &LlamaServerConfig {
        &self.config
    }

    /// Resolves the `llama-server` binary path (`bin/llama-server[.exe]`, then `PATH`).
    pub fn resolve_binary(&self) -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        let bin_name = "llama-server.exe";
        #[cfg(not(target_os = "windows"))]
        let bin_name = "llama-server";

        let candidate = self.config.bin_dir.join(bin_name);
        if candidate.is_file() {
            return Some(candidate);
        }

        if let Some(path_var) = env::var_os("PATH") {
            for dir in env::split_paths(&path_var) {
                let in_path = dir.join(bin_name);
                if in_path.is_file() {
                    return Some(in_path);
                }
            }
        }
        None
    }

    /// Resolves the GGUF model path (`explicit_model`, `KOFU_GGUF_MODEL`, or first sorted `models/*.gguf`).
    pub fn resolve_model(&self) -> Option<PathBuf> {
        if let Some(ref explicit) = self.config.explicit_model {
            if explicit.is_file() {
                return Some(explicit.clone());
            }
            return None;
        }
        if let Ok(env_model) = env::var("KOFU_GGUF_MODEL") {
            let trimmed = env_model.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                return p.is_file().then_some(p);
            }
        }
        let ggufs = self.list_local_ggufs();
        let cpu_only = self
            .config
            .bin_dir
            .parent()
            .map(is_cpu_only_build)
            .unwrap_or(cfg!(feature = "cpu-only"));
        if cpu_only {
            if let Some(chat_gguf) = find_role_gguf(&self.config.models_dir, ModelRole::Chat, true)
            {
                return Some(chat_gguf);
            }
        }
        if let Some(preferred) = ggufs.iter().find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| {
                    let lower = n.to_ascii_lowercase();
                    lower.contains("gemma-3-270m-muda")
                        || lower.contains("qwen3.5-4b-base-muda")
                        || lower.contains("muda")
                })
        }) {
            return Some(preferred.clone());
        }
        ggufs.into_iter().next()
    }

    /// Lists all `.gguf` files in `models_dir`, sorted deterministically.
    pub fn list_local_ggufs(&self) -> Vec<PathBuf> {
        list_ggufs_in_dir(&self.config.models_dir)
    }

    /// Starts `llama-server` if needed, reusing an already healthy instance on `config.base_url()`.
    ///
    /// Probes free ports `11435..=11455` if the preferred port is occupied by a non-llama process,
    /// passes low-latency flags, and automatically retries without `--flash-attn auto` or with
    /// `-ngl 0` if the child exits quickly with an error.
    pub fn start(&mut self) -> Result<bool, LlamaServerError> {
        if self.is_running() {
            self.state.active.store(true, Ordering::Release);
            return Ok(false);
        }

        let configured_url = self.config.base_url();
        if let Some(existing_model) = probe_llama_healthy(&configured_url) {
            self.state.mark_active(&configured_url, existing_model);
            return Ok(false);
        }

        let Some(llama_bin) = self.resolve_binary() else {
            return Ok(false);
        };
        let Some(gguf_model) = self.resolve_model() else {
            return Ok(false);
        };

        if is_port_open(&self.config.host, self.config.port) {
            let Some(free_port) = find_free_llama_port(&self.config.host) else {
                return Ok(false);
            };
            self.config.port = free_port;
        }

        let ctx_size = env_u32("KOFU_LLAMA_CTX").unwrap_or(self.config.ctx_size);
        let cpu_only = self
            .config
            .bin_dir
            .parent()
            .map(is_cpu_only_build)
            .unwrap_or(cfg!(feature = "cpu-only"));
        let default_ngl = if cpu_only { 0 } else { 99 };
        let ngl = env_i32("KOFU_LLAMA_NGL").unwrap_or(default_ngl);
        let default_threads = (thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            / 2)
        .clamp(2, 16);
        let threads = env_usize("KOFU_LLAMA_THREADS").unwrap_or(default_threads);
        let use_flash_attn = env::var("KOFU_LLAMA_FA").as_deref() != Ok("0");

        let mut attempts: Vec<(i32, bool)> = vec![(ngl, use_flash_attn)];
        if use_flash_attn {
            attempts.push((ngl, false));
        }
        if ngl != 0 {
            attempts.push((0, false));
        }

        let model_label = gguf_model
            .file_name()
            .map(|n| n.to_string_lossy().to_string());

        for (attempt_ngl, attempt_fa) in attempts {
            let mut cmd = build_llama_command(
                &llama_bin,
                &gguf_model,
                &self.config.host,
                self.config.port,
                ctx_size,
                attempt_ngl,
                threads,
                attempt_fa,
            );

            let mut child = cmd.spawn().map_err(|source| LlamaServerError::Spawn {
                path: llama_bin.clone(),
                source,
            })?;

            match settle_child_startup(&mut child, &self.config.base_url()) {
                StartupOutcome::Running => {
                    self.child = Some(child);
                    self.state
                        .mark_active(&self.config.base_url(), model_label);
                    return Ok(true);
                }
                StartupOutcome::ExitedSuccess => {
                    self.state.mark_inactive();
                    return Ok(false);
                }
                StartupOutcome::ExitedError => {
                    continue;
                }
            }
        }

        self.state.mark_inactive();
        Ok(false)
    }

    /// Stops any active `llama-server` process and restarts with `path`.
    pub fn switch_model(&mut self, path: &Path) -> Result<bool, LlamaServerError> {
        self.stop();
        self.config.explicit_model = Some(path.to_path_buf());
        self.start()
    }

    /// Hot-swaps `llama-server` to `path` only if it is not already serving that exact file.
    pub fn ensure_model_loaded(&mut self, path: &Path) -> Result<bool, LlamaServerError> {
        let target_name = path.file_name().map(|n| n.to_string_lossy().to_string());
        if self.is_running() && target_name.is_some() && self.state.get_active_model() == target_name
        {
            return Ok(false);
        }
        self.switch_model(path)
    }

    /// Ensures the local `llama-server` is running the preferred model for `role`
    /// (in CPU-only builds: `LFM3-1.7B` for chat, `gemma-3-270m-muda` for documents).
    pub fn hot_swap_for_role(
        &mut self,
        role: ModelRole,
        exec_dir: &Path,
    ) -> Result<Option<String>, LlamaServerError> {
        let cpu_only = is_cpu_only_build(exec_dir);
        let Some(target) = find_role_gguf(&self.config.models_dir, role, cpu_only) else {
            return Ok(self.state.get_active_model());
        };
        let label = target.file_name().map(|n| n.to_string_lossy().to_string());
        let _ = self.ensure_model_loaded(&target)?;
        Ok(label)
    }

    /// Polls until `llama-server` responds to `/health` or `/v1/models`, or until `timeout` expires.
    pub fn wait_ready(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.child.is_some() && !self.is_running() {
                self.state.mark_inactive();
                return false;
            }
            let url = self.config.base_url();
            if let Some(model_opt) = probe_llama_healthy(&url) {
                let active_model = model_opt.or_else(|| self.state.get_active_model());
                self.state.mark_active(&url, active_model);
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// Returns `true` if the managed child process is currently alive.
    pub fn is_running(&mut self) -> bool {
        let Some(child) = self.child.as_mut() else {
            return false;
        };
        match child.try_wait() {
            Ok(None) => true,
            Ok(Some(_)) | Err(_) => {
                self.child = None;
                self.state.mark_inactive();
                false
            }
        }
    }

    /// Returns the configured base URL for `llama-server`.
    pub fn base_url(&self) -> String {
        self.config.base_url()
    }

    /// Stops the managed `llama-server` process if it is running.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        self.state.mark_inactive();
    }
}

impl Drop for LlamaServerManager {
    fn drop(&mut self) {
        self.stop();
    }
}

enum StartupOutcome {
    Running,
    ExitedSuccess,
    ExitedError,
}

fn settle_child_startup(child: &mut Child, base_url: &str) -> StartupOutcome {
    for step in 0..8 {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    StartupOutcome::ExitedSuccess
                } else {
                    StartupOutcome::ExitedError
                };
            }
            Ok(None) => {
                if step > 0 && probe_llama_healthy(base_url).is_some() {
                    return StartupOutcome::Running;
                }
            }
            Err(_) => return StartupOutcome::ExitedError,
        }
        thread::sleep(Duration::from_millis(40));
    }
    StartupOutcome::Running
}

#[allow(clippy::too_many_arguments)]
fn build_llama_command(
    llama_bin: &Path,
    gguf_model: &Path,
    host: &str,
    port: u16,
    ctx_size: u32,
    ngl: i32,
    threads: usize,
    flash_attn: bool,
) -> Command {
    let mut cmd = Command::new(llama_bin);
    cmd.arg("-m")
        .arg(gguf_model)
        .arg("--host")
        .arg(host)
        .arg("--port")
        .arg(port.to_string())
        .arg("-c")
        .arg(ctx_size.to_string())
        .arg("-ngl")
        .arg(ngl.to_string())
        .arg("-t")
        .arg(threads.to_string())
        .arg("-b")
        .arg("1024")
        .arg("-ub")
        .arg("512")
        .arg("-np")
        .arg("2")
        .arg("--cont-batching")
        .arg("--cache-reuse")
        .arg("256")
        .arg("--jinja");

    if flash_attn {
        cmd.arg("--flash-attn").arg("auto");
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    cmd
}

/// Probes `GET /health` and `GET /v1/models` on `base_url`.
/// Returns `Some(active_model_opt)` when a healthy `llama-server` responds, or `None` otherwise.
fn probe_llama_healthy(base_url: &str) -> Option<Option<String>> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(350))
        .timeout_read(Duration::from_millis(750))
        .build();

    if let Ok(resp) = agent.get(&format!("{base_url}/v1/models")).call() {
        if resp.status() == 200 {
            if let Ok(val) = resp.into_json::<Value>() {
                if let Some(arr) = val.get("data").and_then(Value::as_array) {
                    let first_id = arr
                        .iter()
                        .filter_map(|m| m.get("id").and_then(Value::as_str))
                        .find(|s| !s.is_empty())
                        .map(ToString::to_string);
                    return Some(first_id);
                }
            }
            return Some(None);
        }
    }

    if let Ok(resp) = agent.get(&format!("{base_url}/health")).call() {
        if resp.status() == 200 {
            return Some(None);
        }
    }

    None
}

fn find_free_llama_port(host: &str) -> Option<u16> {
    (11435..=11455).find(|&port| {
        !is_port_open(host, port) && TcpListener::bind((host, port)).is_ok()
    })
}

fn list_ggufs_in_dir(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut ggufs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
        })
        .collect();
    ggufs.sort();
    ggufs
}

fn is_port_open(host: &str, port: u16) -> bool {
    let Ok(addr) = format!("{host}:{port}").parse::<SocketAddr>() else {
        return false;
    };
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
}

fn env_u32(key: &str) -> Option<u32> {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|&v| v > 0)
}

fn env_i32(key: &str) -> Option<i32> {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<i32>().ok())
}

fn env_usize(key: &str) -> Option<usize> {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&v| v > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn test_find_role_gguf_cpu_only_chat_and_doc() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("kofu_role_gguf_{nanos}"));
        fs::create_dir_all(&dir).unwrap();

        let lfm = dir.join("LFM3-1.7B-Q4_K_M.gguf");
        let gemma = dir.join("gemma-3-270m-muda-rag-q8_0.gguf");
        fs::write(&lfm, b"gguf").unwrap();
        fs::write(&gemma, b"gguf").unwrap();

        assert_eq!(find_role_gguf(&dir, ModelRole::Chat, true), Some(lfm.clone()));
        assert_eq!(
            find_role_gguf(&dir, ModelRole::Document, true),
            Some(gemma.clone())
        );

        let variant_file = dir.join("VARIANT.txt");
        fs::write(&variant_file, "artifact=kofu-linux-x64-cpu\nvariant=cpu\n").unwrap();
        assert!(is_cpu_only_build(&dir));

        let _ = fs::remove_dir_all(&dir);
    }
}
