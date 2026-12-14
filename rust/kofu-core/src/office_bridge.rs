//! Office document bridge for `.docx`, `.pptx`, and `.xlsx`.
//!
//! - `.xlsx` files are handled natively in Rust via [`crate::excel_engine`] (zero Python).
//! - `.docx` and `.pptx` generation, inspection, and snapshot saving are delegated to
//!   `backend/src/office_worker.py` using a warm persistent `--daemon` JSONL child process
//!   guarded by a `Mutex<Option<...>>`, with automatic fallback to one-shot invocation if
//!   the daemon child exits.

use std::collections::VecDeque;
use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thiserror::Error;

use crate::excel_engine::{self, ExcelEngineError};
use crate::office_snapshot::{apply_target_patch, OfficeSnapshot, OfficeSnapshotError};
use crate::paths::KofuPaths;

#[derive(Debug, Error)]
pub enum OfficeBridgeError {
    #[error("office worker script not found (checked {0})")]
    WorkerNotFound(PathBuf),
    #[error("failed to spawn python ({python}): {source}")]
    Spawn {
        python: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to serialize office request: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("failed to write request to python stdin: {0}")]
    StdinWrite(std::io::Error),
    #[error("python office worker exited with status {code}: {stderr}")]
    WorkerFailed { code: i32, stderr: String },
    #[error("invalid JSON response from office worker: {message} (raw: {raw})")]
    InvalidOutput { message: String, raw: String },
    #[error("office worker reported an error: {0}")]
    WorkerError(String),
    #[error("unsupported office file extension: {0}")]
    UnsupportedFormat(String),
    #[error("excel engine error: {0}")]
    Excel(#[from] ExcelEngineError),
    #[error("snapshot patch error: {0}")]
    Snapshot(#[from] OfficeSnapshotError),
}

/// Supported Office output formats delegated to Python.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OfficeFormat {
    Docx,
    Pptx,
}

/// Request sent to `office_worker.py` via stdin JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfficeRequest {
    pub format: OfficeFormat,
    pub output_path: PathBuf,
    pub payload: Value,
}

/// Response returned by `office_worker.py` (or `excel_engine`) as JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfficeResponse {
    pub ok: bool,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

const DEFAULT_OFFICE_TIMEOUT_SECS: u64 = 45;
const STDERR_RING_CAPACITY: usize = 4096;

