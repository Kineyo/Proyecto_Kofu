use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use kofu_core::{
    sanitize_filename, write_xlsx, GenerateOptions, KofuPaths, LlamaServerManager, LlmClient,
    OfficeBridge, OfficeFormat, OfficeRequest, OfficeResponse, OfficeSnapshot, XlsxSnapshot,
};
use serde_json::{json, Value};

const MAX_BODY_BYTES: usize = 24 * 1024 * 1024;
const MAX_ASSET_BYTES: usize = 15 * 1024 * 1024;

#[derive(Clone)]
pub struct BridgeContext {
    pub paths: KofuPaths,
    pub llm: Arc<LlmClient>,
    pub office: Arc<OfficeBridge>,
    pub llama_server: Arc<Mutex<LlamaServerManager>>,
}

pub fn start_server(ctx: BridgeContext, preferred_port: u16) -> u16 {
    let mut bound: Option<(TcpListener, u16)> = None;
    for offset in 0..=20u16 {
        let Some(candidate) = preferred_port.checked_add(offset) else {
            break;
        };
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", candidate)) {
            bound = Some((listener, candidate));
            break;
        }
    }
    if bound.is_none() {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) {
            if let Ok(addr) = listener.local_addr() {
                bound = Some((listener, addr.port()));
            }
        }
    }

    let Some((listener, actual_port)) = bound else {
        eprintln!("[kofu-tauri] failed to bind local HTTP bridge on 127.0.0.1");
        return 0;
    };

    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let ctx = ctx.clone();
            thread::spawn(move || {
                let _ = handle_connection(stream, &ctx);
            });
        }
    });
    actual_port
}

fn handle_connection(mut stream: TcpStream, ctx: &BridgeContext) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let raw_path = parts.next().unwrap_or("/");
    let path = raw_path.split('?').next().unwrap_or("/");

    let mut content_length: usize = 0;
    let mut origins: Vec<String> = Vec::new();
    let mut sec_fetch_site: Option<String> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let val = v.trim();
            if k.eq_ignore_ascii_case("content-length") {
                content_length = val.parse::<usize>().unwrap_or(0);
            } else if k.eq_ignore_ascii_case("origin") {
                origins.push(val.to_string());
            } else if k.eq_ignore_ascii_case("sec-fetch-site") {
                sec_fetch_site = Some(val.to_ascii_lowercase());
            }
        }
    }

    let is_cross_site = sec_fetch_site.as_deref() == Some("cross-site");
    let origins_valid = !origins.is_empty()
        && origins
            .iter()
            .all(|o| is_allowed_local_origin(o, is_cross_site));
    let allowed_origin = if origins_valid {
        origins.last().map(String::as_str)
    } else {
        None
    };

    if method == "OPTIONS" {
        if !origins.is_empty() && !origins_valid {
            return write_json(
                &mut stream,
                403,
                &json!({ "error": "Origin not allowed" }).to_string(),
                None,
            );
        }
        return write_json(&mut stream, 204, "", allowed_origin);
    }

    let is_mutating = matches!(method, "POST" | "PUT" | "DELETE" | "PATCH");
    let cross_origin_blocked = if origins.is_empty() {
        is_cross_site
    } else {
        !origins_valid
    };
    if is_mutating && cross_origin_blocked {
        return write_json(
            &mut stream,
            403,
            &json!({ "error": "Forbidden cross-origin request" }).to_string(),
            None,
        );
    }

    if content_length > MAX_BODY_BYTES {
        return write_json(
            &mut stream,
            413,
            &json!({ "error": "Request body exceeds maximum allowed size" }).to_string(),
            allowed_origin,
        );
    }

    let mut body = vec![0u8; content_length];
    if !body.is_empty() {
        reader.read_exact(&mut body)?;
    }

    if method == "GET" {
        if let Some(raw_filename) = path.strip_prefix("/office/preview-asset/") {
            return serve_preview_asset(&mut stream, ctx, raw_filename, allowed_origin);
        }
        if let Some(raw_filename) = path.strip_prefix("/files/download/") {
            return serve_output_download(&mut stream, ctx, raw_filename, allowed_origin);
        }
    }

    if method == "POST" && path == "/chat/stream" {
        return handle_chat_stream(&mut stream, &body, ctx, allowed_origin);
    }

    let (status, payload) = match (method, path) {
        ("GET", "/health") => {
            let llama_running = ctx
                .llama_server
                .lock()
                .map(|mut m| m.is_running())
                .unwrap_or(false);
            let models = ctx.llm.list_models(false);
            (
                200,
                json!({
                    "status": "ok",
                    "engine": "kofu-tauri-rust",
                    "ollama_available": ctx.llm.is_available(),
                    "ollama_modelos_instalados": models,
                    "llama_server_running": llama_running,
                    "models": models,
                }),
            )
        }
        ("GET", "/ollama/models") => {
            let models = ctx.llm.list_models(true);
            (200, json!({ "models": models }))
        }
        ("GET", "/templates") => handle_templates(ctx),
        ("GET", "/templates/packages") => handle_template_packages(ctx),
        ("POST", "/chat") => handle_chat(&body, ctx),
        ("POST", "/office/word") => handle_office(&body, ctx, OfficeFormat::Docx),
        ("POST", "/office/powerpoint") => handle_office(&body, ctx, OfficeFormat::Pptx),
        ("POST", "/office/excel") => handle_excel(&body, ctx),
        ("POST", "/office/inspect") => handle_inspect(&body, ctx),
        ("POST", "/office/save") => handle_save_snapshot(&body, ctx),
        ("POST", "/office/patch") => handle_patch_element(&body, ctx),
        ("POST", "/office/upload-asset") => handle_upload_asset(&body, ctx),
        ("POST", "/system/shutdown") => {
            ctx.office.shutdown_daemon();
            if let Ok(mut mgr) = ctx.llama_server.lock() {
                mgr.stop();
            }
            (200, json!({ "status": "shutting_down" }))
        }
        _ => (404, json!({ "error": format!("Not found: {method} {path}") })),
    };

    write_json(&mut stream, status, &payload.to_string(), allowed_origin)
}

