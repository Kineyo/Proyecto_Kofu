//! `llama-server` child process lifecycle manager (auto-start when `models/*.gguf` exists).

use std::env;
use std::fs;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use thiserror::Error;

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
            ctx_size: 4096,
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
    set_active_env: bool,
}

impl LlamaServerManager {
    pub fn new(config: LlamaServerConfig) -> Self {
        Self {
            config,
            child: None,
            set_active_env: false,
        }
    }

    /// Resolves the `llama-server` binary path (`bin/llama-server[.exe]`).
    pub fn resolve_binary(&self) -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        let bin_name = "llama-server.exe";
        #[cfg(not(target_os = "windows"))]
        let bin_name = "llama-server";

        let candidate = self.config.bin_dir.join(bin_name);
        candidate.is_file().then_some(candidate)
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
        find_first_gguf(&self.config.models_dir)
    }

    /// Starts `llama-server` if the binary and a `.gguf` model exist and the port is not already in use.
    /// Returns `Ok(true)` if a new process was spawned, `Ok(false)` if skipped/already running.
    pub fn start(&mut self) -> Result<bool, LlamaServerError> {
        if self.is_running() {
            return Ok(false);
        }

        let Some(llama_bin) = self.resolve_binary() else {
            return Ok(false);
        };
        let Some(gguf_model) = self.resolve_model() else {
            return Ok(false);
        };

        if is_port_open(&self.config.host, self.config.port) {
            return Ok(false);
        }

        let mut cmd = Command::new(&llama_bin);
        cmd.arg("-m")
            .arg(&gguf_model)
            .arg("--host")
            .arg(&self.config.host)
            .arg("--port")
            .arg(self.config.port.to_string())
            .arg("-c")
            .arg(self.config.ctx_size.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = cmd.spawn().map_err(|source| LlamaServerError::Spawn {
            path: llama_bin,
            source,
        })?;

        self.child = Some(child);
        env::set_var("KOFU_LLAMA_SERVER_ACTIVE", "1");
        env::set_var("LLAMA_SERVER_URL", self.config.base_url());
        self.set_active_env = true;
        Ok(true)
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
        if self.set_active_env {
            env::remove_var("KOFU_LLAMA_SERVER_ACTIVE");
            self.set_active_env = false;
        }
    }
}

impl Drop for LlamaServerManager {
    fn drop(&mut self) {
        self.stop();
    }
}

fn find_first_gguf(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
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
    ggufs.into_iter().next()
}

fn is_port_open(host: &str, port: u16) -> bool {
    let Ok(addr) = format!("{host}:{port}").parse::<SocketAddr>() else {
        return false;
    };
    TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok()
}
