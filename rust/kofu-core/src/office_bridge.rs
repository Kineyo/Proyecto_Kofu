//! Office document bridge for `.docx`, `.pptx`, and `.xlsx`.
//!
//! - `.xlsx` files are handled natively in Rust via [`crate::excel_engine`] (zero Python).
//! - `.docx` and `.pptx` generation, inspection, and snapshot saving are delegated to
//!   `backend/src/office_worker.py` using a warm persistent `--daemon` JSONL child process
//!   guarded by a `Mutex<Option<...>>`, with automatic fallback to one-shot invocation if
//!   the daemon child exits.

use std::env;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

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

#[derive(Debug)]
struct WarmWorker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl WarmWorker {
    fn spawn(python_bin: &Path, worker_script: &Path) -> Result<Self, OfficeBridgeError> {
        let mut cmd = Command::new(python_bin);
        cmd.arg(worker_script)
            .arg("--daemon")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|source| OfficeBridgeError::Spawn {
            python: python_bin.to_path_buf(),
            source,
        })?;

        let stdin = child.stdin.take().ok_or_else(|| OfficeBridgeError::Spawn {
            python: python_bin.to_path_buf(),
            source: std::io::Error::new(std::io::ErrorKind::BrokenPipe, "missing child stdin"),
        })?;
        let stdout = child.stdout.take().ok_or_else(|| OfficeBridgeError::Spawn {
            python: python_bin.to_path_buf(),
            source: std::io::Error::new(std::io::ErrorKind::BrokenPipe, "missing child stdout"),
        })?;

        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn send_jsonl(&mut self, json_line: &str) -> Result<String, std::io::Error> {
        self.stdin.write_all(json_line.as_bytes())?;
        self.stdin.write_all(b"\n")?;
        self.stdin.flush()?;

        let mut response_line = String::new();
        let bytes = self.stdout.read_line(&mut response_line)?;
        if bytes == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "office daemon closed stdout",
            ));
        }
        Ok(response_line)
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

/// Manages Python `office_worker.py` (`--daemon` JSONL with one-shot fallback)
/// and routes `.xlsx` operations natively to [`excel_engine`].
#[derive(Debug, Clone)]
pub struct OfficeBridge {
    pub python_bin: PathBuf,
    pub worker_script: PathBuf,
    daemon: Arc<Mutex<Option<WarmWorker>>>,
    use_daemon: bool,
}

impl OfficeBridge {
    pub fn new(python_bin: PathBuf, worker_script: PathBuf) -> Self {
        Self {
            python_bin,
            worker_script,
            daemon: Arc::new(Mutex::new(None)),
            use_daemon: true,
        }
    }

    /// Creates a bridge configured to always invoke `office_worker.py` in one-shot mode.
    pub fn new_oneshot(python_bin: PathBuf, worker_script: PathBuf) -> Self {
        Self {
            python_bin,
            worker_script,
            daemon: Arc::new(Mutex::new(None)),
            use_daemon: false,
        }
    }

    /// Resolves Python (`KOFU_PYTHON`, `exec_dir/env/...`, `base_dir/env/...`, or system `python3`/`python`)
    /// and `backend/src/office_worker.py` from [`KofuPaths`].
    pub fn from_paths(paths: &KofuPaths) -> Self {
        let python_bin = resolve_python_bin(&paths.exec_dir, &paths.base_dir);
        let worker_script = resolve_worker_script(&paths.exec_dir, &paths.base_dir);
        Self::new(python_bin, worker_script)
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

    fn call_worker_value(&self, request: &Value) -> Result<String, OfficeBridgeError> {
        if !self.worker_script.is_file() {
            return Err(OfficeBridgeError::WorkerNotFound(
                self.worker_script.clone(),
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
                if let Ok(worker) = WarmWorker::spawn(&self.python_bin, &self.worker_script) {
                    *guard = Some(worker);
                }
            }

            if let Some(worker) = guard.as_mut() {
                match worker.send_jsonl(&json_line) {
                    Ok(line) => return Ok(line.trim().to_string()),
                    Err(_) => {
                        // Daemon exited or broke pipe; clear and fall back to one-shot.
                        if let Some(dead) = guard.take() {
                            dead.shutdown();
                        }
                    }
                }
            }
        }

        self.run_oneshot_json(&json_line)
    }

    fn run_oneshot_json(&self, json_payload: &str) -> Result<String, OfficeBridgeError> {
        let mut cmd = Command::new(&self.python_bin);
        cmd.arg(&self.worker_script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|source| OfficeBridgeError::Spawn {
            python: self.python_bin.clone(),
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
                python: self.python_bin.clone(),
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