fn handle_chat_stream(
    stream: &mut TcpStream,
    body: &[u8],
    ctx: &BridgeContext,
    allowed_origin: Option<&str>,
) -> std::io::Result<()> {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return write_json(
            stream,
            400,
            &json!({ "detail": "Invalid JSON body" }).to_string(),
            allowed_origin,
        );
    };

    let prompt = req
        .get("message")
        .or_else(|| req.get("prompt"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    if prompt.trim().is_empty() {
        return write_json(
            stream,
            400,
            &json!({ "detail": "Missing 'message' or 'prompt'" }).to_string(),
            allowed_origin,
        );
    }

    let opts = build_generate_options_from_json(&req);
    let cors = cors_origin_headers(allowed_origin);
    let header = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/event-stream; charset=utf-8\r\n\
         Cache-Control: no-cache\r\n\
         {cors}\
         Connection: close\r\n\r\n"
    );
    stream.write_all(header.as_bytes())?;
    stream.flush()?;

    let mut write_failed = false;
    let res = ctx.llm.generate_stream(&prompt, &opts, None, |delta| {
        if write_failed || delta.is_empty() {
            return;
        }
        let evt = format!("data: {}\n\n", json!({ "type": "chunk", "delta": delta }));
        if stream.write_all(evt.as_bytes()).is_err() || stream.flush().is_err() {
            write_failed = true;
        }
    });

    if !write_failed {
        let final_evt = match res {
            Ok(full) => format!("data: {}\n\n", json!({ "type": "done", "response": full })),
            Err(err) => format!(
                "data: {}\n\n",
                json!({ "type": "error", "code": 500, "detail": err.to_string() })
            ),
        };
        let _ = stream.write_all(final_evt.as_bytes());
        let _ = stream.flush();
    }
    Ok(())
}

