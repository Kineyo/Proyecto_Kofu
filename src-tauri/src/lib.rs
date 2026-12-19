mod http_bridge;

use std::env;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use kofu_core::{
    clean_text, execute_cli, extract_json, load_dotenv_for_paths, parse_cli_args,
    prepend_library_paths, sanitize_filename, strip_think_tags, write_xlsx, CliMode,
    DownloadManager, GenerateOptions, KofuPaths, LlamaServerConfig, LlamaServerManager, LlmClient,
    LlmConfig, OfficeBridge, OfficeFormat, OfficeRequest, OfficeResponse, OfficeSnapshot,
    XlsxSnapshot,
};
use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::http_bridge::{
    resolve_contained_read_path, resolve_contained_write_path, sanitize_single_segment,
    BridgeContext,
};

pub struct AppState {
    pub paths: KofuPaths,
    pub llm: Arc<LlmClient>,
    pub office: Arc<OfficeBridge>,
    pub llama_server: Arc<Mutex<LlamaServerManager>>,
    pub downloads: Arc<DownloadManager>,
    pub shutdown_flag: Arc<AtomicBool>,
    pub api_port: u16,
}

#[derive(Serialize)]
pub struct HealthStatus {
    pub status: &'static str,
    pub engine: &'static str,
    pub active_engine: &'static str,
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
    pub path: Option<String>,
    pub file_path: Option<String>,
    pub filename: Option<String>,
    pub download_url: Option<String>,
    pub snapshot: OfficeSnapshot,
    pub response: OfficeResponse,
}

async fn run_blocking<F, T>(f: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| format!("Background task error: {e}"))?
}

#[tauri::command]
async fn health(state: State<'_, AppState>) -> Result<HealthStatus, String> {
    let llama_server = Arc::clone(&state.llama_server);
    let llm = Arc::clone(&state.llm);
    run_blocking(move || {
        let llama_running = llama_server
            .lock()
            .map(|mut m| m.is_running() || m.state().is_active())
            .unwrap_or(false);
        let models = llm.list_models(false);
        let active_engine = llm.active_provider().unwrap_or("none");
        let ollama_available = !models.is_empty();
        Ok(HealthStatus {
            status: "ok",
            engine: "kofu-tauri-rust",
            active_engine,
            ollama_available,
            llama_server_running: llama_running,
            models,
        })
    })
    .await
}

#[tauri::command]
async fn list_models(state: State<'_, AppState>, force: Option<bool>) -> Result<Vec<String>, String> {
    let llm = Arc::clone(&state.llm);
    let force_flag = force.unwrap_or(false);
    run_blocking(move || Ok(llm.list_models(force_flag))).await
}