fn office_timeout() -> Duration {
    let secs = env::var("KOFU_OFFICE_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&s| s > 0)
        .unwrap_or(DEFAULT_OFFICE_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

#[derive(Debug)]
struct WarmWorker {
    child: Child,
    stdin: ChildStdin,
    stdout_rx: mpsc::Receiver<std::io::Result<String>>,
    stderr_ring: Arc<Mutex<VecDeque<u8>>>,
}

impl WarmWorker {
    fn spawn(sidecar_bin: Option<&Path>, python_bin: &Path, worker_script: &Path) -> Result<Self, OfficeBridgeError> {
        let (mut cmd, spawn_bin) = build_worker_command(sidecar_bin, python_bin, worker_script, true);

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = spawn_with_retry(&mut cmd).map_err(|source| OfficeBridgeError::Spawn {
            python: spawn_bin.clone(),
            source,
        })?;

        let stdin = child.stdin.take().ok_or_else(|| OfficeBridgeError::Spawn {
            python: spawn_bin.clone(),
            source: std::io::Error::new(std::io::ErrorKind::BrokenPipe, "missing child stdin"),
        })?;
        let stdout = child.stdout.take().ok_or_else(|| OfficeBridgeError::Spawn {
            python: spawn_bin,
            source: std::io::Error::new(std::io::ErrorKind::BrokenPipe, "missing child stdout"),
        })?;

        let (stdout_tx, stdout_rx) = mpsc::channel::<std::io::Result<String>>();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = stdout_tx.send(Err(std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "office daemon closed stdout",
                        )));
                        break;
                    }
                    Ok(_) => {
                        if stdout_tx.send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = stdout_tx.send(Err(err));
                        break;
                    }
                }
            }
        });

        let stderr_ring = Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_RING_CAPACITY)));
        if let Some(mut stderr_pipe) = child.stderr.take() {
            let ring = Arc::clone(&stderr_ring);
            thread::spawn(move || {
                let mut buf = [0u8; 1024];
                loop {
                    match stderr_pipe.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut guard = ring.lock().unwrap_or_else(|e| e.into_inner());
                            for &b in &buf[..n] {
                                if guard.len() >= STDERR_RING_CAPACITY {
                                    guard.pop_front();
                                }
                                guard.push_back(b);
                            }
                        }
                    }
                }
            });
        }

        Ok(Self {
            child,
            stdin,
            stdout_rx,
            stderr_ring,
        })
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn stderr_tail(&self) -> String {
        let guard = self.stderr_ring.lock().unwrap_or_else(|e| e.into_inner());
        let bytes: Vec<u8> = guard.iter().copied().collect();
        String::from_utf8_lossy(&bytes).trim().to_string()
    }

    fn send_jsonl(&mut self, json_line: &str) -> Result<String, std::io::Error> {
        self.stdin.write_all(json_line.as_bytes())?;
        self.stdin.write_all(b"\n")?;
        self.stdin.flush()?;

        let timeout = office_timeout();
        match self.stdout_rx.recv_timeout(timeout) {
            Ok(Ok(line)) => Ok(line),
            Ok(Err(err)) => Err(err),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = self.child.kill();
                let _ = self.child.wait();
                let tail = self.stderr_tail();
                let msg = if tail.is_empty() {
                    format!("office daemon timed out after {}s", timeout.as_secs())
                } else {
                    format!(
                        "office daemon timed out after {}s: {tail}",
                        timeout.as_secs()
                    )
                };
                Err(std::io::Error::new(std::io::ErrorKind::TimedOut, msg))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "office daemon closed stdout",
            )),
        }
    }

    fn shutdown(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for WarmWorker {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Manages `kofu-office-worker` sidecar or Python `office_worker.py` (`--daemon` JSONL with one-shot fallback)
/// and routes `.xlsx` operations natively to [`excel_engine`].
#[derive(Debug, Clone)]
pub struct OfficeBridge {
    pub python_bin: PathBuf,
    pub worker_script: PathBuf,
    pub sidecar_bin: Option<PathBuf>,
    daemon: Arc<Mutex<Option<WarmWorker>>>,
    use_daemon: bool,
}

impl OfficeBridge {
    pub fn new(python_bin: PathBuf, worker_script: PathBuf) -> Self {
        Self {
            python_bin,
            worker_script,
            sidecar_bin: None,
            daemon: Arc::new(Mutex::new(None)),
            use_daemon: true,
        }
    }

    /// Creates a bridge configured to use a standalone compiled `kofu-office-worker` sidecar binary.
    pub fn with_sidecar(sidecar_bin: PathBuf) -> Self {
        Self {
            python_bin: PathBuf::new(),
            worker_script: PathBuf::new(),
            sidecar_bin: Some(sidecar_bin),
            daemon: Arc::new(Mutex::new(None)),
            use_daemon: true,
        }
    }

    /// Creates a bridge configured to always invoke `office_worker.py` in one-shot mode.
    pub fn new_oneshot(python_bin: PathBuf, worker_script: PathBuf) -> Self {
        Self {
            python_bin,
            worker_script,
            sidecar_bin: None,
            daemon: Arc::new(Mutex::new(None)),
            use_daemon: false,
        }
    }

    /// Resolves bundled `kofu-office-worker` sidecar first, falling back to Python + `backend/src/office_worker.py`.
    pub fn from_paths(paths: &KofuPaths) -> Self {
        let sidecar_bin = resolve_sidecar_bin(&paths.exec_dir, &paths.base_dir);
        let python_bin = resolve_python_bin(&paths.exec_dir, &paths.base_dir);
        let worker_script = resolve_worker_script(&paths.exec_dir, &paths.base_dir);
        Self {
            python_bin,
            worker_script,
            sidecar_bin,
            daemon: Arc::new(Mutex::new(None)),
            use_daemon: true,
        }
    }

    /// Returns `true` if a warm `--daemon` worker child process is currently alive.
    pub fn is_daemon_running(&self) -> bool {
        let mut guard = self.daemon.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_mut() {
            Some(worker) => {
                if worker.is_alive() {
                    true
                } else {
                    *guard = None;
                    false
                }
            }
            None => false,
        }
    }

    /// Terminates the warm `--daemon` worker process if running.
    pub fn shutdown_daemon(&self) {
        let mut guard = self.daemon.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(worker) = guard.take() {
            worker.shutdown();
        }
    }

    /// Sends an [`OfficeRequest`] as JSON and parses [`OfficeResponse`].
    pub fn generate(&self, request: &OfficeRequest) -> Result<OfficeResponse, OfficeBridgeError> {
        let raw_json = self.call_worker_value(&serde_json::to_value(request)?)?;
        parse_office_response(&raw_json)
    }

    /// Inspects an existing `.xlsx`, `.docx`, or `.pptx` file into a unified [`OfficeSnapshot`].
    ///
    /// - `.xlsx` files are read natively in Rust via [`excel_engine::read_xlsx`].
    /// - `.docx` and `.pptx` files are inspected via `office_worker.py` (`action: "inspect"`).
    pub fn inspect(&self, path: &Path) -> Result<OfficeSnapshot, OfficeBridgeError> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();

        if ext == "xlsx" {
            let mut snapshot = OfficeSnapshot::Xlsx(excel_engine::read_xlsx(path)?);
            snapshot.ensure_ids();
            return Ok(snapshot);
        }

        if ext != "docx" && ext != "pptx" {
            return Err(OfficeBridgeError::UnsupportedFormat(if ext.is_empty() {
                "<none>".to_string()
            } else {
                ext
            }));
        }

        let path_str = path.to_string_lossy().to_string();
        let req = json!({
            "action": "inspect",
            "path": path_str,
            "file_path": path_str,
            "output_path": path_str,
        });

        let raw = self.call_worker_value(&req)?;
        let val: Value = serde_json::from_str(&raw).map_err(|e| OfficeBridgeError::InvalidOutput {
            message: e.to_string(),
            raw: raw.clone(),
        })?;

        if val.get("ok").and_then(Value::as_bool) == Some(false) {
            let err_msg = val
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("office worker inspect failed")
                .to_string();
            return Err(OfficeBridgeError::WorkerError(err_msg));
        }

        let snapshot_value = val.get("snapshot").cloned().unwrap_or(val);
        let mut snapshot: OfficeSnapshot =
            serde_json::from_value(snapshot_value).map_err(|e| OfficeBridgeError::InvalidOutput {
                message: e.to_string(),
                raw,
            })?;
        snapshot.ensure_ids();
        Ok(snapshot)
    }

    /// Saves an edited [`OfficeSnapshot`] back to `output_path`.
    ///
    /// - [`OfficeSnapshot::Xlsx`] writes natively via [`excel_engine::write_xlsx`].
    /// - [`OfficeSnapshot::Docx`] and [`OfficeSnapshot::Pptx`] delegate to `office_worker.py`
    ///   with `action: "save_snapshot"`.
    pub fn save_snapshot(
        &self,
        output_path: &Path,
        snapshot: &OfficeSnapshot,
    ) -> Result<OfficeResponse, OfficeBridgeError> {
        match snapshot {
            OfficeSnapshot::Xlsx(xls) => {
                let written = excel_engine::write_xlsx(output_path, xls)?;
                Ok(OfficeResponse {
                    ok: true,
                    path: Some(written.to_string_lossy().to_string()),
                    error: None,
                })
            }
            OfficeSnapshot::Docx(_) | OfficeSnapshot::Pptx(_) => {
                let req = json!({
                    "action": "save_snapshot",
                    "output_path": output_path.to_string_lossy().to_string(),
                    "snapshot": snapshot,
                });
                let raw = self.call_worker_value(&req)?;
                parse_office_response(&raw)
            }
        }
    }

    /// Inspects `path`, patches ONLY `target_id` with `patch`, and writes the updated document back to `path`.
    pub fn patch_element(
        &self,
        path: &Path,
        target_id: &str,
        patch: Value,
    ) -> Result<(OfficeSnapshot, OfficeResponse), OfficeBridgeError> {
        let mut snapshot = self.inspect(path)?;
        apply_target_patch(&mut snapshot, target_id, patch)?;
        let response = self.save_snapshot(path, &snapshot)?;
        Ok((snapshot, response))
    }

    fn active_sidecar(&self) -> Option<&Path> {
        self.sidecar_bin.as_deref().filter(|p| p.is_file())
    }

    fn call_worker_value(&self, request: &Value) -> Result<String, OfficeBridgeError> {
        let sidecar = self.active_sidecar();
        if sidecar.is_none() && !self.worker_script.is_file() {
            return Err(OfficeBridgeError::WorkerNotFound(
                self.sidecar_bin
                    .clone()
                    .unwrap_or_else(|| self.worker_script.clone()),
            ));
        }

        let json_line = serde_json::to_string(request)?;

        if self.use_daemon {
            let mut guard = self.daemon.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(worker) = guard.as_mut() {
                if !worker.is_alive() {
                    *guard = None;
                }
            }

            if guard.is_none() {
                if let Ok(worker) = WarmWorker::spawn(sidecar, &self.python_bin, &self.worker_script) {
                    *guard = Some(worker);
                }
            }

            if let Some(worker) = guard.as_mut() {
                match worker.send_jsonl(&json_line) {
                    Ok(line) => return Ok(line.trim().to_string()),
                    Err(err) => {
                        let is_timeout = err.kind() == std::io::ErrorKind::TimedOut;
                        let err_msg = err.to_string();
                        if let Some(dead) = guard.take() {
                            dead.shutdown();
                        }
                        if is_timeout {
                            return Err(OfficeBridgeError::WorkerFailed {
                                code: -1,
                                stderr: err_msg,
                            });
                        }
                    }
                }
            }
        }

        self.run_oneshot_json(&json_line)
    }

    fn run_oneshot_json(&self, json_payload: &str) -> Result<String, OfficeBridgeError> {
        let (mut cmd, spawn_bin) =
            build_worker_command(self.active_sidecar(), &self.python_bin, &self.worker_script, false);

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = spawn_with_retry(&mut cmd).map_err(|source| OfficeBridgeError::Spawn {
            python: spawn_bin.clone(),
            source,
        })?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(json_payload.as_bytes())
                .map_err(OfficeBridgeError::StdinWrite)?;
        }

        let output = child
            .wait_with_output()
            .map_err(|source| OfficeBridgeError::Spawn {
                python: spawn_bin,
                source,
            })?;

        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

        if !output.status.success() {
            if serde_json::from_str::<OfficeResponse>(&stdout).is_ok() {
                return Ok(stdout);
            }
            return Err(OfficeBridgeError::WorkerFailed {
                code: output.status.code().unwrap_or(-1),
                stderr: if stderr.is_empty() { stdout } else { stderr },
            });
        }

        Ok(stdout)
    }
}