fn handle_chat(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, json!({ "error": "Invalid JSON body" }));
    };

    let prompt = req
        .get("message")
        .or_else(|| req.get("prompt"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    if prompt.trim().is_empty() {
        return (400, json!({ "error": "Missing 'message' or 'prompt'" }));
    }

    let mut opts = GenerateOptions::default();
    opts.model = req.get("model").and_then(|v| v.as_str()).map(str::to_string);
    opts.system_prompt = req
        .get("system_prompt")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    if let Some(temp) = req.get("temperature").and_then(|v| v.as_f64()) {
        opts.temperature = temp;
    }

    match ctx.llm.generate(&prompt, &opts) {
        Ok(reply) => (200, json!({ "response": reply })),
        Err(err) => (500, json!({ "error": err.to_string() })),
    }
}

fn handle_templates(ctx: &BridgeContext) -> (u16, Value) {
    let word = list_template_names(&ctx.paths.templates_dir.join("word"), "dotx");
    let powerpoint = list_template_names(&ctx.paths.templates_dir.join("powerpoint"), "potx");
    (200, json!({ "word": word, "powerpoint": powerpoint }))
}

fn handle_template_packages(ctx: &BridgeContext) -> (u16, Value) {
    let index_path = ctx.paths.packages_dir.join("index.json");
    if let Ok(raw) = fs::read_to_string(&index_path) {
        if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
            if parsed.is_array() {
                return (200, json!({ "packages": parsed }));
            }
            return (200, parsed);
        }
    }
    (200, json!({ "packages": [] }))
}

fn list_template_names(dir: &Path, expected_ext: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_file() {
                return None;
            }
            let ext = p.extension()?.to_str()?.to_ascii_lowercase();
            if ext != expected_ext {
                return None;
            }
            p.file_name()?.to_str().map(str::to_string)
        })
        .collect();
    names.sort();
    names
}

fn resolve_template_file(ctx: &BridgeContext, format: OfficeFormat, raw_tpl: &str) -> Result<Option<String>, String> {
    let trimmed = raw_tpl.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.contains('\0') || trimmed.contains("..") || trimmed.contains('/') || trimmed.contains('\\') {
        return Err("Nombre de plantilla inválido".to_string());
    }
    let (subdir, ext) = match format {
        OfficeFormat::Docx => ("word", "dotx"),
        OfficeFormat::Pptx => ("powerpoint", "potx"),
    };
    let base = ctx.paths.templates_dir.join(subdir);
    let direct = base.join(trimmed);
    if direct.is_file() {
        return Ok(Some(direct.to_string_lossy().to_string()));
    }
    let with_ext = base.join(format!("{trimmed}.{ext}"));
    if with_ext.is_file() {
        return Ok(Some(with_ext.to_string_lossy().to_string()));
    }
    Ok(None)
}

fn build_generate_options_from_json(req: &Value) -> GenerateOptions {
    let mut opts = GenerateOptions::default();
    opts.model = req.get("model").and_then(Value::as_str).map(str::to_string);
    opts.system_prompt = req
        .get("system_prompt")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(temp) = req.get("temperature").and_then(Value::as_f64) {
        opts.temperature = temp;
    }
    opts
}

