//! HTTP client for Ollama (`/api/tags`, `/api/generate`) and `llama-server` (`/v1/models`, `/v1/chat/completions`).

use std::collections::HashSet;
use std::env;
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use thiserror::Error;

use crate::text::extract_json;

pub const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
pub const DEFAULT_LLAMA_SERVER_URL: &str = "http://127.0.0.1:11435";
pub const NO_MODEL_ERROR_CODE: u16 = 418;
pub const NO_MODEL_ERROR_MESSAGE: &str =
    "Error 418; No se encontró ningún modelo en Ollama. Ejecuta: ollama run qwen2.5:7b";

const DEFAULT_MODEL_PRIORITY: &[&str] = &[
    "qwen2.5:7b",
    "qwen2.5:3b",
    "qwen2.5:latest",
    "qwen2.5:14b",
    "qwen2.5-coder:7b",
    "qwen2.5-coder:1.5b",
    "qwen2.5:1.5b",
    "qwen2.5:0.5b",
    "llama3.2:latest",
    "mistral:latest",
    "qwen3.5:4b",
    "qwen3:8b",
    "qwen3:4b",
    "qwen3:1.7b",
    "gemma3:4b",
    "deepseek-r1:7b",
    "phi4-mini:latest",
];

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("{NO_MODEL_ERROR_MESSAGE}")]
    NoModelAvailable,
    #[error("generation cancelled by user")]
    Cancelled,
    #[error("{provider} returned HTTP {status}{detail}")]
    HttpStatus {
        provider: &'static str,
        status: u16,
        detail: String,
    },
    #[error("{provider} connection error: {message}")]
    Connection {
        provider: &'static str,
        message: String,
    },
    #[error("unexpected response from {provider}: {message}")]
    UnexpectedResponse {
        provider: &'static str,
        message: String,
    },
}

/// Normalizes a base URL (`http://` prefix, no trailing `/`, `0.0.0.0` -> `127.0.0.1`).
pub fn normalize_base_url(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    let mut url = if trimmed.is_empty() {
        fallback.trim().to_string()
    } else {
        trimmed.to_string()
    };
    while url.ends_with('/') {
        url.pop();
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        url = format!("http://{url}");
    }
    url.replace("://0.0.0.0", "://127.0.0.1")
}

/// Configuration for [`LlmClient`].
#[derive(Debug, Clone)]
pub struct LlmConfig {
    pub ollama_url: String,
    pub llama_server_url: String,
    pub keep_alive: String,
    pub timeout_check: Duration,
    pub timeout_generate: Duration,
    pub preferred_models: Vec<String>,
}

impl Default for LlmConfig {
    fn default() -> Self {
        let ollama_raw = env::var("OLLAMA_HOST")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| env::var("OLLAMA_BASE_URL").ok().filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| DEFAULT_OLLAMA_URL.to_string());

        let llama_raw = env::var("LLAMA_SERVER_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_LLAMA_SERVER_URL.to_string());

        let keep_alive = env::var("OLLAMA_KEEP_ALIVE")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "10m".to_string());

        let mut preferred = Vec::new();
        for key in ["OLLAMA_MODEL_PRIMARY", "OLLAMA_MODEL", "OLLAMA_MODEL_FALLBACK"] {
            if let Ok(val) = env::var(key) {
                let v = val.trim().to_string();
                if !v.is_empty() && !preferred.contains(&v) {
                    preferred.push(v);
                }
            }
        }
        for &m in DEFAULT_MODEL_PRIORITY {
            if !preferred.iter().any(|p| p == m) {
                preferred.push(m.to_string());
            }
        }

        Self {
            ollama_url: normalize_base_url(&ollama_raw, DEFAULT_OLLAMA_URL),
            llama_server_url: normalize_base_url(&llama_raw, DEFAULT_LLAMA_SERVER_URL),
            keep_alive,
            timeout_check: Duration::from_secs(2),
            timeout_generate: Duration::from_secs(300),
            preferred_models: preferred,
        }
    }
}

