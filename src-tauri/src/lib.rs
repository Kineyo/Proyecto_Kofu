mod http_bridge;

use std::env;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use kofu_core::{
    clean_text, extract_json, load_dotenv_for_paths, prepend_library_paths, sanitize_filename,
    strip_think_tags, write_xlsx, GenerateOptions, KofuPaths, LlamaServerConfig,
    LlamaServerManager, LlmClient, LlmConfig, OfficeBridge, OfficeFormat, OfficeRequest,
    OfficeResponse, OfficeSnapshot, XlsxSnapshot,
};
use serde::Serialize;
use serde_json::Value;
use tauri::{Manager, State};

use crate::http_bridge::BridgeContext;

pub struct AppState {
    pub paths: KofuPaths,
    pub llm: Arc<LlmClient>,
    pub office: Arc<OfficeBridge>,
    pub llama_server: Arc<Mutex<LlamaServerManager>>,
    pub api_port: u16,
}

#[derive(Serialize)]
pub struct HealthStatus {
    pub status: &'static str,
    pub engine: &'static str,
    pub ollama_available: bool,
    pub llama_server_running: bool,
    pub models: Vec<String>,
}

#[derive(Serialize)]
pub struct PathsInfo {
    pub base_dir: String,
    pub exec_dir: String,
    pub data_dir: String,
    pub web_dir: String,
    pub output_dir: String,
    pub models_dir: String,
}

#[derive(Serialize)]
pub struct PatchOfficeResult {
    pub ok: bool,
    pub snapshot: OfficeSnapshot,
    pub response: OfficeResponse,
}

#[tauri::command]
fn health(state: State<'_, AppState>) -> HealthStatus {
    let llama_running = state
        .llama_server
        .lock()
        .map(|mut m| m.is_running())
        .unwrap_or(false);
    HealthStatus {
        status: "ok",
        engine: "kofu-tauri-rust",
        ollama_available: state.llm.is_available(),
        llama_server_running: llama_running,
        models: state.llm.list_models(false),
    }
}

#[tauri::command]
fn list_models(state: State<'_, AppState>, force: Option<bool>) -> Vec<String> {
    state.llm.list_models(force.unwrap_or(false))
}