fn handle_office(body: &[u8], ctx: &BridgeContext, format: OfficeFormat) -> (u16, Value) {
    let Ok(mut req) = serde_json::from_slice::<Value>(body) else {
        return (400, json!({ "error": "Invalid JSON body" }));
    };

    let default_ext = match format {
        OfficeFormat::Docx => "docx",
        OfficeFormat::Pptx => "pptx",
    };

    let output_path = match resolve_request_output_path(&req, &ctx.paths, default_ext) {
        Ok(p) => p,
        Err(msg) => return (400, json!({ "ok": false, "error": msg })),
    };

    if let Some(tpl_name) = req.get("template").and_then(Value::as_str).map(str::to_string) {
        match resolve_template_file(ctx, format, &tpl_name) {
            Ok(Some(resolved_tpl)) => {
                if let Some(obj) = req.as_object_mut() {
                    obj.insert("template_path".to_string(), Value::String(resolved_tpl));
                }
            }
            Ok(None) => {}
            Err(msg) => return (400, json!({ "ok": false, "error": msg })),
        }
    }

    let has_content = match format {
        OfficeFormat::Docx => req.get("content").and_then(Value::as_array).is_some()
            || req.get("content_data").and_then(Value::as_array).is_some()
            || req.get("blocks").and_then(Value::as_array).is_some(),
        OfficeFormat::Pptx => req.get("slides").and_then(Value::as_array).is_some()
            || req.get("slides_data").and_then(Value::as_array).is_some(),
    };

    if !has_content {
        let topic = req
            .get("topic")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if topic.is_empty() {
            return (
                400,
                json!({ "ok": false, "error": "Se requiere 'topic' o estructura 'content'/'slides'" }),
            );
        }
        let source_content = req
            .get("source_content")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let prompt = match format {
            OfficeFormat::Docx => format!(
                "Genera un objeto JSON estricto con la clave \"content\" (arreglo de bloques) en español sobre: {topic}.\n\
                 Cada bloque debe tener {{\"type\":\"heading\"|\"paragraph\"|\"bullets\"|\"table\",\"text\":...}} \
                 (para bullets usa \"items\":[...], para table usa \"rows\":[[...]]).{}\n\
                 Responde únicamente con JSON válido.",
                if source_content.is_empty() {
                    String::new()
                } else {
                    format!("\nMaterial de apoyo:\n{source_content}")
                }
            ),
            OfficeFormat::Pptx => format!(
                "Genera un objeto JSON estricto con la clave \"slides\" (arreglo de 5 a 7 diapositivas) en español sobre: {topic}.\n\
                 Cada diapositiva debe tener {{\"title\":...,\"body\":...,\"notes\":...}}.{}\n\
                 Responde únicamente con JSON válido.",
                if source_content.is_empty() {
                    String::new()
                } else {
                    format!("\nMaterial de apoyo:\n{source_content}")
                }
            ),
        };
        let opts = build_generate_options_from_json(&req);
        let generated = match ctx.llm.generate_json(&prompt, &opts) {
            Ok(v) => v,
            Err(err) => {
                return (
                    500,
                    json!({ "ok": false, "error": format!("Error generando estructura con LLM: {err}") }),
                )
            }
        };
        if let Some(obj) = req.as_object_mut() {
            match format {
                OfficeFormat::Docx => {
                    let blocks = generated
                        .get("content")
                        .or_else(|| generated.get("blocks"))
                        .cloned()
                        .unwrap_or_else(|| json!([{ "type": "heading", "text": topic }]));
                    obj.insert("content".to_string(), blocks);
                }
                OfficeFormat::Pptx => {
                    let slides = generated
                        .get("slides")
                        .cloned()
                        .unwrap_or_else(|| json!([{ "title": topic, "body": "" }]));
                    obj.insert("slides".to_string(), slides);
                }
            }
        }
    }

    let office_req = OfficeRequest {
        format,
        output_path,
        payload: req,
    };

    match ctx.office.generate(&office_req) {
        Ok(resp) => office_response_json(&resp),
        Err(err) => (500, json!({ "ok": false, "error": err.to_string() })),
    }
}

fn handle_excel(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, json!({ "ok": false, "error": "Invalid JSON body" }));
    };

    let output_path = match resolve_request_output_path(&req, &ctx.paths, "xlsx") {
        Ok(p) => p,
        Err(msg) => return (400, json!({ "ok": false, "error": msg })),
    };

    let candidate = req
        .get("snapshot")
        .or_else(|| req.get("payload"))
        .unwrap_or(&req);
    if candidate.get("sheets").and_then(Value::as_array).is_none() {
        return (
            400,
            json!({ "ok": false, "error": "Excel request must include a 'sheets' array" }),
        );
    }

    let snapshot: XlsxSnapshot = match serde_json::from_value(candidate.clone()) {
        Ok(s) => s,
        Err(err) => {
            return (
                400,
                json!({ "ok": false, "error": format!("Invalid XlsxSnapshot payload: {err}") }),
            )
        }
    };

    match write_xlsx(&output_path, &snapshot) {
        Ok(written) => {
            let resp = OfficeResponse {
                ok: true,
                path: Some(written.to_string_lossy().to_string()),
                error: None,
            };
            office_response_json(&resp)
        }
        Err(err) => (500, json!({ "ok": false, "error": err.to_string() })),
    }
}