/// Parameters for text or JSON generation.
#[derive(Debug, Clone)]
pub struct GenerateOptions {
    pub model: Option<String>,
    pub system_prompt: Option<String>,
    pub temperature: f64,
    pub num_predict: u32,
    pub num_ctx: Option<u32>,
    pub top_p: Option<f64>,
    pub top_k: Option<u32>,
    pub repeat_penalty: Option<f64>,
    pub json_schema: Option<Value>,
    pub json_mode: bool,
}

impl Default for GenerateOptions {
    fn default() -> Self {
        Self {
            model: None,
            system_prompt: None,
            temperature: 0.7,
            num_predict: 2048,
            num_ctx: None,
            top_p: None,
            top_k: None,
            repeat_penalty: None,
            json_schema: None,
            json_mode: false,
        }
    }
}

#[derive(Default)]
struct ModelCache {
    models: Vec<String>,
    llama_models: HashSet<String>,
    last_check: Option<Instant>,
    last_failed: bool,
}

/// Thread-safe HTTP client for Ollama and `llama-server`.
pub struct LlmClient {
    config: LlmConfig,
    cache: Mutex<ModelCache>,
    cache_ttl: Duration,
    neg_cache_ttl: Duration,
}

impl LlmClient {
    pub fn new(config: LlmConfig) -> Self {
        Self {
            config,
            cache: Mutex::new(ModelCache::default()),
            cache_ttl: Duration::from_secs(15),
            neg_cache_ttl: Duration::from_millis(2500),
        }
    }

    pub fn config(&self) -> &LlmConfig {
        &self.config
    }

    pub fn is_available(&self) -> bool {
        !self.list_models(false).is_empty()
    }

    /// Lists available models from Ollama, or `llama-server` when `KOFU_LLAMA_SERVER_ACTIVE=1`.
    pub fn list_models(&self, force: bool) -> Vec<String> {
        if !force {
            let guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(last) = guard.last_check {
                let elapsed = last.elapsed();
                if !guard.models.is_empty() && elapsed < self.cache_ttl {
                    return guard.models.clone();
                }
                if guard.models.is_empty() && guard.last_failed && elapsed < self.neg_cache_ttl {
                    return Vec::new();
                }
            }
        }

        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(1))
            .timeout_read(self.config.timeout_check)
            .build();

        if let Ok(resp) = agent
            .get(&format!("{}/api/tags", self.config.ollama_url))
            .call()
        {
            if let Ok(json_val) = resp.into_json::<Value>() {
                let models = parse_ollama_tags(&json_val);
                if !models.is_empty() {
                    let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                    guard.llama_models.clear();
                    guard.models = models.clone();
                    guard.last_check = Some(Instant::now());
                    guard.last_failed = false;
                    return models;
                }
            }
        }