#[tauri::command]
fn chat(
    state: State<'_, AppState>,
    prompt: String,
    model: Option<String>,
    system_prompt: Option<String>,
    temperature: Option<f64>,
) -> Result<String, String> {
    let mut opts = GenerateOptions::default();
    opts.model = model;
    opts.system_prompt = system_prompt;
    if let Some(t) = temperature {
        opts.temperature = t;
    }
    state
        .llm
        .generate(&prompt, &opts)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn generate_word(
    state: State<'_, AppState>,
    output_path: String,
    payload: Value,
) -> Result<OfficeResponse, String> {
    let req = OfficeRequest {
        format: OfficeFormat::Docx,
        output_path: resolve_output(&state.paths, &output_path)?,
        payload,
    };
    state.office.generate(&req).map_err(|e| e.to_string())
}

#[tauri::command]
fn generate_powerpoint(
    state: State<'_, AppState>,
    output_path: String,
    payload: Value,
) -> Result<OfficeResponse, String> {
    let req = OfficeRequest {
        format: OfficeFormat::Pptx,
        output_path: resolve_output(&state.paths, &output_path)?,
        payload,
    };
    state.office.generate(&req).map_err(|e| e.to_string())
}

#[tauri::command]
fn generate_excel(
    state: State<'_, AppState>,
    output_path: String,
    payload: Value,
) -> Result<OfficeResponse, String> {
    let resolved = resolve_output(&state.paths, &output_path)?;
    let snapshot = parse_xlsx_snapshot(&payload)?;
    let written = write_xlsx(&resolved, &snapshot).map_err(|e| e.to_string())?;
    Ok(OfficeResponse {
        ok: true,
        path: Some(written.to_string_lossy().to_string()),
        error: None,
    })
}

#[tauri::command]
fn inspect_office_file(
    state: State<'_, AppState>,
    path: String,
) -> Result<OfficeSnapshot, String> {
    let resolved = resolve_existing_office(&state.paths, &path)?;
    state.office.inspect(&resolved).map_err(|e| e.to_string())
}

#[tauri::command]
fn save_office_snapshot(
    state: State<'_, AppState>,
    output_path: String,
    mut snapshot: OfficeSnapshot,
) -> Result<OfficeResponse, String> {
    let resolved = resolve_output(&state.paths, &output_path)?;
    snapshot.ensure_ids();
    state
        .office
        .save_snapshot(&resolved, &snapshot)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn patch_office_element(
    state: State<'_, AppState>,
    path: String,
    target_id: String,
    patch: Value,
) -> Result<PatchOfficeResult, String> {
    let resolved = resolve_existing_office(&state.paths, &path)?;
    let (snapshot, response) = state
        .office
        .patch_element(&resolved, &target_id, patch)
        .map_err(|e| e.to_string())?;
    Ok(PatchOfficeResult {
        ok: response.ok,
        snapshot,
        response,
    })
}

#[tauri::command]
fn kofu_clean_text(input: String) -> String {
    clean_text(&input)
}

#[tauri::command]
fn kofu_strip_think_tags(input: String) -> String {
    strip_think_tags(&input)
}

#[tauri::command]
fn kofu_extract_json(input: String) -> String {
    extract_json(&input)
}

#[tauri::command]
fn kofu_sanitize_filename(name: String, fallback: Option<String>) -> String {
    let cleaned = sanitize_filename(&name);
    if name.trim().is_empty() {
        if let Some(fb) = fallback {
            return sanitize_filename(&fb);
        }
    }
    cleaned
}

#[tauri::command]
fn get_api_port(state: State<'_, AppState>) -> u16 {
    state.api_port
}

#[tauri::command]
fn get_paths(state: State<'_, AppState>) -> PathsInfo {
    PathsInfo {
        base_dir: state.paths.base_dir.display().to_string(),
        exec_dir: state.paths.exec_dir.display().to_string(),
        data_dir: state.paths.data_dir.display().to_string(),
        web_dir: state.paths.web_dir.display().to_string(),
        output_dir: state.paths.output_dir.display().to_string(),
        models_dir: state.paths.models_dir.display().to_string(),
    }
}

fn parse_xlsx_snapshot(payload: &Value) -> Result<XlsxSnapshot, String> {
    let candidate = payload
        .get("snapshot")
        .or_else(|| payload.get("payload"))
        .unwrap_or(payload);
    if candidate.get("sheets").and_then(Value::as_array).is_none() {
        return Err("Excel payload must include a 'sheets' array".to_string());
    }
    serde_json::from_value::<XlsxSnapshot>(candidate.clone())
        .map_err(|e| format!("Invalid XlsxSnapshot payload: {e}"))
}

fn resolve_output(paths: &KofuPaths, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("Invalid output path".to_string());
    }
    let p = PathBuf::from(trimmed);
    if p.is_absolute() {
        Ok(p)
    } else {
        Ok(paths.output_dir.join(p))
    }
}

fn resolve_existing_office(paths: &KofuPaths, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("Invalid file path".to_string());
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        return Ok(p.to_path_buf());
    }
    for dir in [&paths.output_dir, &paths.archivos_dir, &paths.base_dir] {
        let candidate = dir.join(p);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Ok(paths.output_dir.join(p))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let paths = KofuPaths::resolve();
    let _ = paths.ensure_dirs();
    load_dotenv_for_paths(&paths);
    prepend_library_paths(&paths.exec_dir);

    let mut llama_mgr = LlamaServerManager::new(LlamaServerConfig::new(
        paths.bin_dir.clone(),
        paths.models_dir.clone(),
    ));
    let _ = llama_mgr.start();

    let llm = Arc::new(LlmClient::new(LlmConfig::default()));
    let office = Arc::new(OfficeBridge::from_paths(&paths));
    let llama_server = Arc::new(Mutex::new(llama_mgr));

    let bridge_ctx = BridgeContext {
        paths: paths.clone(),
        llm: Arc::clone(&llm),
        office: Arc::clone(&office),
        llama_server: Arc::clone(&llama_server),
    };

    let preferred_port = env::var("KOFU_API_PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(8000);
    let bound_port = http_bridge::start_server(bridge_ctx, preferred_port);

    let state = AppState {
        paths,
        llm,
        office,
        llama_server: Arc::clone(&llama_server),
        api_port: bound_port,
    };

    tauri::Builder::default()
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            health,
            list_models,
            chat,
            generate_word,
            generate_powerpoint,
            generate_excel,
            inspect_office_file,
            save_office_snapshot,
            patch_office_element,
            kofu_clean_text,
            kofu_strip_think_tags,
            kofu_extract_json,
            kofu_sanitize_filename,
            get_api_port,
            get_paths,
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::Destroyed = event {
                if let Some(app_state) = window.try_state::<AppState>() {
                    app_state.office.shutdown_daemon();
                    if let Ok(mut mgr) = app_state.llama_server.lock() {
                        mgr.stop();
                    }
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running Kofu Tauri application");
}