fn handle_inspect(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, json!({ "error": "Invalid JSON body" }));
    };

    let raw_path = req
        .get("path")
        .or_else(|| req.get("file_path"))
        .or_else(|| req.get("output_path"))
        .or_else(|| req.get("filename"))
        .and_then(Value::as_str);

    let Some(raw_path) = raw_path else {
        return (400, json!({ "error": "Missing 'path' or 'file_path'" }));
    };

    let resolved = match resolve_existing_office_path(raw_path, &ctx.paths) {
        Ok(p) => p,
        Err(msg) => return (400, json!({ "error": msg })),
    };

    match ctx.office.inspect(&resolved) {
        Ok(snapshot) => match serde_json::to_value(&snapshot) {
            Ok(val) => (200, val),
            Err(err) => (500, json!({ "error": err.to_string() })),
        },
        Err(err) => (500, json!({ "error": err.to_string() })),
    }
}

fn handle_save_snapshot(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, json!({ "ok": false, "error": "Invalid JSON body" }));
    };

    let snapshot_val = req.get("snapshot").unwrap_or(&req);
    let mut snapshot: OfficeSnapshot = match serde_json::from_value(snapshot_val.clone()) {
        Ok(s) => s,
        Err(err) => {
            return (
                400,
                json!({ "ok": false, "error": format!("Invalid OfficeSnapshot: {err}") }),
            )
        }
    };
    snapshot.ensure_ids();

    let default_ext = snapshot.format_name();
    let output_path = match resolve_request_output_path(&req, &ctx.paths, default_ext) {
        Ok(p) => p,
        Err(msg) => return (400, json!({ "ok": false, "error": msg })),
    };

    match ctx.office.save_snapshot(&output_path, &snapshot) {
        Ok(resp) => office_response_json(&resp),
        Err(err) => (500, json!({ "ok": false, "error": err.to_string() })),
    }
}

fn handle_patch_element(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, json!({ "ok": false, "error": "Invalid JSON body" }));
    };

    let raw_path = req
        .get("path")
        .or_else(|| req.get("file_path"))
        .or_else(|| req.get("output_path"))
        .or_else(|| req.get("filename"))
        .and_then(Value::as_str);

    let Some(raw_path) = raw_path else {
        return (400, json!({ "ok": false, "error": "Missing 'path' or 'file_path'" }));
    };

    let target_id = req
        .get("target_id")
        .or_else(|| req.get("targetId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let Some(target_id) = target_id else {
        return (400, json!({ "ok": false, "error": "Missing 'target_id'" }));
    };

    let Some(patch) = req.get("patch").cloned() else {
        return (400, json!({ "ok": false, "error": "Missing 'patch' JSON object" }));
    };

    let resolved = match resolve_existing_office_path(raw_path, &ctx.paths) {
        Ok(p) => p,
        Err(msg) => return (400, json!({ "ok": false, "error": msg })),
    };

    match ctx.office.patch_element(&resolved, target_id, patch) {
        Ok((snapshot, resp)) => {
            let (status, mut payload) = office_response_json(&resp);
            if let Some(obj) = payload.as_object_mut() {
                if let Ok(snap_val) = serde_json::to_value(&snapshot) {
                    obj.insert("snapshot".to_string(), snap_val);
                }
            }
            (status, payload)
        }
        Err(err) => (500, json!({ "ok": false, "error": err.to_string() })),
    }
}

fn handle_upload_asset(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, json!({ "ok": false, "error": "Invalid JSON body" }));
    };

    let raw_filename = req
        .get("filename")
        .and_then(Value::as_str)
        .unwrap_or("image.png");
    let raw_b64 = req
        .get("data_base64")
        .or_else(|| req.get("data"))
        .and_then(Value::as_str)
        .unwrap_or("");

    if raw_b64.trim().is_empty() {
        return (400, json!({ "ok": false, "error": "Missing 'data_base64'" }));
    }

    let ext = Path::new(raw_filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
        return (
            400,
            json!({ "ok": false, "error": "Unsupported image format. Allowed: .png, .jpg, .jpeg, .webp" }),
        );
    }

    let b64_payload = raw_b64
        .split_once(",")
        .map(|(_, rhs)| rhs)
        .unwrap_or(raw_b64);
    let Ok(bytes) = decode_base64(b64_payload) else {
        return (400, json!({ "ok": false, "error": "Invalid base64 image data" }));
    };

    if bytes.is_empty() || bytes.len() > MAX_ASSET_BYTES {
        return (
            400,
            json!({ "ok": false, "error": "Image size must be between 1 byte and 15 MB" }),
        );
    }

    let preview_dir = ctx.paths.cache_dir.join("preview_assets");
    if let Err(err) = fs::create_dir_all(&preview_dir) {
        return (500, json!({ "ok": false, "error": err.to_string() }));
    }

    let stem_raw = Path::new(raw_filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("asset");
    let safe_stem = sanitize_filename(stem_raw);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let final_name = format!("{safe_stem}_{stamp}.{ext}");
    let dest_path = preview_dir.join(&final_name);

    if let Err(err) = fs::write(&dest_path, &bytes) {
        return (500, json!({ "ok": false, "error": err.to_string() }));
    }

    let resolved_str = fs::canonicalize(&dest_path)
        .unwrap_or(dest_path)
        .to_string_lossy()
        .to_string();

    (
        200,
        json!({
            "ok": true,
            "filename": final_name,
            "path": resolved_str,
            "preview_url": format!("/office/preview-asset/{final_name}")
        }),
    )
}