        if env::var("KOFU_LLAMA_SERVER_ACTIVE").as_deref() == Ok("1") {
            if let Ok(resp) = agent
                .get(&format!("{}/v1/models", self.config.llama_server_url))
                .call()
            {
                if let Ok(json_val) = resp.into_json::<Value>() {
                    let models = parse_llama_models(&json_val);
                    if !models.is_empty() {
                        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                        guard.llama_models = models.iter().cloned().collect();
                        guard.models = models.clone();
                        guard.last_check = Some(Instant::now());
                        guard.last_failed = false;
                        return models;
                    }
                }
            }
        }

        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.llama_models.clear();
        guard.models.clear();
        guard.last_check = Some(Instant::now());
        guard.last_failed = true;
        Vec::new()
    }

    /// Resolves a requested model name against available models using Kofu's priority rules.
    pub fn resolve_model(&self, requested: Option<&str>) -> Result<String, LlmError> {
        let available = self.list_models(false);
        resolve_model_from_list(&available, &self.config.preferred_models, requested)
    }

    /// Generates a complete response (non-streaming).
    pub fn generate(&self, prompt: &str, opts: &GenerateOptions) -> Result<String, LlmError> {
        let model = self.resolve_model(opts.model.as_deref())?;
        if self.should_use_llama(&model) {
            self.generate_llama_server(prompt, &model, opts, None, None::<fn(&str)>)
        } else {
            self.generate_ollama(prompt, &model, opts, None, None::<fn(&str)>)
        }
    }

    /// Generates a streaming response, invoking `on_chunk` for each token piece.
    pub fn generate_stream<F: FnMut(&str)>(
        &self,
        prompt: &str,
        opts: &GenerateOptions,
        cancel: Option<&AtomicBool>,
        on_chunk: F,
    ) -> Result<String, LlmError> {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(LlmError::Cancelled);
        }
        let model = self.resolve_model(opts.model.as_deref())?;
        if self.should_use_llama(&model) {
            self.generate_llama_server(prompt, &model, opts, cancel, Some(on_chunk))
        } else {
            self.generate_ollama(prompt, &model, opts, cancel, Some(on_chunk))
        }
    }

    /// Generates a JSON response, extracts balanced JSON, and parses it into [`serde_json::Value`].
    pub fn generate_json(&self, prompt: &str, opts: &GenerateOptions) -> Result<Value, LlmError> {
        let mut json_opts = opts.clone();
        json_opts.json_mode = true;
        let raw = self.generate(prompt, &json_opts)?;
        let extracted = extract_json(&raw);
        serde_json::from_str(&extracted).map_err(|e| LlmError::UnexpectedResponse {
            provider: "llm",
            message: format!("invalid JSON output: {e}"),
        })
    }

    fn should_use_llama(&self, model: &str) -> bool {
        if env::var("KOFU_LLAMA_SERVER_ACTIVE").as_deref() != Ok("1") {
            return false;
        }
        let guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.llama_models.contains(model)
    }

    fn generate_ollama<F: FnMut(&str)>(
        &self,
        prompt: &str,
        model: &str,
        opts: &GenerateOptions,
        cancel: Option<&AtomicBool>,
        mut on_chunk: Option<F>,
    ) -> Result<String, LlmError> {
        let stream = on_chunk.is_some();
        let mut options = json!({
            "temperature": opts.temperature,
            "num_predict": opts.num_predict,
        });
        if let Some(v) = opts.num_ctx {
            options["num_ctx"] = json!(v);
        }
        if let Some(v) = opts.top_p {
            options["top_p"] = json!(v);
        }
        if let Some(v) = opts.top_k {
            options["top_k"] = json!(v);
        }
        if let Some(v) = opts.repeat_penalty {
            options["repeat_penalty"] = json!(v);
        }

        let mut payload = json!({
            "model": model,
            "prompt": prompt,
            "stream": stream,
            "keep_alive": self.config.keep_alive,
            "options": options,
        });
        if let Some(ref sys) = opts.system_prompt {
            if !sys.is_empty() {
                payload["system"] = json!(sys);
            }
        }
        if let Some(ref schema) = opts.json_schema {
            payload["format"] = schema.clone();
            payload["think"] = json!(false);
        } else if opts.json_mode {
            payload["format"] = json!("json");
            payload["think"] = json!(false);
        }

        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(2))
            .timeout_read(self.config.timeout_generate)
            .build();
        let endpoint = format!("{}/api/generate", self.config.ollama_url);

        let resp = agent
            .post(&endpoint)
            .send_json(payload)
            .map_err(|e| map_ureq_error("Ollama", e))?;

        if stream {
            let reader = BufReader::new(resp.into_reader());
            let mut full = String::new();
            for line_res in reader.lines() {
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    return Err(LlmError::Cancelled);
                }
                let Ok(line) = line_res else { break };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(data) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if let Some(err) = data.get("error").and_then(Value::as_str) {
                    return Err(LlmError::UnexpectedResponse {
                        provider: "Ollama",
                        message: err.to_string(),
                    });
                }
                if let Some(piece) = data.get("response").and_then(Value::as_str) {
                    if !piece.is_empty() {
                        full.push_str(piece);
                        if let Some(cb) = on_chunk.as_mut() {
                            cb(piece);
                        }
                    }
                }
                if data.get("done").and_then(Value::as_bool) == Some(true) {
                    break;
                }
            }
            return Ok(full.trim().to_string());
        }

        let data: Value = resp
            .into_json()
            .map_err(|e| LlmError::UnexpectedResponse {
                provider: "Ollama",
                message: e.to_string(),
            })?;
        if let Some(err) = data.get("error").and_then(Value::as_str) {
            return Err(LlmError::UnexpectedResponse {
                provider: "Ollama",
                message: err.to_string(),
            });
        }
        Ok(data
            .get("response")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string())
    }

    fn generate_llama_server<F: FnMut(&str)>(
        &self,
        prompt: &str,
        model: &str,
        opts: &GenerateOptions,
        cancel: Option<&AtomicBool>,
        mut on_chunk: Option<F>,
    ) -> Result<String, LlmError> {
        let stream = on_chunk.is_some();
        let mut messages = Vec::new();
        if let Some(ref sys) = opts.system_prompt {
            if !sys.is_empty() {
                messages.push(json!({ "role": "system", "content": sys }));
            }
        }
        messages.push(json!({ "role": "user", "content": prompt }));

        let mut payload = json!({
            "model": model,
            "messages": messages,
            "temperature": opts.temperature,
            "max_tokens": opts.num_predict,
            "stream": stream,
        });
        if let Some(v) = opts.top_p {
            payload["top_p"] = json!(v);
        }
        if let Some(v) = opts.top_k {
            payload["top_k"] = json!(v);
        }
        if let Some(v) = opts.repeat_penalty {
            payload["repeat_penalty"] = json!(v);
        }
        if let Some(ref schema) = opts.json_schema {
            payload["response_format"] = json!({
                "type": "json_schema",
                "json_schema": { "name": "kofu_response", "schema": schema },
            });
        } else if opts.json_mode {
            payload["response_format"] = json!({ "type": "json_object" });
        }

        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(2))
            .timeout_read(self.config.timeout_generate)
            .build();
        let endpoint = format!("{}/v1/chat/completions", self.config.llama_server_url);

        let resp = agent
            .post(&endpoint)
            .send_json(payload)
            .map_err(|e| map_ureq_error("llama-server", e))?;

        if stream {
            let reader = BufReader::new(resp.into_reader());
            let mut full = String::new();
            for line_res in reader.lines() {
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    return Err(LlmError::Cancelled);
                }
                let Ok(line) = line_res else { break };
                let mut trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with(':') {
                    continue;
                }
                if let Some(rest) = trimmed.strip_prefix("data:") {
                    trimmed = rest.trim();
                }
                if trimmed == "[DONE]" {
                    break;
                }
                let Ok(data) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if let Some(err) = data.get("error") {
                    if !err.is_null() {
                        return Err(LlmError::UnexpectedResponse {
                            provider: "llama-server",
                            message: err.to_string(),
                        });
                    }
                }
                if let Some(piece) = data
                    .pointer("/choices/0/delta/content")
                    .and_then(Value::as_str)
                {
                    if !piece.is_empty() {
                        full.push_str(piece);
                        if let Some(cb) = on_chunk.as_mut() {
                            cb(piece);
                        }
                    }
                }
            }
            return Ok(full.trim().to_string());
        }

        let data: Value = resp
            .into_json()
            .map_err(|e| LlmError::UnexpectedResponse {
                provider: "llama-server",
                message: e.to_string(),
            })?;
        if let Some(err) = data.get("error") {
            if !err.is_null() {
                return Err(LlmError::UnexpectedResponse {
                    provider: "llama-server",
                    message: err.to_string(),
                });
            }
        }
        Ok(data
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string())
    }
}