fn parse_office_response(raw: &str) -> Result<OfficeResponse, OfficeBridgeError> {
    serde_json::from_str::<OfficeResponse>(raw).map_err(|e| OfficeBridgeError::InvalidOutput {
        message: e.to_string(),
        raw: raw.to_string(),
    })
}

fn resolve_python_bin(exec_dir: &Path, base_dir: &Path) -> PathBuf {
    if let Ok(custom) = env::var("KOFU_PYTHON") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    #[cfg(target_os = "windows")]
    let venv_rel = Path::new("env").join("Scripts").join("python.exe");
    #[cfg(not(target_os = "windows"))]
    let venv_rel = Path::new("env").join("bin").join("python");

    for dir in [exec_dir, base_dir] {
        let candidate = dir.join(&venv_rel);
        if candidate.is_file() {
            return candidate;
        }
    }

    #[cfg(target_os = "windows")]
    {
        PathBuf::from("python")
    }
    #[cfg(not(target_os = "windows"))]
    {
        PathBuf::from("python3")
    }
}

fn spawn_with_retry(cmd: &mut Command) -> std::io::Result<Child> {
    let mut attempt = 0;
    loop {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(err) if err.raw_os_error() == Some(26) && attempt < 4 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(err) => return Err(err),
        }
    }
}