fn serve_preview_asset(
    stream: &mut TcpStream,
    ctx: &BridgeContext,
    raw_filename: &str,
    allowed_origin: Option<&str>,
) -> std::io::Result<()> {
    let preview_dir = ctx.paths.cache_dir.join("preview_assets");
    serve_contained_file(stream, &preview_dir, raw_filename, false, allowed_origin)
}

fn serve_output_download(
    stream: &mut TcpStream,
    ctx: &BridgeContext,
    raw_filename: &str,
    allowed_origin: Option<&str>,
) -> std::io::Result<()> {
    serve_contained_file(stream, &ctx.paths.output_dir, raw_filename, true, allowed_origin)
}

fn serve_contained_file(
    stream: &mut TcpStream,
    root_dir: &Path,
    raw_filename: &str,
    as_attachment: bool,
    allowed_origin: Option<&str>,
) -> std::io::Result<()> {
    let Some(filename) = sanitize_single_segment(raw_filename) else {
        return write_json(
            stream,
            400,
            &json!({ "error": "Invalid filename" }).to_string(),
            allowed_origin,
        );
    };

    let Ok(canon_root) = fs::canonicalize(root_dir) else {
        return write_json(
            stream,
            404,
            &json!({ "error": "Asset not found" }).to_string(),
            allowed_origin,
        );
    };

    let candidate = canon_root.join(&filename);
    let Ok(canon_target) = fs::canonicalize(&candidate) else {
        return write_json(
            stream,
            404,
            &json!({ "error": "File not found" }).to_string(),
            allowed_origin,
        );
    };

    if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
        return write_json(
            stream,
            403,
            &json!({ "error": "Access denied" }).to_string(),
            allowed_origin,
        );
    }

    let Ok(bytes) = fs::read(&canon_target) else {
        return write_json(
            stream,
            500,
            &json!({ "error": "Failed to read file" }).to_string(),
            allowed_origin,
        );
    };

    let content_type = content_type_for_path(&canon_target);
    let disposition = if as_attachment {
        Some(filename.as_str())
    } else {
        None
    };
    write_binary(stream, 200, content_type, &bytes, disposition, allowed_origin)
}

fn office_response_json(resp: &OfficeResponse) -> (u16, Value) {
    if !resp.ok {
        return (500, json!(resp));
    }
    let path_str = resp.path.clone().unwrap_or_default();
    let filename = Path::new(&path_str)
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_string)
        .unwrap_or_default();
    let download_url = if filename.is_empty() {
        Value::Null
    } else {
        json!(format!("/files/download/{filename}"))
    };

    (
        200,
        json!({
            "ok": resp.ok,
            "success": resp.ok,
            "path": resp.path,
            "file_path": resp.path,
            "filename": if filename.is_empty() { Value::Null } else { json!(filename) },
            "download_url": download_url,
            "error": resp.error,
        }),
    )
}

