//! HTTP client for Ollama (`/api/tags`, `/api/generate`) and `llama-server` (`/v1/models`, `/v1/chat/completions`).

use std::collections::HashSet;
use std::env;
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use thiserror::Error;

use crate::llama_server::LlamaRuntimeState;
use crate::text::extract_json;

pub const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
pub const DEFAULT_LLAMA_SERVER_URL: &str = "http://127.0.0.1:11435";
pub const NO_MODEL_ERROR_CODE: u16 = 418;
pub const NO_MODEL_ERROR_MESSAGE: &str = "Error 418; No se encontró ningún modelo local activo en llama.cpp ni en Ollama. Descarga un modelo GGUF desde Modelos & Hub (o coloca un .gguf en models/), o como alternativa ejecuta: ollama run qwen2.5:7b";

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

fn record_usage(prompt: &str, opts: &GenerateOptions, output: &str, started: Instant) {
    let sys_tokens = opts
        .system_prompt
        .as_deref()
        .map(crate::telemetry::estimate_tokens)
        .unwrap_or(0);
    crate::telemetry::record_turn(
        crate::telemetry::estimate_tokens(prompt) + sys_tokens,
        crate::telemetry::estimate_tokens(output),
        started.elapsed().as_millis() as u64,
    );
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
    pub disable_thinking: bool,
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
            disable_thinking: false,
        }
    }
}

#[derive(Default)]
struct ModelCache {
    models: Vec<String>,
    llama_models: HashSet<String>,
    active_provider: Option<&'static str>,
    last_check: Option<Instant>,
    last_failed: bool,
}

/// Thread-safe HTTP client for `llama-server` (priority 1) and Ollama (fallback).
pub struct LlmClient {
    config: LlmConfig,
    llama_state: Option<Arc<LlamaRuntimeState>>,
    cache: Mutex<ModelCache>,
    cache_ttl: Duration,
    neg_cache_ttl: Duration,
}

impl LlmClient {
    pub fn new(config: LlmConfig) -> Self {
        Self {
            config,
            llama_state: None,
            cache: Mutex::new(ModelCache::default()),
            cache_ttl: Duration::from_secs(15),
            neg_cache_ttl: Duration::from_millis(2500),
        }
    }

    pub fn with_llama_state(config: LlmConfig, llama_state: Arc<LlamaRuntimeState>) -> Self {
        Self {
            config,
            llama_state: Some(llama_state),
            cache: Mutex::new(ModelCache::default()),
            cache_ttl: Duration::from_secs(15),
            neg_cache_ttl: Duration::from_millis(2500),
        }
    }

    pub fn config(&self) -> &LlmConfig {
        &self.config
    }

    /// Returns the effective `llama-server` base URL from shared [`LlamaRuntimeState`] or config.
    pub fn llama_url(&self) -> String {
        if let Some(ref state) = self.llama_state {
            let url = state.get_base_url();
            if !url.trim().is_empty() {
                return normalize_base_url(&url, &self.config.llama_server_url);
            }
        }
        self.config.llama_server_url.clone()
    }

    /// Clears the cached model list and active provider so the next call probes live endpoints.
    pub fn invalidate_cache(&self) {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.models.clear();
        guard.llama_models.clear();
        guard.active_provider = None;
        guard.last_check = None;
        guard.last_failed = false;
    }