fn map_ureq_error(provider: &'static str, err: ureq::Error) -> LlmError {
    match err {
        ureq::Error::Status(status, resp) => {
            let detail = resp
                .into_string()
                .ok()
                .map(|s| format!(": {s}"))
                .unwrap_or_default();
            LlmError::HttpStatus {
                provider,
                status,
                detail,
            }
        }
        ureq::Error::Transport(t) => LlmError::Connection {
            provider,
            message: t.to_string(),
        },
    }
}

pub(crate) fn parse_ollama_tags(val: &Value) -> Vec<String> {
    val.get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("name").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn parse_llama_models(val: &Value) -> Vec<String> {
    val.get("data")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("id").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn resolve_model_from_list(
    available: &[String],
    preferred: &[String],
    requested: Option<&str>,
) -> Result<String, LlmError> {
    if available.is_empty() {
        return Err(LlmError::NoModelAvailable);
    }

    let req = requested.unwrap_or("").trim();
    if !req.is_empty() {
        if let Some(m) = available.iter().find(|m| m.as_str() == req) {
            return Ok(m.clone());
        }
        let req_low = req.to_lowercase();
        if let Some(m) = available.iter().find(|m| m.to_lowercase() == req_low) {
            return Ok(m.clone());
        }
        if !req_low.contains(':') {
            let latest = format!("{req_low}:latest");
            if let Some(m) = available.iter().find(|m| m.to_lowercase() == latest) {
                return Ok(m.clone());
            }
        }
        let req_base = req_low.split(':').next().unwrap_or("");
        if let Some(m) = available
            .iter()
            .find(|m| m.to_lowercase().split(':').next() == Some(req_base))
        {
            return Ok(m.clone());
        }
        if let Some(m) = available.iter().find(|m| m.to_lowercase().contains(&req_low)) {
            return Ok(m.clone());
        }
    }

    for cand in preferred {
        let cand_low = cand.to_lowercase();
        if let Some(m) = available.iter().find(|m| m.to_lowercase() == cand_low) {
            return Ok(m.clone());
        }
    }
    for cand in preferred {
        let cand_base = cand.to_lowercase();
        let cand_base = cand_base.split(':').next().unwrap_or("");
        if let Some(m) = available
            .iter()
            .find(|m| m.to_lowercase().split(':').next() == Some(cand_base))
        {
            return Ok(m.clone());
        }
    }

    Ok(available[0].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_base_url() {
        assert_eq!(
            normalize_base_url("0.0.0.0:11434/", DEFAULT_OLLAMA_URL),
            "http://127.0.0.1:11434"
        );
        assert_eq!(
            normalize_base_url("https://llm.local:8443///", DEFAULT_OLLAMA_URL),
            "https://llm.local:8443"
        );
        assert_eq!(
            normalize_base_url("   ", DEFAULT_OLLAMA_URL),
            DEFAULT_OLLAMA_URL
        );
    }

    #[test]
    fn test_parse_models_payloads() {
        let ollama = json!({
            "models": [
                {"name": "qwen2.5:7b"},
                {"name": ""},
                {"name": "llama3.2:latest"}
            ]
        });
        assert_eq!(
            parse_ollama_tags(&ollama),
            vec!["qwen2.5:7b".to_string(), "llama3.2:latest".to_string()]
        );

        let llama = json!({
            "data": [
                {"id": "kofu-edge.gguf"},
                {"id": ""}
            ]
        });
        assert_eq!(
            parse_llama_models(&llama),
            vec!["kofu-edge.gguf".to_string()]
        );
    }

    #[test]
    fn test_resolve_model_priority() {
        let avail = vec![
            "llama3.2:3b".to_string(),
            "qwen2.5:3b".to_string(),
            "qwen2.5:latest".to_string(),
        ];
        let pref = vec!["qwen2.5:7b".to_string(), "qwen2.5:3b".to_string()];

        assert_eq!(
            resolve_model_from_list(&avail, &pref, Some("QWEN2.5:3B")).unwrap(),
            "qwen2.5:3b"
        );
        assert_eq!(
            resolve_model_from_list(&avail, &pref, Some("qwen2.5")).unwrap(),
            "qwen2.5:latest"
        );
        assert_eq!(
            resolve_model_from_list(&avail, &pref, None).unwrap(),
            "qwen2.5:3b"
        );
        assert!(matches!(
            resolve_model_from_list(&[], &pref, None),
            Err(LlmError::NoModelAvailable)
        ));
    }
}