fn resolve_request_output_path(
    req: &Value,
    paths: &KofuPaths,
    default_ext: &str,
) -> Result<PathBuf, String> {
    if let Some(raw_out) = req
        .get("output_path")
        .or_else(|| req.get("path"))
        .or_else(|| req.get("file_path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if raw_out.contains('\0') {
            return Err("Invalid output path: null bytes not allowed".to_string());
        }
        let p = PathBuf::from(raw_out);
        return Ok(if p.is_absolute() {
            p
        } else {
            paths.output_dir.join(p)
        });
    }

    let raw_name = req
        .get("filename")
        .or_else(|| req.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("documento_kofu");
    let safe_stem = sanitize_filename(raw_name);
    let ext_suffix = format!(".{default_ext}");
    let file_name = if safe_stem.to_ascii_lowercase().ends_with(&ext_suffix) {
        safe_stem
    } else {
        format!("{safe_stem}{ext_suffix}")
    };
    Ok(paths.output_dir.join(file_name))
}

fn resolve_existing_office_path(raw: &str, paths: &KofuPaths) -> Result<PathBuf, String> {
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

fn sanitize_single_segment(raw: &str) -> Option<String> {
    let decoded = percent_decode(raw)?;
    if decoded.is_empty()
        || decoded == "."
        || decoded == ".."
        || decoded.contains('/')
        || decoded.contains('\\')
        || decoded.contains('\0')
    {
        return None;
    }
    Some(decoded)
}

fn percent_decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_base64(input: &str) -> Result<Vec<u8>, ()> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;

    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val: u32 = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return Err(()),
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

fn content_type_for_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

fn http_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    }
}

fn is_allowed_local_origin(origin: &str, is_cross_site: bool) -> bool {
    let trimmed = origin.trim();
    if trimmed.eq_ignore_ascii_case("null") {
        return !is_cross_site;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost"
    ) {
        return true;
    }
    for prefix in ["http://localhost", "http://127.0.0.1"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if rest.is_empty() {
                return true;
            }
            if let Some(port_str) = rest.strip_prefix(':') {
                if !port_str.is_empty() && port_str.bytes().all(|b| b.is_ascii_digit()) {
                    return true;
                }
            }
        }
    }
    false
}

fn cors_origin_headers(allowed_origin: Option<&str>) -> String {
    match allowed_origin {
        Some(origin) => {
            let safe: String = origin.chars().filter(|c| !matches!(c, '\r' | '\n')).collect();
            format!(
                "Access-Control-Allow-Origin: {safe}\r\n\
                 Vary: Origin\r\n\
                 Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
                 Access-Control-Allow-Headers: Content-Type, Authorization\r\n"
            )
        }
        None => "Vary: Origin\r\n".to_string(),
    }
}

fn write_json(
    stream: &mut TcpStream,
    status: u16,
    body: &str,
    allowed_origin: Option<&str>,
) -> std::io::Result<()> {
    let reason = http_reason(status);
    let cors = cors_origin_headers(allowed_origin);
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         {cors}\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body.as_bytes())?;
    }
    stream.flush()
}

fn write_binary(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
    attachment_name: Option<&str>,
    allowed_origin: Option<&str>,
) -> std::io::Result<()> {
    let reason = http_reason(status);
    let cors = cors_origin_headers(allowed_origin);
    let disp_header = match attachment_name {
        Some(name) => {
            let safe_name: String = name
                .chars()
                .filter(|c| !matches!(c, '"' | '\r' | '\n' | '\\'))
                .collect();
            format!("Content-Disposition: attachment; filename=\"{safe_name}\"\r\n")
        }
        None => String::new(),
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         {disp_header}\
         {cors}\
         Cache-Control: no-cache\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::is_allowed_local_origin;

    #[test]
    fn test_tauri_and_local_origins() {
        assert!(is_allowed_local_origin("tauri://localhost", true));
        assert!(is_allowed_local_origin("http://tauri.localhost", true));
        assert!(is_allowed_local_origin("https://tauri.localhost", true));
        assert!(is_allowed_local_origin("http://127.0.0.1:8000", true));
        assert!(is_allowed_local_origin("http://localhost:5173", true));
        assert!(is_allowed_local_origin("null", false));
        assert!(!is_allowed_local_origin("null", true));
        assert!(!is_allowed_local_origin("https://evil.com", false));
        assert!(!is_allowed_local_origin("http://localhost.evil.com", false));
    }
}