    /// Returns `"llama-server"`, `"ollama"`, or `None` depending on the active provider.
    pub fn active_provider(&self) -> Option<&'static str> {
        let needs_refresh = {
            let guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            match guard.last_check {
                None => true,
                Some(last) => {
                    let elapsed = last.elapsed();
                    if !guard.models.is_empty() {
                        elapsed >= self.cache_ttl
                    } else if guard.last_failed {
                        elapsed >= self.neg_cache_ttl
                    } else {
                        true
                    }
                }
            }
        };
        if needs_refresh {
            let _ = self.list_models(false);
        }
        let guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.active_provider
    }

    pub fn is_available(&self) -> bool {
        !self.list_models(false).is_empty()
    }

    /// Lists available models, prioritizing `llama-server` (`/v1/models`) first and falling back to Ollama (`/api/tags`).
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

        let effective_llama_url = self.llama_url();
        if let Ok(resp) = agent
            .get(&format!("{effective_llama_url}/v1/models"))
            .call()
        {
            if let Ok(json_val) = resp.into_json::<Value>() {
                let models = parse_llama_models(&json_val);
                if !models.is_empty() {
                    let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                    guard.llama_models = models.iter().cloned().collect();
                    guard.active_provider = Some("llama-server");
                    guard.models = models.clone();
                    guard.last_check = Some(Instant::now());
                    guard.last_failed = false;
                    return models;
                }
            }
        }

        if let Ok(resp) = agent
            .get(&format!("{}/api/tags", self.config.ollama_url))
            .call()
        {
            if let Ok(json_val) = resp.into_json::<Value>() {
                let models = parse_ollama_tags(&json_val);
                if !models.is_empty() {
                    let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                    guard.llama_models.clear();
                    guard.active_provider = Some("ollama");
                    guard.models = models.clone();
                    guard.last_check = Some(Instant::now());
                    guard.last_failed = false;
                    return models;
                }
            }
        }

        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.llama_models.clear();
        guard.active_provider = None;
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
        let started = Instant::now();
        let result = if self.should_use_llama(&model) {
            self.generate_llama_server(prompt, &model, opts, None, None::<fn(&str)>)
        } else {
            self.generate_ollama(prompt, &model, opts, None, None::<fn(&str)>)
        };
        if let Ok(ref text) = result {
            record_usage(prompt, opts, text, started);
        }
        result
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
        let started = Instant::now();
        let result = if self.should_use_llama(&model) {
            self.generate_llama_server(prompt, &model, opts, cancel, Some(on_chunk))
        } else {
            self.generate_ollama(prompt, &model, opts, cancel, Some(on_chunk))
        };
        if let Ok(ref text) = result {
            record_usage(prompt, opts, text, started);
        }
        result
    }

    /// Generates a JSON response, extracts balanced JSON, and parses it into [`serde_json::Value`],
    /// performing up to 2 repair retries at temperature `0.1` if parsing fails.
    pub fn generate_json(&self, prompt: &str, opts: &GenerateOptions) -> Result<Value, LlmError> {
        let mut json_opts = opts.clone();
        json_opts.json_mode = true;
        let mut raw = self.generate(prompt, &json_opts)?;
        let mut extracted = extract_json(&raw);
        let mut last_err = match serde_json::from_str::<Value>(&extracted) {
            Ok(val) => return Ok(val),
            Err(e) => e,
        };

        for _attempt in 0..2 {
            let mut repair_opts = json_opts.clone();
            repair_opts.temperature = 0.1;
            let snippet: String = raw.chars().take(6000).collect();
            let repair_prompt = format!(
                "El siguiente texto no es JSON válido (error: {last_err}). \
                 Devuelve ÚNICAMENTE un objeto o arreglo JSON válido sin markdown ni explicaciones.\n\n\
                 Salida previa:\n{snippet}"
            );
            raw = self.generate(&repair_prompt, &repair_opts)?;
            extracted = extract_json(&raw);
            match serde_json::from_str::<Value>(&extracted) {
                Ok(val) => return Ok(val),
                Err(e) => last_err = e,
            }
        }

        Err(LlmError::UnexpectedResponse {
            provider: "llm",
            message: format!("invalid JSON output: {last_err}"),
        })
    }

    /// Generates embedding vectors for `texts`, trying `llama-server` (`/v1/embeddings`)
    /// first and falling back to Ollama (`/api/embed`). Returns `None` if unavailable or unsupported.
    pub fn embed(&self, texts: &[&str]) -> Option<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Some(Vec::new());
        }

        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(1))
            .timeout_read(Duration::from_secs(8))
            .build();

        // 1. Try llama-server /v1/embeddings
        let llama_endpoint = format!("{}/v1/embeddings", self.llama_url());
        if let Ok(resp) = agent
            .post(&llama_endpoint)
            .send_json(json!({ "input": texts }))
        {
            if let Ok(val) = resp.into_json::<Value>() {
                if let Some(vecs) = parse_openai_embeddings(&val, texts.len()) {
                    return Some(vecs);
                }
            }
        }

        // 2. Fallback to Ollama /api/embed only when a dedicated embedding model is present.
        let tags_endpoint = format!("{}/api/tags", self.config.ollama_url);
        let ollama_model = match agent.get(&tags_endpoint).call() {
            Ok(resp) => {
                let tags = resp
                    .into_json::<Value>()
                    .ok()
                    .map(|v| parse_ollama_tags(&v))
                    .unwrap_or_default();
                pick_ollama_embed_model(&tags)?
            }
            Err(ureq::Error::Transport(_)) | Err(ureq::Error::Status(_, _)) => return None,
        };

        let ollama_endpoint = format!("{}/api/embed", self.config.ollama_url);
        if let Ok(resp) = agent
            .post(&ollama_endpoint)
            .send_json(json!({ "model": ollama_model, "input": texts }))
        {
            if let Ok(val) = resp.into_json::<Value>() {
                if let Some(vecs) = parse_ollama_embeddings(&val, texts.len()) {
                    return Some(vecs);
                }
            }
        }

        None
    }

    fn should_use_llama(&self, model: &str) -> bool {
        let guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.active_provider == Some("llama-server") || guard.llama_models.contains(model)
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
        } else if opts.disable_thinking {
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
            "cache_prompt": true,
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
                "json_schema": {
                    "name": "kofu_response",
                    "strict": true,
                    "schema": schema
                },
            });
            payload["chat_template_kwargs"] = json!({ "enable_thinking": false });
        } else if opts.json_mode {
            payload["response_format"] = json!({ "type": "json_object" });
            payload["chat_template_kwargs"] = json!({ "enable_thinking": false });
        } else if opts.disable_thinking {
            payload["chat_template_kwargs"] = json!({ "enable_thinking": false });
        }

        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(2))
            .timeout_read(self.config.timeout_generate)
            .build();
        let endpoint = format!("{}/v1/chat/completions", self.llama_url());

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
                    .or_else(|| data.pointer("/choices/0/message/content"))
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