fn build_worker_command(
    sidecar_bin: Option<&Path>,
    python_bin: &Path,
    worker_script: &Path,
    daemon: bool,
) -> (Command, PathBuf) {
    let (mut cmd, bin_path) = if let Some(sidecar) = sidecar_bin {
        (Command::new(sidecar), sidecar.to_path_buf())
    } else {
        let mut c = Command::new(python_bin);
        c.arg(worker_script);
        (c, python_bin.to_path_buf())
    };
    if daemon {
        cmd.arg("--daemon");
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    (cmd, bin_path)
}

fn resolve_sidecar_bin(exec_dir: &Path, base_dir: &Path) -> Option<PathBuf> {
    if let Ok(custom) = env::var("KOFU_OFFICE_WORKER") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    #[cfg(target_os = "windows")]
    let bin_name = "kofu-office-worker.exe";
    #[cfg(not(target_os = "windows"))]
    let bin_name = "kofu-office-worker";

    let rels = [
        Path::new("office-worker").join(bin_name),
        Path::new("bin").join(bin_name),
        PathBuf::from(bin_name),
    ];
    for dir in [exec_dir, base_dir] {
        for rel in &rels {
            let candidate = dir.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn resolve_worker_script(exec_dir: &Path, base_dir: &Path) -> PathBuf {
    let rel = Path::new("backend").join("src").join("office_worker.py");
    for dir in [exec_dir, base_dir] {
        let candidate = dir.join(&rel);
        if candidate.is_file() {
            return candidate;
        }
    }
    base_dir.join(rel)
}