#[tauri::command]
async fn chat(
    state: State<'_, AppState>,
    prompt: String,
    model: Option<String>,
    system_prompt: Option<String>,
    temperature: Option<f64>,
) -> Result<String, String> {
    let llm = Arc::clone(&state.llm);
    run_blocking(move || {
        let mut opts = GenerateOptions::default();
        opts.model = model;
        opts.system_prompt = system_prompt;
        if let Some(t) = temperature {
            opts.temperature = t;
        }
        llm.generate(&prompt, &opts).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
async fn generate_word(
    state: State<'_, AppState>,
    output_path: String,
    payload: Value,
) -> Result<OfficeResponse, String> {
    let output_dir = state.paths.output_dir.clone();
    let office = Arc::clone(&state.office);
    run_blocking(move || {
        let resolved = resolve_contained_write_path(&output_path, &output_dir)?;
        let req = OfficeRequest {
            format: OfficeFormat::Docx,
            output_path: resolved,
            payload,
        };
        office.generate(&req).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
async fn generate_powerpoint(
    state: State<'_, AppState>,
    output_path: String,
    payload: Value,
) -> Result<OfficeResponse, String> {
    let output_dir = state.paths.output_dir.clone();
    let office = Arc::clone(&state.office);
    run_blocking(move || {
        let resolved = resolve_contained_write_path(&output_path, &output_dir)?;
        let req = OfficeRequest {
            format: OfficeFormat::Pptx,
            output_path: resolved,
            payload,
        };
        office.generate(&req).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
async fn generate_excel(
    state: State<'_, AppState>,
    output_path: String,
    payload: Value,
) -> Result<OfficeResponse, String> {
    let output_dir = state.paths.output_dir.clone();
    run_blocking(move || {
        let resolved = resolve_contained_write_path(&output_path, &output_dir)?;
        let snapshot = parse_xlsx_snapshot(&payload)?;
        let written = write_xlsx(&resolved, &snapshot).map_err(|e| e.to_string())?;
        Ok(OfficeResponse {
            ok: true,
            path: Some(written.to_string_lossy().to_string()),
            error: None,
        })
    })
    .await
}

#[tauri::command]
async fn inspect_office_file(
    state: State<'_, AppState>,
    path: String,
) -> Result<OfficeSnapshot, String> {
    let output_dir = state.paths.output_dir.clone();
    let archivos_dir = state.paths.archivos_dir.clone();
    let office = Arc::clone(&state.office);
    run_blocking(move || {
        let resolved = resolve_contained_read_path(&path, &[&output_dir, &archivos_dir])?;
        office.inspect(&resolved).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
async fn save_office_snapshot(
    state: State<'_, AppState>,
    output_path: String,
    mut snapshot: OfficeSnapshot,
) -> Result<OfficeResponse, String> {
    let output_dir = state.paths.output_dir.clone();
    let office = Arc::clone(&state.office);
    run_blocking(move || {
        let resolved = resolve_contained_write_path(&output_path, &output_dir)?;
        snapshot.ensure_ids();
        office
            .save_snapshot(&resolved, &snapshot)
            .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
async fn patch_office_element(
    state: State<'_, AppState>,
    path: String,
    target_id: String,
    patch: Value,
) -> Result<PatchOfficeResult, String> {
    let output_dir = state.paths.output_dir.clone();
    let archivos_dir = state.paths.archivos_dir.clone();
    let office = Arc::clone(&state.office);
    run_blocking(move || {
        let resolved = resolve_contained_read_path(&path, &[&output_dir, &archivos_dir])?;
        let (snapshot, response) = office
            .patch_element(&resolved, &target_id, patch)
            .map_err(|e| e.to_string())?;

        let path_str = response.path.clone();
        let filename = path_str
            .as_deref()
            .and_then(|p| Path::new(p).file_name())
            .and_then(|n| n.to_str())
            .map(str::to_string);
        let download_url = filename
            .as_deref()
            .filter(|n| !n.is_empty())
            .map(|n| format!("/files/download/{n}"));

        Ok(PatchOfficeResult {
            ok: response.ok,
            path: path_str.clone(),
            file_path: path_str,
            filename,
            download_url,
            snapshot,
            response,
        })
    })
    .await
}

#[tauri::command]
async fn save_file_as(
    state: State<'_, AppState>,
    app: AppHandle,
    kind: String,
    filename: String,
) -> Result<Option<String>, String> {
    let output_dir = state.paths.output_dir.clone();
    let packages_dir = state.paths.packages_dir.clone();
    run_blocking(move || {
        let safe_name =
            sanitize_single_segment(&filename).ok_or_else(|| "Invalid filename".to_string())?;
        let root = match kind.trim().to_ascii_lowercase().as_str() {
            "output" => &output_dir,
            "package" => &packages_dir,
            _ => return Err("Invalid file kind: expected 'output' or 'package'".to_string()),
        };

        let src_path = resolve_contained_read_path(&safe_name, &[root])?;

        let chosen = app
            .dialog()
            .file()
            .set_file_name(&safe_name)
            .blocking_save_file();

        let Some(dest_file_path) = chosen else {
            return Ok(None);
        };

        let dest_path = dest_file_path
            .into_path()
            .map_err(|e| format!("Invalid destination path: {e}"))?;

        fs::copy(&src_path, &dest_path).map_err(|e| e.to_string())?;
        Ok(Some(dest_path.to_string_lossy().to_string()))
    })
    .await
}

#[tauri::command]
async fn open_external_url(app: AppHandle, url: String) -> Result<(), String> {
    let trimmed = url.trim().to_string();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.chars().any(char::is_control) {
        return Err("Invalid URL".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("Only http:// and https:// URLs are allowed".to_string());
    }
    run_blocking(move || {
        app.opener()
            .open_url(trimmed, None::<&str>)
            .map_err(|e| e.to_string())
    })
    .await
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let cli_opts = match parse_cli_args(env::args().skip(1)) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("Error en argumentos CLI: {err}\nUsa --help para ver las opciones.");
            std::process::exit(1);
        }
    };

    match cli_opts.mode() {
        CliMode::OnlyCli => {
            let code = execute_cli(&cli_opts);
            if code != std::process::ExitCode::SUCCESS {
                std::process::exit(1);
            }
            return;
        }
        CliMode::HeadlessServer => {
            run_headless_server(cli_opts.port, cli_opts.no_llama_server);
            return;
        }
        CliMode::Gui => {}
    }

    let paths = KofuPaths::resolve();
    let _ = paths.ensure_dirs();
    load_dotenv_for_paths(&paths);
    prepend_library_paths(&paths.exec_dir);

    let llama_mgr = LlamaServerManager::new(LlamaServerConfig::new(
        paths.bin_dir.clone(),
        paths.models_dir.clone(),
    ));
    let llama_state = llama_mgr.state();
    let llm = Arc::new(LlmClient::with_llama_state(
        LlmConfig::default(),
        llama_state,
    ));
    let office = Arc::new(OfficeBridge::from_paths(&paths));
    let llama_server = Arc::new(Mutex::new(llama_mgr));
    let downloads = Arc::new(DownloadManager::new());
    let shutdown_flag = Arc::new(AtomicBool::new(false));

    {
        let llama_bg = Arc::clone(&llama_server);
        let llm_bg = Arc::clone(&llm);
        thread::spawn(move || {
            if let Ok(mut mgr) = llama_bg.lock() {
                let _ = mgr.start();
            }
            llm_bg.invalidate_cache();
        });
    }

    let app_handle_slot: Arc<Mutex<Option<AppHandle>>> = Arc::new(Mutex::new(None));
    let shutdown_handle_slot = Arc::clone(&app_handle_slot);
    let on_shutdown: Option<Arc<dyn Fn() + Send + Sync>> = Some(Arc::new(move || {
        if let Ok(guard) = shutdown_handle_slot.lock() {
            if let Some(app) = guard.as_ref() {
                app.exit(0);
            }
        }
    }));

    let bridge_ctx = BridgeContext {
        paths: paths.clone(),
        llm: Arc::clone(&llm),
        office: Arc::clone(&office),
        llama_server: Arc::clone(&llama_server),
        downloads: Arc::clone(&downloads),
        shutdown_flag: Arc::clone(&shutdown_flag),
        on_shutdown,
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
        downloads,
        shutdown_flag: Arc::clone(&shutdown_flag),
        api_port: bound_port,
    };

    let setup_handle_slot = Arc::clone(&app_handle_slot);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            if let Ok(mut guard) = setup_handle_slot.lock() {
                *guard = Some(app.handle().clone());
            }
            Ok(())
        })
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
            save_file_as,
            open_external_url,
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
                    app_state.shutdown_flag.store(true, Ordering::Release);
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

fn run_headless_server(port_override: Option<u16>, no_llama_server: bool) {
    let paths = KofuPaths::resolve();
    let _ = paths.ensure_dirs();
    load_dotenv_for_paths(&paths);
    prepend_library_paths(&paths.exec_dir);

    let llama_mgr = LlamaServerManager::new(LlamaServerConfig::new(
        paths.bin_dir.clone(),
        paths.models_dir.clone(),
    ));
    let llama_state = llama_mgr.state();
    let llm = Arc::new(LlmClient::with_llama_state(
        LlmConfig::default(),
        llama_state,
    ));
    let office = Arc::new(OfficeBridge::from_paths(&paths));
    let llama_server = Arc::new(Mutex::new(llama_mgr));
    let downloads = Arc::new(DownloadManager::new());
    let shutdown_flag = Arc::new(AtomicBool::new(false));

    if !no_llama_server {
        let llama_bg = Arc::clone(&llama_server);
        let llm_bg = Arc::clone(&llm);
        thread::spawn(move || {
            if let Ok(mut mgr) = llama_bg.lock() {
                let _ = mgr.start();
            }
            llm_bg.invalidate_cache();
        });
    }

    let signal_shutdown = Arc::clone(&shutdown_flag);
    let bridge_ctx = BridgeContext {
        paths,
        llm,
        office: Arc::clone(&office),
        llama_server: Arc::clone(&llama_server),
        downloads,
        shutdown_flag: Arc::clone(&shutdown_flag),
        on_shutdown: Some(Arc::new(move || {
            signal_shutdown.store(true, Ordering::Release);
        })),
    };

    let preferred_port = port_override.unwrap_or_else(|| {
        env::var("KOFU_API_PORT")
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(8000)
    });
    let bound_port = http_bridge::start_server(bridge_ctx, preferred_port);
    println!(
        "Kofu AI Headless Server activo en http://127.0.0.1:{bound_port} (sin ventana GUI)"
    );

    while !shutdown_flag.load(Ordering::Acquire) {
        thread::sleep(std::time::Duration::from_millis(200));
    }

    office.shutdown_daemon();
    if let Ok(mut mgr) = llama_server.lock() {
        mgr.stop();
    };
}