fn parse_embedding_vec(val: &Value) -> Option<Vec<f32>> {
    let arr = val.as_array()?;
    if arr.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let f = item.as_f64()? as f32;
        if !f.is_finite() {
            return None;
        }
        out.push(f);
    }
    Some(out)
}

fn parse_openai_embeddings(val: &Value, expected_len: usize) -> Option<Vec<Vec<f32>>> {
    let data = val.get("data")?.as_array()?;
    if data.len() != expected_len {
        return None;
    }
    let mut indexed: Vec<(usize, Vec<f32>)> = Vec::with_capacity(data.len());
    for (fallback_idx, item) in data.iter().enumerate() {
        let idx = item
            .get("index")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(fallback_idx);
        let vec = parse_embedding_vec(item.get("embedding")?)?;
        indexed.push((idx, vec));
    }
    indexed.sort_by_key(|(idx, _)| *idx);
    Some(indexed.into_iter().map(|(_, v)| v).collect())
}

fn parse_ollama_embeddings(val: &Value, expected_len: usize) -> Option<Vec<Vec<f32>>> {
    let arr = val.get("embeddings")?.as_array()?;
    if arr.len() != expected_len {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(parse_embedding_vec(item)?);
    }
    Some(out)
}

fn pick_ollama_embed_model(tags: &[String]) -> Option<String> {
    const EMBED_HINTS: &[&str] = &["nomic-embed", "mxbai-embed", "all-minilm", "bge-", "embed"];
    for hint in EMBED_HINTS {
        if let Some(found) = tags.iter().find(|t| t.to_lowercase().contains(hint)) {
            return Some(found.clone());
        }
    }
    None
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

    #[test]
    fn test_pick_ollama_embed_model_only_matches_dedicated_models() {
        assert_eq!(
            pick_ollama_embed_model(&[
                "hf.co/shebxyd/Kaze-4.7B:Q4_K_M".into(),
                "qwen3.5:4b".into(),
            ]),
            None
        );
        assert_eq!(pick_ollama_embed_model(&[]), None);
        assert_eq!(
            pick_ollama_embed_model(&[
                "qwen3.5:4b".into(),
                "nomic-embed-text:latest".into(),
            ]),
            Some("nomic-embed-text:latest".into())
        );
        assert_eq!(
            pick_ollama_embed_model(&["bge-m3:latest".into()]),
            Some("bge-m3:latest".into())
        );
    }
}
