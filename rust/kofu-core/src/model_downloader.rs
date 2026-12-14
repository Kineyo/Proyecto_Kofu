//! Embedded model catalog (`data/models_catalog.json`) and background GGUF / Ollama downloader.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thiserror::Error;

use crate::binary_store;
use crate::text::sanitize_filename;

/// Compressed KBIN v1 binary of the embedded Kofu model catalog.
pub const MODELS_CATALOG_KBIN: &[u8] = include_bytes!("../data/models_catalog.kbin");

const DEFAULT_HF_BASE_URL: &str = "https://huggingface.co";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubCategory {
    pub id: String,
    pub label: String,
    pub tab_id: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogModel {
    pub id: String,
    pub name: String,
    pub family: String,
    pub tab: String,
    pub badge: String,
    pub size_label: String,
    pub context_window: u32,
    pub recommended_for: Vec<String>,
    pub command: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gguf_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gguf_quant: Option<String>,
    pub description: String,
    pub selectable: bool,
    pub featured: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubResource {
    pub id: String,
    pub name: String,
    pub family: String,
    pub tab: String,
    pub badge: String,
    pub size_label: String,
    pub command: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gguf_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gguf_quant: Option<String>,
    pub link_label: String,
    pub description: String,
    pub selectable: bool,
    pub featured: bool,
    pub primary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubWorkflow {
    pub id: String,
    pub title: String,
    pub badge: String,
    pub description: String,
    pub doc_type: String,
    pub format: String,
    pub model: String,
    pub recommended_model: String,
    pub template: String,
    pub prompt: String,
    pub topic: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelsCatalog {
    pub categories: Vec<HubCategory>,
    pub models: Vec<CatalogModel>,
    pub resources: Vec<HubResource>,
    pub workflows: Vec<HubWorkflow>,
}

static PARSED_CATALOG: OnceLock<ModelsCatalog> = OnceLock::new();

/// Loads and caches the embedded [`ModelsCatalog`].
pub fn load_models_catalog() -> &'static ModelsCatalog {
    PARSED_CATALOG.get_or_init(|| {
        binary_store::decode_json_kbin(MODELS_CATALOG_KBIN)
            .expect("embedded models_catalog.kbin must be valid KBIN JSON")
    })
}

#[derive(Debug, Error)]
pub enum DownloadError {
    #[error("model_id cannot be empty")]
    EmptyModelId,
    #[error("no GGUF repository configured for model '{0}'")]
    NoGgufRepo(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    Queued,
    Downloading,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadStatus {
    pub model_id: String,
    pub provider: String,
    pub state: DownloadState,
    pub progress_pct: f32,
    pub downloaded_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

struct DownloadEntry {
    status: DownloadStatus,
    cancel_flag: Arc<AtomicBool>,
}

/// Manages asynchronous background model downloads (Hugging Face GGUF streaming + Ollama pull fallback).
#[derive(Clone)]
pub struct DownloadManager {
    entries: Arc<Mutex<HashMap<String, DownloadEntry>>>,
    hf_base_url: String,
}

impl Default for DownloadManager {
    fn default() -> Self {
        Self::new()
    }
}

impl DownloadManager {
    pub fn new() -> Self {
        Self {
            entries: Arc::new(Mutex::new(HashMap::new())),
            hf_base_url: DEFAULT_HF_BASE_URL.to_string(),
        }
    }

    /// Creates a manager with a custom Hugging Face base URL (useful for local mock servers in tests).
    pub fn with_hf_base_url(hf_base_url: impl Into<String>) -> Self {
        Self {
            entries: Arc::new(Mutex::new(HashMap::new())),
            hf_base_url: hf_base_url.into().trim_end_matches('/').to_string(),
        }
    }

    /// Starts an asynchronous download for `model_id` into `models_dir`.
    ///
    /// - `provider`: `"gguf"` / `"llama-server"` (HF GGUF only), `"ollama"` (Ollama `/api/pull`),
    ///   or `"auto"` (HF GGUF first, falling back to Ollama).
    /// - Invokes `on_complete(gguf_path)` when a `.gguf` file finishes downloading atomically.
    pub fn start_download<F>(
        &self,
        model_id: &str,
        provider: &str,
        models_dir: &Path,
        ollama_url: &str,
        on_complete: F,
    ) -> Result<DownloadStatus, DownloadError>
    where
        F: FnOnce(PathBuf) + Send + 'static,
    {
        let trimmed_id = model_id.trim();
        if trimmed_id.is_empty() {
            return Err(DownloadError::EmptyModelId);
        }

        let norm_provider = normalize_provider(provider);
        let gguf_target = resolve_gguf_target(trimmed_id);
        if norm_provider == "gguf" && gguf_target.is_none() {
            return Err(DownloadError::NoGgufRepo(trimmed_id.to_string()));
        }

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let initial_status = DownloadStatus {
            model_id: trimmed_id.to_string(),
            provider: norm_provider.to_string(),
            state: DownloadState::Queued,
            progress_pct: 0.0,
            downloaded_bytes: 0,
            total_bytes: None,
            filename: None,
            target_path: None,
            error: None,
        };

        {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.get(trimmed_id) {
                if matches!(
                    existing.status.state,
                    DownloadState::Queued | DownloadState::Downloading
                ) {
                    return Ok(existing.status.clone());
                }
            }
            guard.insert(
                trimmed_id.to_string(),
                DownloadEntry {
                    status: initial_status.clone(),
                    cancel_flag: Arc::clone(&cancel_flag),
                },
            );
        }

        let entries = Arc::clone(&self.entries);
        let model_id_owned = trimmed_id.to_string();
        let provider_owned = norm_provider.to_string();
        let models_dir_owned = models_dir.to_path_buf();
        let ollama_url_owned = ollama_url.trim().trim_end_matches('/').to_string();
        let hf_base = self.hf_base_url.clone();

        thread::spawn(move || {
            run_download_task(
                entries,
                cancel_flag,
                hf_base,
                model_id_owned,
                provider_owned,
                models_dir_owned,
                ollama_url_owned,
                gguf_target,
                Box::new(on_complete),
            );
        });

        Ok(initial_status)
    }

    pub fn get_status(&self, model_id: &str) -> Option<DownloadStatus> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(model_id.trim()).map(|e| e.status.clone())
    }

    pub fn list_statuses(&self) -> Vec<DownloadStatus> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<DownloadStatus> = guard.values().map(|e| e.status.clone()).collect();
        out.sort_by(|a, b| a.model_id.cmp(&b.model_id));
        out
    }

    pub fn cancel(&self, model_id: &str) -> bool {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(model_id.trim()) {
            entry.cancel_flag.store(true, Ordering::Release);
            if matches!(
                entry.status.state,
                DownloadState::Queued | DownloadState::Downloading
            ) {
                entry.status.state = DownloadState::Cancelled;
            }
            return true;
        }
        false
    }
}

fn normalize_provider(raw: &str) -> &'static str {
    let low = raw.trim().to_ascii_lowercase();
    match low.as_str() {
        "gguf" | "llama-server" | "llama.cpp" | "llamacpp" | "huggingface" | "hf" => "gguf",
        "ollama" => "ollama",
        _ => "auto",
    }
}

/// Resolves `(gguf_repo, gguf_quant)` from the embedded catalog or `hf.co/<owner>/<repo>[:quant]`.
pub fn resolve_gguf_target(model_id: &str) -> Option<(String, String)> {
    let trimmed = model_id.trim();
    let catalog = load_models_catalog();

    if let Some(m) = catalog.models.iter().find(|m| m.id == trimmed || m.name == trimmed) {
        if let Some(ref repo) = m.gguf_repo {
            let quant = m.gguf_quant.clone().unwrap_or_else(|| "Q4_K_M".to_string());
            return Some((repo.clone(), quant));
        }
    }
    if let Some(r) = catalog
        .resources
        .iter()
        .find(|r| r.id == trimmed || r.name == trimmed)
    {
        if let Some(ref repo) = r.gguf_repo {
            let quant = r.gguf_quant.clone().unwrap_or_else(|| "Q4_K_M".to_string());
            return Some((repo.clone(), quant));
        }
    }

    let stripped = trimmed.strip_prefix("hf.co/").unwrap_or(trimmed);
    if stripped.contains('/') {
        let (repo, quant) = match stripped.split_once(':') {
            Some((r, q)) if !q.trim().is_empty() => (r.trim(), q.trim()),
            _ => (stripped, "Q4_K_M"),
        };
        if !repo.is_empty() {
            return Some((repo.to_string(), quant.to_string()));
        }
    }

    None
}

fn is_sharded_gguf(path: &str) -> bool {
    let low = path.to_ascii_lowercase();
    low.contains("-of-") && low.ends_with(".gguf")
}

/// Selects the best `.gguf` file from a Hugging Face `/api/models/{repo}/tree/main` JSON array.
pub fn select_best_gguf_file(tree_json: &Value, preferred_quant: &str) -> Option<(String, Option<u64>)> {
    let entries = tree_json.as_array()?;
    let mut candidates: Vec<(String, Option<u64>)> = entries
        .iter()
        .filter_map(|item| {
            let typ = item.get("type").and_then(Value::as_str).unwrap_or("file");
            if typ != "file" {
                return None;
            }
            let path = item.get("path").and_then(Value::as_str)?;
            let low = path.to_ascii_lowercase();
            if !low.ends_with(".gguf") || low.contains("mmproj") {
                return None;
            }
            let size = item.get("size").and_then(Value::as_u64);
            Some((path.to_string(), size))
        })
        .collect();

    if candidates.is_empty() {
        return None;
    }

    let pref_low = preferred_quant.trim().to_ascii_lowercase();
    candidates.sort_by_key(|(path, _)| {
        let low = path.to_ascii_lowercase();
        let shard_penalty = if is_sharded_gguf(&low) { 100 } else { 0 };
        let quant_rank = if !pref_low.is_empty() && low.contains(&pref_low) {
            0
        } else if low.contains("q4_k_m") {
            1
        } else if low.contains("q4_k_s") {
            2
        } else if low.contains("q4_0") {
            3
        } else if low.contains("q5_k_m") {
            4
        } else if low.contains("q8_0") {
            5
        } else {
            10
        };
        (shard_penalty + quant_rank, path.len())
    });

    candidates.into_iter().next()
}

#[allow(clippy::too_many_arguments)]
fn run_download_task(
    entries: Arc<Mutex<HashMap<String, DownloadEntry>>>,
    cancel_flag: Arc<AtomicBool>,
    hf_base: String,
    model_id: String,
    provider: String,
    models_dir: PathBuf,
    ollama_url: String,
    gguf_target: Option<(String, String)>,
    on_complete: Box<dyn FnOnce(PathBuf) + Send>,
) {
    update_status(&entries, &model_id, |s| {
        s.state = DownloadState::Downloading;
    });

    if provider != "ollama" {
        if let Some((repo, quant)) = gguf_target {
            match download_gguf_from_hf(
                &entries,
                &cancel_flag,
                &hf_base,
                &model_id,
                &repo,
                &quant,
                &models_dir,
            ) {
                Ok(final_path) => {
                    update_status(&entries, &model_id, |s| {
                        s.provider = "gguf".to_string();
                        s.state = DownloadState::Completed;
                        s.progress_pct = 100.0;
                        s.target_path = Some(final_path.clone());
                        s.error = None;
                    });
                    on_complete(final_path);
                    return;
                }
                Err(err) => {
                    if cancel_flag.load(Ordering::Acquire) {
                        update_status(&entries, &model_id, |s| {
                            s.state = DownloadState::Cancelled;
                            s.error = Some("Download cancelled".to_string());
                        });
                        return;
                    }
                    if provider == "gguf" {
                        update_status(&entries, &model_id, |s| {
                            s.state = DownloadState::Failed;
                            s.error = Some(err);
                        });
                        return;
                    }
                    // For "auto", fall through to Ollama pull fallback.
                }
            }
        } else if provider == "gguf" {
            update_status(&entries, &model_id, |s| {
                s.state = DownloadState::Failed;
                s.error = Some(format!("No GGUF repository found for '{model_id}'"));
            });
            return;
        }
    }

    match pull_via_ollama(&entries, &cancel_flag, &model_id, &ollama_url) {
        Ok(()) => {
            update_status(&entries, &model_id, |s| {
                s.provider = "ollama".to_string();
                s.state = DownloadState::Completed;
                s.progress_pct = 100.0;
                s.error = None;
            });
        }
        Err(err) => {
            if cancel_flag.load(Ordering::Acquire) {
                update_status(&entries, &model_id, |s| {
                    s.state = DownloadState::Cancelled;
                    s.error = Some("Download cancelled".to_string());
                });
            } else {
                update_status(&entries, &model_id, |s| {
                    s.state = DownloadState::Failed;
                    s.error = Some(err);
                });
            }
        }
    }
}

fn download_gguf_from_hf(
    entries: &Arc<Mutex<HashMap<String, DownloadEntry>>>,
    cancel_flag: &AtomicBool,
    hf_base: &str,
    model_id: &str,
    repo: &str,
    quant: &str,
    models_dir: &Path,
) -> Result<PathBuf, String> {
    let api_agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .build();

    let tree_urls = [
        format!("{hf_base}/api/models/{repo}/tree/main?recursive=true"),
        format!("{hf_base}/api/models/{repo}/tree/main"),
    ];

    let mut tree_json: Option<Value> = None;
    let mut last_err = String::new();
    for url in &tree_urls {
        match api_agent.get(url).call() {
            Ok(resp) => match resp.into_json::<Value>() {
                Ok(val) => {
                    tree_json = Some(val);
                    break;
                }
                Err(e) => last_err = e.to_string(),
            },
            Err(e) => last_err = e.to_string(),
        }
    }

    let tree_val = tree_json.ok_or_else(|| format!("Hugging Face tree query failed: {last_err}"))?;
    let (file_path, expected_size) = select_best_gguf_file(&tree_val, quant)
        .ok_or_else(|| format!("No .gguf file found in repository '{repo}'"))?;

    let raw_name = Path::new(&file_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("model.gguf");
    let mut safe_name = sanitize_filename(raw_name);
    if !safe_name.to_ascii_lowercase().ends_with(".gguf") {
        safe_name.push_str(".gguf");
    }

    fs::create_dir_all(models_dir).map_err(|e| e.to_string())?;
    let final_path = models_dir.join(&safe_name);
    let part_path = models_dir.join(format!("{safe_name}.part"));

    update_status(entries, model_id, |s| {
        s.provider = "gguf".to_string();
        s.filename = Some(safe_name.clone());
        s.total_bytes = expected_size;
    });

    let download_url = format!("{hf_base}/{repo}/resolve/main/{file_path}?download=true");
    let dl_agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(120))
        .build();
    let resp = dl_agent
        .get(&download_url)
        .call()
        .map_err(|e| format!("Failed to download GGUF: {e}"))?;

    let content_len = resp
        .header("content-length")
        .and_then(|h| h.parse::<u64>().ok())
        .or(expected_size);
    if let Some(total) = content_len {
        update_status(entries, model_id, |s| {
            s.total_bytes = Some(total);
        });
    }

    let mut file = File::create(&part_path).map_err(|e| e.to_string())?;
    let mut reader = resp.into_reader();
    let mut buf = [0u8; 64 * 1024];
    let mut downloaded: u64 = 0;

    loop {
        if cancel_flag.load(Ordering::Acquire) {
            drop(file);
            let _ = fs::remove_file(&part_path);
            return Err("Download cancelled".to_string());
        }
        let n = reader.read(&mut buf).map_err(|e| {
            let _ = fs::remove_file(&part_path);
            e.to_string()
        })?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| {
            let _ = fs::remove_file(&part_path);
            e.to_string()
        })?;
        downloaded += n as u64;

        update_status(entries, model_id, |s| {
            s.downloaded_bytes = downloaded;
            if let Some(total) = s.total_bytes.filter(|&t| t > 0) {
                s.progress_pct = ((downloaded as f64 / total as f64) * 100.0).min(100.0) as f32;
            }
        });
    }

    file.flush().map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);

    fs::rename(&part_path, &final_path).map_err(|e| {
        let _ = fs::remove_file(&part_path);
        e.to_string()
    })?;

    Ok(final_path)
}

fn pull_via_ollama(
    entries: &Arc<Mutex<HashMap<String, DownloadEntry>>>,
    cancel_flag: &AtomicBool,
    model_id: &str,
    ollama_url: &str,
) -> Result<(), String> {
    if ollama_url.is_empty() {
        return Err("Ollama URL is empty".to_string());
    }

    update_status(entries, model_id, |s| {
        s.provider = "ollama".to_string();
    });

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(300))
        .build();
    let endpoint = format!("{ollama_url}/api/pull");
    let resp = agent
        .post(&endpoint)
        .send_json(json!({ "name": model_id, "stream": true }))
        .map_err(|e| format!("Ollama pull failed: {e}"))?;

    let reader = BufReader::new(resp.into_reader());
    for line_res in reader.lines() {
        if cancel_flag.load(Ordering::Acquire) {
            return Err("Download cancelled".to_string());
        }
        let line = line_res.map_err(|e| e.to_string())?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(err) = val.get("error").and_then(Value::as_str) {
            return Err(err.to_string());
        }
        let completed = val.get("completed").and_then(Value::as_u64);
        let total = val.get("total").and_then(Value::as_u64);
        update_status(entries, model_id, |s| {
            if let Some(c) = completed {
                s.downloaded_bytes = c;
            }
            if let Some(t) = total.filter(|&t| t > 0) {
                s.total_bytes = Some(t);
            }
            if let Some(t) = s.total_bytes.filter(|&t| t > 0) {
                s.progress_pct = ((s.downloaded_bytes as f64 / t as f64) * 100.0).min(100.0) as f32;
            }
        });
        if val.get("status").and_then(Value::as_str) == Some("success") {
            return Ok(());
        }
    }

    Ok(())
}

fn update_status<F: FnOnce(&mut DownloadStatus)>(
    entries: &Arc<Mutex<HashMap<String, DownloadEntry>>>,
    model_id: &str,
    f: F,
) {
    let mut guard = entries.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = guard.get_mut(model_id) {
        f(&mut entry.status);
    }
}
