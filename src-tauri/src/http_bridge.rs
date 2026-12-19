use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kofu_core::{
    decode_json_kbin, generate_pptx_deck, generate_word_document, ingest_bytes, is_cpu_only_build,
    load_base_rag, load_models_catalog, load_muda_rag, load_style_guides, memory_snapshot,
    sanitize_filename, style_template_hint, token_usage, write_xlsx, DocPipelineResult, DocSize,
    DownloadError, DownloadManager, GenerateOptions, KofuPaths, LlamaServerManager, LlmClient,
    LlmError, ModelRole, OfficeBridge, OfficeFormat, OfficeRequest, OfficeResponse, OfficeSnapshot,
    XlsxSnapshot, MAX_ZIP_ENTRIES, MAX_ZIP_UNCOMPRESSED_BYTES, NO_MODEL_ERROR_CODE,
};
use serde_json::{json, Value};
use zip::ZipArchive;

const MAX_BODY_BYTES: usize = 24 * 1024 * 1024;
const MAX_ASSET_BYTES: usize = 15 * 1024 * 1024;
const MAX_HEADER_LINE_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 128;
const MAX_CONCURRENT_CONNECTIONS: usize = 64;

const READ_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);
const SSE_WRITE_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone)]
pub struct BridgeContext {
    pub paths: KofuPaths,
    pub llm: Arc<LlmClient>,
    pub office: Arc<OfficeBridge>,
    pub llama_server: Arc<Mutex<LlamaServerManager>>,
    pub downloads: Arc<DownloadManager>,
    pub shutdown_flag: Arc<AtomicBool>,
    pub on_shutdown: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct ConnectionGuard {
    active: Arc<AtomicUsize>,
}

impl ConnectionGuard {
    fn try_acquire(active: &Arc<AtomicUsize>, max_conns: usize) -> Option<Self> {
        let mut current = active.load(Ordering::Acquire);
        loop {
            if current >= max_conns {
                return None;
            }
            match active.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(Self {
                        active: Arc::clone(active),
                    });
                }
                Err(observed) => current = observed,
            }
        }
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn start_server(ctx: BridgeContext, preferred_port: u16) -> u16 {
    let mut bound: Option<(TcpListener, u16)> = None;
    if preferred_port > 0 {
        for offset in 0..=20u16 {
            let Some(candidate) = preferred_port.checked_add(offset) else {
                break;
            };
            if let Ok(listener) = TcpListener::bind(("127.0.0.1", candidate)) {
                let actual = listener.local_addr().map(|a| a.port()).unwrap_or(candidate);
                bound = Some((listener, actual));
                break;
            }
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

    if let Err(err) = listener.set_nonblocking(true) {
        eprintln!("[kofu-tauri] failed to set nonblocking listener: {err}");
    }

    let active_connections = Arc::new(AtomicUsize::new(0));
    let shutdown_flag = Arc::clone(&ctx.shutdown_flag);

    thread::spawn(move || {
        while !shutdown_flag.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let Some(guard) =
                        ConnectionGuard::try_acquire(&active_connections, MAX_CONCURRENT_CONNECTIONS)
                    else {
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        let _ = write_json(
                            &mut stream,
                            503,
                            &err_json("Too many concurrent connections").to_string(),
                            None,
                        );
                        continue;
                    };
                    let ctx = ctx.clone();
                    thread::spawn(move || {
                        let _guard = guard;
                        let _ = handle_connection(stream, &ctx);
                    });
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(25));
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
    });

    actual_port
}

enum RequestReadError {
    Io(std::io::Error),
    HeaderTooLarge,
    TooManyHeaders,
    BadRequest(&'static str),
    PayloadTooLarge,
}

impl From<std::io::Error> for RequestReadError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

struct ParsedRequest {
    method: String,
    path: String,
    query: String,
    content_type: Option<String>,
    origins: Vec<String>,
    sec_fetch_site: Option<String>,
    content_length: Option<usize>,
    is_chunked: bool,
}

fn read_bounded_line(
    reader: &mut BufReader<TcpStream>,
    max_bytes: usize,
) -> Result<Option<String>, RequestReadError> {
    let mut buf = Vec::with_capacity(256);
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take_len = pos + 1;
            if buf.len() + take_len > max_bytes {
                return Err(RequestReadError::HeaderTooLarge);
            }
            buf.extend_from_slice(&available[..take_len]);
            reader.consume(take_len);
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        let avail_len = available.len();
        if buf.len() + avail_len > max_bytes {
            return Err(RequestReadError::HeaderTooLarge);
        }
        buf.extend_from_slice(available);
        reader.consume(avail_len);
    }
}

fn read_request_headers(
    reader: &mut BufReader<TcpStream>,
) -> Result<Option<ParsedRequest>, RequestReadError> {
    let Some(request_line) = read_bounded_line(reader, MAX_HEADER_LINE_BYTES)? else {
        return Ok(None);
    };
    let trimmed_req = request_line.trim();
    if trimmed_req.is_empty() {
        return Ok(None);
    }

    let mut parts = trimmed_req.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("/");
    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (raw_target.to_string(), String::new()),
    };

    let mut content_length: Option<usize> = None;
    let mut content_type: Option<String> = None;
    let mut origins: Vec<String> = Vec::new();
    let mut sec_fetch_site: Option<String> = None;
    let mut is_chunked = false;
    let mut header_count = 0usize;

    loop {
        let Some(line) = read_bounded_line(reader, MAX_HEADER_LINE_BYTES)? else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        header_count += 1;
        if header_count > MAX_HEADERS {
            return Err(RequestReadError::TooManyHeaders);
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let val = v.trim();
            if k.eq_ignore_ascii_case("content-length") {
                let parsed = val
                    .parse::<usize>()
                    .map_err(|_| RequestReadError::BadRequest("Invalid Content-Length header"))?;
                content_length = Some(parsed);
            } else if k.eq_ignore_ascii_case("content-type") {
                content_type = Some(val.to_string());
            } else if k.eq_ignore_ascii_case("origin") {
                origins.push(val.to_string());
            } else if k.eq_ignore_ascii_case("sec-fetch-site") {
                sec_fetch_site = Some(val.to_ascii_lowercase());
            } else if k.eq_ignore_ascii_case("transfer-encoding")
                && val.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
        }
    }

    Ok(Some(ParsedRequest {
        method,
        path,
        query,
        content_type,
        origins,
        sec_fetch_site,
        content_length,
        is_chunked,
    }))
}

fn read_chunked_body(
    reader: &mut BufReader<TcpStream>,
    max_bytes: usize,
) -> Result<Vec<u8>, RequestReadError> {
    let mut out = Vec::new();
    loop {
        let Some(size_line) = read_bounded_line(reader, MAX_HEADER_LINE_BYTES)? else {
            return Err(RequestReadError::BadRequest("Unexpected EOF in chunked body"));
        };
        let hex_part = size_line
            .trim()
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_size = usize::from_str_radix(hex_part, 16)
            .map_err(|_| RequestReadError::BadRequest("Invalid chunk size"))?;

        if chunk_size == 0 {
            // Consume trailing headers up to empty line
            let mut trailer_count = 0usize;
            while let Some(line) = read_bounded_line(reader, MAX_HEADER_LINE_BYTES)? {
                if line.trim().is_empty() {
                    break;
                }
                trailer_count += 1;
                if trailer_count > MAX_HEADERS {
                    return Err(RequestReadError::TooManyHeaders);
                }
            }
            break;
        }

        if out.len().saturating_add(chunk_size) > max_bytes {
            return Err(RequestReadError::PayloadTooLarge);
        }

        let start = out.len();
        out.resize(start + chunk_size, 0);
        reader.read_exact(&mut out[start..])?;

        // Consume trailing CRLF (or LF) after chunk payload
        let mut crlf = [0u8; 1];
        reader.read_exact(&mut crlf)?;
        if crlf[0] == b'\r' {
            let mut lf = [0u8; 1];
            reader.read_exact(&mut lf)?;
            if lf[0] != b'\n' {
                return Err(RequestReadError::BadRequest("Invalid chunk terminator"));
            }
        } else if crlf[0] != b'\n' {
            return Err(RequestReadError::BadRequest("Invalid chunk terminator"));
        }
    }
    Ok(out)
}

fn read_request_body(
    reader: &mut BufReader<TcpStream>,
    req: &ParsedRequest,
) -> Result<Vec<u8>, RequestReadError> {
    if req.is_chunked {
        return read_chunked_body(reader, MAX_BODY_BYTES);
    }
    let len = req.content_length.unwrap_or(0);
    if len > MAX_BODY_BYTES {
        return Err(RequestReadError::PayloadTooLarge);
    }
    let mut body = vec![0u8; len];
    if !body.is_empty() {
        reader.read_exact(&mut body)?;
    }
    Ok(body)
}

fn handle_connection(mut stream: TcpStream, ctx: &BridgeContext) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));

    let mut reader = BufReader::new(stream.try_clone()?);
    let parsed = match read_request_headers(&mut reader) {
        Ok(Some(req)) => req,
        Ok(None) => return Ok(()),
        Err(RequestReadError::HeaderTooLarge) => {
            return write_json(
                &mut stream,
                431,
                &err_json("Request header line exceeds 16 KB limit").to_string(),
                None,
            );
        }
        Err(RequestReadError::TooManyHeaders) => {
            return write_json(
                &mut stream,
                431,
                &err_json("Too many request headers").to_string(),
                None,
            );
        }
        Err(RequestReadError::BadRequest(msg)) => {
            return write_json(&mut stream, 400, &err_json(msg).to_string(), None);
        }
        Err(RequestReadError::PayloadTooLarge) => {
            return write_json(
                &mut stream,
                413,
                &err_json("Request body exceeds maximum allowed size").to_string(),
                None,
            );
        }
        Err(RequestReadError::Io(err)) => return Err(err),
    };

    let sec_site = parsed.sec_fetch_site.as_deref();
    let is_cross_site = sec_site == Some("cross-site");
    let origins_valid = !parsed.origins.is_empty()
        && parsed
            .origins
            .iter()
            .all(|o| is_allowed_local_origin(o, sec_site));
    let allowed_origin = if origins_valid {
        parsed.origins.last().map(String::as_str)
    } else {
        None
    };

    if parsed.method == "OPTIONS" {
        if !parsed.origins.is_empty() && !origins_valid {
            return write_json(
                &mut stream,
                403,
                &err_json("Origin not allowed").to_string(),
                None,
            );
        }
        return write_json(&mut stream, 204, "", allowed_origin);
    }

    let is_mutating = matches!(
        parsed.method.as_str(),
        "POST" | "PUT" | "DELETE" | "PATCH"
    );
    let cross_origin_blocked = if parsed.origins.is_empty() {
        is_cross_site
    } else {
        !origins_valid
    };
    if is_mutating && cross_origin_blocked {
        return write_json(
            &mut stream,
            403,
            &err_json("Forbidden cross-origin request").to_string(),
            None,
        );
    }

    let body = match read_request_body(&mut reader, &parsed) {
        Ok(b) => b,
        Err(RequestReadError::PayloadTooLarge) => {
            return write_json(
                &mut stream,
                413,
                &err_json("Request body exceeds maximum allowed size").to_string(),
                allowed_origin,
            );
        }
        Err(RequestReadError::HeaderTooLarge | RequestReadError::TooManyHeaders) => {
            return write_json(
                &mut stream,
                431,
                &err_json("Request trailer exceeds limits").to_string(),
                allowed_origin,
            );
        }
        Err(RequestReadError::BadRequest(msg)) => {
            return write_json(&mut stream, 400, &err_json(msg).to_string(), allowed_origin);
        }
        Err(RequestReadError::Io(err)) => return Err(err),
    };

    let method = parsed.method.as_str();
    let path = parsed.path.as_str();

    if method == "GET" {
        if let Some(raw_filename) = path.strip_prefix("/office/preview-asset/") {
            return serve_preview_asset(&mut stream, ctx, raw_filename, allowed_origin);
        }
        if let Some(raw_filename) = path.strip_prefix("/files/download/") {
            return serve_output_download(&mut stream, ctx, raw_filename, allowed_origin);
        }
        if let Some(raw_filename) = path.strip_prefix("/templates/packages/download/") {
            return serve_package_download(&mut stream, ctx, raw_filename, allowed_origin);
        }
    }

    if method == "POST" {
        if path == "/chat/stream" {
            return handle_chat_stream(&mut stream, &body, ctx, allowed_origin);
        }
        if path == "/office/word/stream" {
            return handle_office_stream(&mut stream, &body, ctx, OfficeFormat::Docx, allowed_origin);
        }
        if path == "/office/powerpoint/stream" {
            return handle_office_stream(&mut stream, &body, ctx, OfficeFormat::Pptx, allowed_origin);
        }
        if path == "/system/shutdown" {
            return handle_shutdown(&mut stream, ctx, allowed_origin);
        }
    }

    let (status, payload) = match (method, path) {
        ("GET", "/health") => handle_health(ctx),
        ("GET", "/usage") => handle_usage(ctx),
        ("GET", "/archive") => handle_archive(ctx),
        ("GET", "/doc/options") => handle_doc_options(),
        ("GET", "/ollama/models") => handle_ollama_models(ctx),
        ("GET", "/models/catalog") => handle_models_catalog(ctx),
        ("POST", "/models/download") => handle_model_download(&body, ctx),
        ("GET", "/models/download/status") => handle_model_download_status(&parsed.query, ctx),
        ("POST", "/models/download/cancel") => handle_model_download_cancel(&body, ctx),
        ("POST", "/models/activate") => handle_model_activate(&body, ctx),
        ("GET", "/templates") => handle_templates(ctx),
        ("GET", "/templates/packages") => handle_template_packages(ctx),
        ("POST", "/files/upload") => {
            handle_file_upload(&body, parsed.content_type.as_deref(), ctx)
        }
        ("POST", "/chat") => handle_chat(&body, ctx),
        ("POST", "/office/word") => handle_office(&body, ctx, OfficeFormat::Docx),
        ("POST", "/office/powerpoint") => handle_office(&body, ctx, OfficeFormat::Pptx),
        ("POST", "/office/excel") => handle_excel(&body, ctx),
        ("POST", "/office/inspect") => handle_inspect(&body, ctx),
        ("POST", "/office/save") => handle_save_snapshot(&body, ctx),
        ("POST", "/office/patch") => handle_patch_element(&body, ctx),
        ("POST", "/office/upload-asset") => handle_upload_asset(&body, ctx),
        _ => (404, err_json(format!("Not found: {method} {path}"))),
    };

    write_json(&mut stream, status, &payload.to_string(), allowed_origin)
}

fn handle_shutdown(
    stream: &mut TcpStream,
    ctx: &BridgeContext,
    allowed_origin: Option<&str>,
) -> std::io::Result<()> {
    ctx.office.shutdown_daemon();
    if let Ok(mut mgr) = ctx.llama_server.lock() {
        mgr.stop();
    }
    ctx.shutdown_flag.store(true, Ordering::Release);

    write_json(
        stream,
        200,
        &json!({ "status": "shutting_down" }).to_string(),
        allowed_origin,
    )?;

    if let Some(cb) = ctx.on_shutdown.clone() {
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            cb();
        });
    }
    Ok(())
}

fn list_local_gguf_basenames(llama_server: &Arc<Mutex<LlamaServerManager>>) -> Vec<String> {
    let Ok(mgr) = llama_server.lock() else {
        return Vec::new();
    };
    mgr.list_local_ggufs()
        .into_iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .collect()
}

fn is_llama_running(ctx: &BridgeContext) -> bool {
    ctx.llama_server
        .lock()
        .map(|mut m| m.is_running() || m.state().is_active())
        .unwrap_or(false)
}

fn handle_health(ctx: &BridgeContext) -> (u16, Value) {
    let llama_running = is_llama_running(ctx);
    let models = ctx.llm.list_models(false);
    let active_engine = ctx.llm.active_provider().unwrap_or("none");
    let local_ggufs = list_local_gguf_basenames(&ctx.llama_server);
    (
        200,
        json!({
            "status": "ok",
            "version": env!("CARGO_PKG_VERSION"),
            "engine": "kofu-tauri-rust",
            "active_engine": active_engine,
            "llama_server_running": llama_running,
            "ollama_available": ctx.llm.is_available(),
            "ollama_modelos_instalados": models,
            "models": models,
            "local_ggufs": local_ggufs,
        }),
    )
}

fn handle_ollama_models(ctx: &BridgeContext) -> (u16, Value) {
    let models = ctx.llm.list_models(true);
    let active_engine = ctx.llm.active_provider().unwrap_or("none");
    let local_ggufs = list_local_gguf_basenames(&ctx.llama_server);
    (
        200,
        json!({
            "models": models,
            "active_engine": active_engine,
            "local_ggufs": local_ggufs,
        }),
    )
}

fn normalize_model_tag(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    lower.strip_suffix(":latest").unwrap_or(&lower).to_string()
}

fn is_model_installed(model_id: &str, installed_models: &[String]) -> bool {
    let target_raw = model_id.trim().to_ascii_lowercase();
    let target_norm = normalize_model_tag(&target_raw);
    installed_models.iter().any(|installed| {
        let inst_raw = installed.trim().to_ascii_lowercase();
        inst_raw == target_raw || normalize_model_tag(&inst_raw) == target_norm
    })
}

fn handle_usage(ctx: &BridgeContext) -> (u16, Value) {
    let mem = memory_snapshot();
    let tokens = token_usage();
    let base_docs = load_base_rag().docs.len();
    let muda_docs = load_muda_rag().docs.len();
    let active_engine = ctx.llm.active_provider().unwrap_or("none");
    let llama_running = ctx
        .llama_server
        .lock()
        .map(|mut m| m.is_running() || m.state().is_active())
        .unwrap_or(false);
    (
        200,
        json!({
            "ok": true,
            "memory": mem,
            "tokens": tokens,
            "rag_docs": base_docs,
            "muda_rag_docs": muda_docs,
            "active_engine": active_engine,
            "llama_server_running": llama_running,
            "output_dir": ctx.paths.output_dir.display().to_string(),
        }),
    )
}

fn handle_archive(ctx: &BridgeContext) -> (u16, Value) {
    let mut files: Vec<(SystemTime, Value)> = Vec::new();
    let root = fs::canonicalize(&ctx.paths.output_dir)
        .unwrap_or_else(|_| ctx.paths.output_dir.clone());
    if let Ok(rd) = fs::read_dir(&root) {
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(canon) = fs::canonicalize(&path) else {
                continue;
            };
            if !canon.starts_with(&root) || !canon.is_file() {
                continue;
            }
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if !matches!(
                ext.as_str(),
                "docx" | "pptx" | "xlsx" | "md" | "txt" | "pdf" | "json"
            ) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().to_string();
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            let mtime_secs = modified
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            files.push((
                modified,
                json!({
                    "name": name,
                    "format": ext,
                    "size_bytes": meta.len(),
                    "mtime_secs": mtime_secs,
                    "download_url": format!("/download/{name}"),
                }),
            ));
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    files.truncate(200);
    let items: Vec<Value> = files.into_iter().map(|(_, v)| v).collect();
    (
        200,
        json!({
            "ok": true,
            "output_dir": ctx.paths.output_dir.display().to_string(),
            "files": items,
        }),
    )
}

fn handle_doc_options() -> (u16, Value) {
    let sizes: Vec<Value> = DocSize::ALL
        .iter()
        .map(|s| {
            let (w_min, w_max) = s.target_words();
            let (s_min, s_max) = s.target_slides();
            json!({
                "id": s.id(),
                "label": s.label(),
                "description": s.description(),
                "words": [w_min, w_max],
                "slides": [s_min, s_max],
            })
        })
        .collect();
    let styles: Vec<Value> = load_style_guides()
        .iter()
        .map(|g| {
            json!({
                "id": g.id,
                "label": g.label,
                "format": g.format,
                "tone": g.tone,
            })
        })
        .collect();
    (
        200,
        json!({
            "ok": true,
            "sizes": sizes,
            "styles": styles,
        }),
    )
}

fn handle_models_catalog(ctx: &BridgeContext) -> (u16, Value) {
    let catalog = load_models_catalog();
    let installed_models = ctx.llm.list_models(false);
    let local_ggufs = list_local_gguf_basenames(&ctx.llama_server);

    let models_json: Vec<Value> = catalog
        .models
        .iter()
        .map(|m| {
            let mut val = serde_json::to_value(m).unwrap_or_else(|_| json!({}));
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    "installed".to_string(),
                    Value::Bool(is_model_installed(&m.id, &installed_models)),
                );
            }
            val
        })
        .collect();

    (
        200,
        json!({
            "categories": catalog.categories,
            "models": models_json,
            "resources": catalog.resources,
            "hub_resources": catalog.resources,
            "workflows": catalog.workflows,
            "installed_models": installed_models,
            "local_ggufs": local_ggufs,
        }),
    )
}

fn handle_model_download(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, err_json("Invalid JSON body"));
    };
    let model_id = req
        .get("model_id")
        .or_else(|| req.get("model"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if model_id.is_empty() {
        return (400, err_json("Missing 'model_id'"));
    }
    let provider = req
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("auto");

    let llama_server = Arc::clone(&ctx.llama_server);
    let llm = Arc::clone(&ctx.llm);
    let ollama_url = ctx.llm.config().ollama_url.clone();

    match ctx.downloads.start_download(
        model_id,
        provider,
        &ctx.paths.models_dir,
        &ollama_url,
        move |gguf_path| {
            if let Ok(mut mgr) = llama_server.lock() {
                let _ = mgr.switch_model(&gguf_path);
            }
            llm.invalidate_cache();
        },
    ) {
        Ok(status) => (200, json!({ "ok": true, "download": status })),
        Err(err @ (DownloadError::EmptyModelId | DownloadError::NoGgufRepo(_))) => {
            (400, err_json(err.to_string()))
        }
        Err(err) => (500, err_json(err.to_string())),
    }
}

fn extract_query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == key {
            let plus_fixed = v.replace('+', " ");
            return percent_decode(&plus_fixed).or_else(|| Some(plus_fixed));
        }
    }
    None
}

fn handle_model_download_status(query: &str, ctx: &BridgeContext) -> (u16, Value) {
    if let Some(model_id) = extract_query_param(query, "model_id") {
        let trimmed = model_id.trim();
        if !trimmed.is_empty() {
            return match ctx.downloads.get_status(trimmed) {
                Some(st) => (200, json!({ "ok": true, "download": st })),
                None => (
                    404,
                    err_json(format!("No active or recent download for '{trimmed}'")),
                ),
            };
        }
    }
    (
        200,
        json!({
            "ok": true,
            "downloads": ctx.downloads.list_statuses(),
        }),
    )
}

fn handle_model_download_cancel(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, err_json("Invalid JSON body"));
    };
    let model_id = req
        .get("model_id")
        .or_else(|| req.get("model"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if model_id.is_empty() {
        return (400, err_json("Missing 'model_id'"));
    }
    let cancelled = ctx.downloads.cancel(model_id);
    (
        200,
        json!({
            "ok": true,
            "cancelled": cancelled,
            "model_id": model_id,
        }),
    )
}

fn handle_model_activate(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, err_json("Invalid JSON body"));
    };
    let raw_model = req
        .get("model")
        .or_else(|| req.get("model_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if raw_model.is_empty() {
        return (400, err_json("Missing 'model'"));
    }
    if raw_model.contains('\0') || raw_model.contains("..") || raw_model.contains('/') || raw_model.contains('\\') {
        return (400, err_json("Invalid model name"));
    }

    let target_low = raw_model.to_ascii_lowercase();
    let local_ggufs = {
        let Ok(mgr) = ctx.llama_server.lock() else {
            return (500, err_json("Failed to lock llama-server manager"));
        };
        mgr.list_local_ggufs()
    };

    let matched = local_ggufs
        .iter()
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(raw_model))
        })
        .or_else(|| {
            local_ggufs.iter().find(|p| {
                p.file_stem()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(raw_model))
            })
        })
        .or_else(|| {
            local_ggufs.iter().find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.to_ascii_lowercase().contains(&target_low))
            })
        })
        .cloned();

    let Some(gguf_path) = matched else {
        return (
            404,
            err_json(format!("Local GGUF model '{raw_model}' not found in models directory")),
        );
    };

    let started = match ctx.llama_server.lock() {
        Ok(mut mgr) => match mgr.switch_model(&gguf_path) {
            Ok(started) => started,
            Err(err) => return (500, err_json(err.to_string())),
        },
        Err(_) => return (500, err_json("Failed to lock llama-server manager")),
    };
    ctx.llm.invalidate_cache();

    let filename = gguf_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    (
        200,
        json!({
            "ok": true,
            "started": started,
            "active_model": filename,
            "path": gguf_path.to_string_lossy(),
        }),
    )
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
            &err_json("Invalid JSON body").to_string(),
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
            &err_json("Missing 'message' or 'prompt'").to_string(),
            allowed_origin,
        );
    }

    if is_cpu_only_build(&ctx.paths.exec_dir) {
        if let Ok(mut mgr) = ctx.llama_server.lock() {
            if mgr
                .hot_swap_for_role(ModelRole::Chat, &ctx.paths.exec_dir)
                .is_ok()
            {
                ctx.llm.invalidate_cache();
            }
        }
    }

    let opts = build_generate_options_from_json(&req);
    let _ = stream.set_write_timeout(Some(SSE_WRITE_TIMEOUT));
    write_sse_headers(stream, allowed_origin)?;

    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancel_cb = Arc::clone(&cancel_flag);
    let res = ctx
        .llm
        .generate_stream(&prompt, &opts, Some(cancel_flag.as_ref()), |delta| {
            if cancel_cb.load(Ordering::Acquire) || delta.is_empty() {
                return;
            }
            let evt = format!("data: {}\n\n", json!({ "type": "chunk", "delta": delta }));
            if stream.write_all(evt.as_bytes()).is_err() || stream.flush().is_err() {
                cancel_cb.store(true, Ordering::Release);
            }
        });

    if !cancel_flag.load(Ordering::Acquire) {
        let final_evt = match res {
            Ok(full) => format!("data: {}\n\n", json!({ "type": "done", "response": full })),
            Err(err) => {
                let code = llm_error_status(&err);
                format!(
                    "data: {}\n\n",
                    json!({ "type": "error", "code": code, "detail": err.to_string(), "error": err.to_string() })
                )
            }
        };
        let _ = stream.write_all(final_evt.as_bytes());
        let _ = stream.flush();
    }
    Ok(())
}

fn handle_chat(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, err_json("Invalid JSON body"));
    };

    let prompt = req
        .get("message")
        .or_else(|| req.get("prompt"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    if prompt.trim().is_empty() {
        return (400, err_json("Missing 'message' or 'prompt'"));
    }

    if is_cpu_only_build(&ctx.paths.exec_dir) {
        if let Ok(mut mgr) = ctx.llama_server.lock() {
            if mgr
                .hot_swap_for_role(ModelRole::Chat, &ctx.paths.exec_dir)
                .is_ok()
            {
                ctx.llm.invalidate_cache();
            }
        }
    }

    let opts = build_generate_options_from_json(&req);
    match ctx.llm.generate(&prompt, &opts) {
        Ok(reply) => (200, json!({ "response": reply })),
        Err(err) => (llm_error_status(&err), err_json(err.to_string())),
    }
}

fn handle_templates(ctx: &BridgeContext) -> (u16, Value) {
    let word = list_template_names(
        &ctx.paths.templates_dir.join("word"),
        &["dotx", "docx", "docm"],
    );
    let powerpoint = list_template_names(
        &ctx.paths.templates_dir.join("powerpoint"),
        &["potx", "pptx", "potm", "pptm"],
    );
    (200, json!({ "word": word, "powerpoint": powerpoint }))
}

fn extract_template_packages_array(parsed: Value) -> Option<Value> {
    if parsed.is_array() {
        Some(parsed)
    } else {
        parsed.get("packages").filter(|v| v.is_array()).cloned()
    }
}

fn handle_template_packages(ctx: &BridgeContext) -> (u16, Value) {
    let kbin_path = ctx.paths.packages_dir.join("templates_catalog.kbin");
    if let Ok(bytes) = fs::read(&kbin_path) {
        if let Ok(parsed) = decode_json_kbin::<Value>(&bytes) {
            if let Some(arr) = extract_template_packages_array(parsed) {
                return (200, arr);
            }
        }
    }
    let catalog_path = ctx.paths.packages_dir.join("templates_catalog.json");
    if let Ok(raw) = fs::read_to_string(&catalog_path) {
        if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
            if let Some(arr) = extract_template_packages_array(parsed) {
                return (200, arr);
            }
        }
    }
    (200, json!([]))
}

fn list_template_names(dir: &Path, allowed_exts: &[&str]) -> Vec<String> {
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
            let name = p.file_name()?.to_str()?.to_string();
            let low_name = name.to_ascii_lowercase();
            if name.starts_with("~$") || name.starts_with('.') || low_name.starts_with("_temp") {
                return None;
            }
            let ext = p.extension()?.to_str()?.to_ascii_lowercase();
            if !allowed_exts.iter().any(|allowed| *allowed == ext) {
                return None;
            }
            Some(name)
        })
        .collect();
    names.sort();
    names
}

pub(crate) fn resolve_template_file(
    ctx: &BridgeContext,
    format: OfficeFormat,
    raw_tpl: &str,
) -> Result<Option<String>, String> {
    let trimmed = raw_tpl.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.contains('\0')
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return Err("Nombre de plantilla inválido".to_string());
    }

    let (subdir, default_ext, allowed_exts): (&str, &str, &[&str]) = match format {
        OfficeFormat::Docx => ("word", "dotx", &["dotx", "docx", "docm"]),
        OfficeFormat::Pptx => ("powerpoint", "potx", &["potx", "pptx", "potm", "pptm"]),
    };

    let base = ctx.paths.templates_dir.join(subdir);
    if let Ok(canon_base) = fs::canonicalize(&base) {
        let with_default = format!("{trimmed}.{default_ext}");
        for candidate_name in [trimmed, with_default.as_str()] {
            let candidate = canon_base.join(candidate_name);
            if let Ok(canon) = fs::canonicalize(&candidate) {
                if canon.starts_with(&canon_base) && canon.is_file() {
                    return Ok(Some(canon.to_string_lossy().to_string()));
                }
            }
        }
        // Case-insensitive standalone scan
        if let Ok(entries) = fs::read_dir(&canon_base) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let Some(fname) = p.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if fname.eq_ignore_ascii_case(trimmed) || fname.eq_ignore_ascii_case(&with_default) {
                    if let Ok(canon) = fs::canonicalize(&p) {
                        if canon.starts_with(&canon_base) && canon.is_file() {
                            return Ok(Some(canon.to_string_lossy().to_string()));
                        }
                    }
                }
            }
        }
    }

    // Fallback: scan templates/packages/*.zip
    let Ok(pkg_entries) = fs::read_dir(&ctx.paths.packages_dir) else {
        return Ok(None);
    };
    let mut zip_paths: Vec<PathBuf> = pkg_entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
        })
        .collect();
    zip_paths.sort();

    let with_default = format!("{trimmed}.{default_ext}");
    for zip_path in zip_paths {
        let Ok(file) = fs::File::open(&zip_path) else {
            continue;
        };
        let Ok(mut archive) = ZipArchive::new(file) else {
            continue;
        };
        if archive.len() > MAX_ZIP_ENTRIES {
            return Err(format!(
                "Package ZIP '{}' exceeds maximum {} entries",
                zip_path.display(),
                MAX_ZIP_ENTRIES
            ));
        }

        let mut total_uncompressed: u64 = 0;
        let mut matched_idx: Option<usize> = None;
        let mut matched_basename: Option<String> = None;

        for i in 0..archive.len() {
            let entry = archive
                .by_index(i)
                .map_err(|e| format!("Invalid ZIP entry: {e}"))?;
            let entry_name = entry.name().to_string();
            if entry_name.starts_with('/')
                || entry_name.starts_with('\\')
                || entry_name.contains("..")
                || entry_name.contains('\0')
            {
                return Err(format!("Unsafe ZIP entry path '{entry_name}'"));
            }
            total_uncompressed = total_uncompressed.saturating_add(entry.size());
            if total_uncompressed > MAX_ZIP_UNCOMPRESSED_BYTES {
                return Err("Package ZIP exceeds 50 MB decompressed size limit".to_string());
            }
            if entry.is_dir() {
                continue;
            }
            let Some(basename) = Path::new(&entry_name)
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            let ext_ok = Path::new(&basename)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| allowed_exts.iter().any(|a| a.eq_ignore_ascii_case(e)));
            if !ext_ok {
                continue;
            }
            if basename.eq_ignore_ascii_case(trimmed)
                || basename.eq_ignore_ascii_case(&with_default)
            {
                matched_idx = Some(i);
                matched_basename = Some(basename);
            }
        }

        if let (Some(idx), Some(basename)) = (matched_idx, matched_basename) {
            if basename.contains('/') || basename.contains('\\') || basename.contains("..") {
                return Err("Invalid template filename inside package".to_string());
            }
            let entry = archive
                .by_index(idx)
                .map_err(|e| format!("Failed reading ZIP entry: {e}"))?;
            let mut limited = entry.take(MAX_ZIP_UNCOMPRESSED_BYTES + 1);
            let mut bytes = Vec::new();
            limited
                .read_to_end(&mut bytes)
                .map_err(|e| format!("Failed extracting template from ZIP: {e}"))?;
            if bytes.len() as u64 > MAX_ZIP_UNCOMPRESSED_BYTES {
                return Err("Extracted template exceeds 50 MB limit".to_string());
            }

            let cache_sub = ctx.paths.cache_dir.join("templates").join(subdir);
            fs::create_dir_all(&cache_sub).map_err(|e| e.to_string())?;
            let canon_cache_sub = fs::canonicalize(&cache_sub).map_err(|e| e.to_string())?;
            let dest = canon_cache_sub.join(&basename);
            if dest.parent() != Some(canon_cache_sub.as_path()) {
                return Err("Extracted template path escapes cache directory".to_string());
            }
            fs::write(&dest, &bytes).map_err(|e| e.to_string())?;
            return Ok(Some(dest.to_string_lossy().to_string()));
        }
    }

    Ok(None)
}

fn build_generate_options_from_json(req: &Value) -> GenerateOptions {
    let mut opts = GenerateOptions::default();
    opts.model = req
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    opts.system_prompt = req
        .get("system_prompt")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    if let Some(temp) = req.get("temperature").and_then(Value::as_f64) {
        if temp.is_finite() {
            opts.temperature = temp;
        }
    }
    if let Some(top_p) = req.get("top_p").and_then(Value::as_f64) {
        if top_p.is_finite() {
            opts.top_p = Some(top_p);
        }
    }
    if let Some(top_k) = req.get("top_k").and_then(Value::as_u64) {
        if let Ok(v) = u32::try_from(top_k) {
            opts.top_k = Some(v);
        }
    }
    if let Some(rp) = req.get("repeat_penalty").and_then(Value::as_f64) {
        if rp.is_finite() {
            opts.repeat_penalty = Some(rp);
        }
    }
    if let Some(num_ctx) = req.get("num_ctx").and_then(Value::as_u64) {
        if let Ok(v) = u32::try_from(num_ctx) {
            opts.num_ctx = Some(v);
        }
    }
    if let Some(num_predict) = req.get("num_predict").and_then(Value::as_u64) {
        if let Ok(v) = u32::try_from(num_predict) {
            opts.num_predict = v;
        }
    }
    opts
}

fn excel_json_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "title": { "type": "string" },
            "sheets": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "name": { "type": "string" },
                        "headers": { "type": "array", "items": { "type": "string" } },
                        "rows": {
                            "type": "array",
                            "items": { "type": "array" }
                        },
                        "formulas": { "type": "object" }
                    },
                    "required": ["name", "headers", "rows"]
                }
            }
        },
        "required": ["title", "sheets"]
    })
}

fn prepare_office_request(
    req: &mut Value,
    ctx: &BridgeContext,
    format: OfficeFormat,
) -> Result<(PathBuf, bool), (u16, Value)> {
    let default_ext = match format {
        OfficeFormat::Docx => "docx",
        OfficeFormat::Pptx => "pptx",
    };

    let output_path = resolve_request_output_path(req, &ctx.paths, default_ext)
        .map_err(|msg| (path_error_status(&msg), err_json(msg)))?;

    if let Some(tpl_name) = req.get("template").and_then(Value::as_str).map(str::to_string) {
        match resolve_template_file(ctx, format, &tpl_name) {
            Ok(Some(resolved_tpl)) => {
                if let Some(obj) = req.as_object_mut() {
                    obj.insert("template_path".to_string(), Value::String(resolved_tpl));
                }
            }
            Ok(None) => {}
            Err(msg) => return Err((400, err_json(msg))),
        }
    }

    let has_content = match format {
        OfficeFormat::Docx => {
            req.get("content").and_then(Value::as_array).is_some()
                || req.get("content_data").and_then(Value::as_array).is_some()
                || req.get("blocks").and_then(Value::as_array).is_some()
        }
        OfficeFormat::Pptx => {
            req.get("slides").and_then(Value::as_array).is_some()
                || req.get("slides_data").and_then(Value::as_array).is_some()
        }
    };

    if !has_content {
        let topic = req
            .get("topic")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if topic.is_empty() {
            return Err((
                400,
                err_json("Se requiere 'topic' o estructura 'content'/'slides'"),
            ));
        }
    }

    Ok((output_path, has_content))
}

fn attach_pipeline_metadata(result_json: &mut Value, meta: Option<&DocPipelineResult>) {
    let Some(meta) = meta else {
        return;
    };
    if let Some(obj) = result_json.as_object_mut() {
        obj.insert("word_count".to_string(), json!(meta.word_count));
        obj.insert("section_count".to_string(), json!(meta.section_count));
        obj.insert("rag_sources".to_string(), json!(meta.rag_sources));
        obj.insert("style_id".to_string(), json!(meta.style_id));
    }
}

fn generate_office_content_with_llm<F: FnMut(u8, &str)>(
    req: &mut Value,
    ctx: &BridgeContext,
    format: OfficeFormat,
    cancel: Option<&AtomicBool>,
    on_progress: F,
) -> Result<DocPipelineResult, (u16, Value)> {
    let raw_topic = req
        .get("topic")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let is_pptx = matches!(format, OfficeFormat::Pptx);
    let topic = match req
        .get("doc_size")
        .and_then(Value::as_str)
        .and_then(DocSize::from_id)
    {
        Some(size) if !raw_topic.is_empty() => size.apply_to_topic(&raw_topic, is_pptx),
        _ => raw_topic,
    };
    let explicit_template = req
        .get("template")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let template_name = explicit_template.or_else(|| {
        req.get("writing_style")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
            .map(style_template_hint)
    });
    let source_content = req
        .get("source_content")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if is_cpu_only_build(&ctx.paths.exec_dir) {
        if let Ok(mut mgr) = ctx.llama_server.lock() {
            if mgr
                .hot_swap_for_role(ModelRole::Document, &ctx.paths.exec_dir)
                .is_ok()
            {
                ctx.llm.invalidate_cache();
            }
        }
    }

    let opts = build_generate_options_from_json(req);

    let pipeline_res = match format {
        OfficeFormat::Docx => generate_word_document(
            &ctx.llm,
            &topic,
            template_name.as_deref(),
            &source_content,
            &opts,
            cancel,
            on_progress,
        ),
        OfficeFormat::Pptx => generate_pptx_deck(
            &ctx.llm,
            &topic,
            template_name.as_deref(),
            &source_content,
            &opts,
            cancel,
            on_progress,
        ),
    }
    .map_err(|err| {
        (
            llm_error_status(&err),
            err_json(format!("Error generando estructura con LLM: {err}")),
        )
    })?;

    if let Some(obj) = req.as_object_mut() {
        match format {
            OfficeFormat::Docx => {
                let blocks = pipeline_res
                    .payload_value
                    .get("content")
                    .cloned()
                    .unwrap_or_else(|| json!([{ "type": "heading", "text": topic }]));
                obj.insert("content".to_string(), blocks);
            }
            OfficeFormat::Pptx => {
                let slides = pipeline_res
                    .payload_value
                    .get("slides")
                    .cloned()
                    .unwrap_or_else(|| json!([{ "title": topic, "body": "" }]));
                obj.insert("slides".to_string(), slides);
            }
        }
        if !pipeline_res.title.trim().is_empty() && !obj.contains_key("title") {
            obj.insert("title".to_string(), Value::String(pipeline_res.title.clone()));
        }
        if !pipeline_res.subtitle.trim().is_empty() && !obj.contains_key("subtitle") {
            obj.insert(
                "subtitle".to_string(),
                Value::String(pipeline_res.subtitle.clone()),
            );
        }
    }

    Ok(pipeline_res)
}

fn handle_office(body: &[u8], ctx: &BridgeContext, format: OfficeFormat) -> (u16, Value) {
    let Ok(mut req) = serde_json::from_slice::<Value>(body) else {
        return (400, err_json("Invalid JSON body"));
    };

    let (output_path, has_content) = match prepare_office_request(&mut req, ctx, format) {
        Ok(res) => res,
        Err(err_resp) => return err_resp,
    };

    let pipeline_meta = if !has_content {
        match generate_office_content_with_llm(&mut req, ctx, format, None, |_, _| {}) {
            Ok(meta) => Some(meta),
            Err(err_resp) => return err_resp,
        }
    } else {
        None
    };

    let office_req = OfficeRequest {
        format,
        output_path,
        payload: req,
    };

    match ctx.office.generate(&office_req) {
        Ok(resp) => {
            let (status, mut result_json) = office_response_json(&resp);
            if status == 200 {
                attach_pipeline_metadata(&mut result_json, pipeline_meta.as_ref());
            }
            (status, result_json)
        }
        Err(err) => (500, err_json(err.to_string())),
    }
}

fn send_sse_event(stream: &mut TcpStream, payload: &Value) -> std::io::Result<()> {
    let evt = format!("data: {payload}\n\n");
    stream.write_all(evt.as_bytes())?;
    stream.flush()
}

fn handle_office_stream(
    stream: &mut TcpStream,
    body: &[u8],
    ctx: &BridgeContext,
    format: OfficeFormat,
    allowed_origin: Option<&str>,
) -> std::io::Result<()> {
    let Ok(mut req) = serde_json::from_slice::<Value>(body) else {
        return write_json(
            stream,
            400,
            &err_json("Invalid JSON body").to_string(),
            allowed_origin,
        );
    };

    let _ = stream.set_write_timeout(Some(SSE_WRITE_TIMEOUT));
    write_sse_headers(stream, allowed_origin)?;

    let cancel = Arc::new(AtomicBool::new(false));
    if send_sse_event(
        stream,
        &json!({
            "type": "progress",
            "percent": 15,
            "message": "Validando solicitud y plantilla..."
        }),
    )
    .is_err()
    {
        cancel.store(true, Ordering::Relaxed);
        return Ok(());
    }

    let (output_path, has_content) = match prepare_office_request(&mut req, ctx, format) {
        Ok(res) => res,
        Err((code, err_val)) => {
            let detail = err_val
                .get("detail")
                .and_then(Value::as_str)
                .unwrap_or("Error en la solicitud");
            let _ = send_sse_event(
                stream,
                &json!({ "type": "error", "code": code, "detail": detail, "error": detail }),
            );
            return Ok(());
        }
    };

    let pipeline_meta = if !has_content {
        let cancel_cb = Arc::clone(&cancel);
        let res = generate_office_content_with_llm(
            &mut req,
            ctx,
            format,
            Some(cancel.as_ref()),
            |pct, msg| {
                if send_sse_event(
                    stream,
                    &json!({
                        "type": "progress",
                        "percent": pct,
                        "message": msg,
                    }),
                )
                .is_err()
                {
                    cancel_cb.store(true, Ordering::Relaxed);
                }
            },
        );
        match res {
            Ok(meta) => Some(meta),
            Err((code, err_val)) => {
                if !cancel.load(Ordering::Relaxed) {
                    let detail = err_val
                        .get("detail")
                        .and_then(Value::as_str)
                        .unwrap_or("Error generando contenido");
                    let _ = send_sse_event(
                        stream,
                        &json!({ "type": "error", "code": code, "detail": detail, "error": detail }),
                    );
                }
                return Ok(());
            }
        }
    } else {
        if send_sse_event(
            stream,
            &json!({
                "type": "progress",
                "percent": 40,
                "message": "Preparando contenido del documento..."
            }),
        )
        .is_err()
        {
            cancel.store(true, Ordering::Relaxed);
            return Ok(());
        }
        None
    };

    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }

    if send_sse_event(
        stream,
        &json!({
            "type": "progress",
            "percent": if pipeline_meta.is_some() { 95 } else { 75 },
            "message": "Construyendo archivo Office..."
        }),
    )
    .is_err()
    {
        cancel.store(true, Ordering::Relaxed);
        return Ok(());
    }

    let office_req = OfficeRequest {
        format,
        output_path,
        payload: req,
    };

    match ctx.office.generate(&office_req) {
        Ok(resp) => {
            let (status, mut result_json) = office_response_json(&resp);
            if status != 200 {
                let detail = result_json
                    .get("detail")
                    .or_else(|| result_json.get("error"))
                    .and_then(Value::as_str)
                    .unwrap_or("Error generando documento");
                let _ = send_sse_event(
                    stream,
                    &json!({ "type": "error", "code": status, "detail": detail, "error": detail }),
                );
                return Ok(());
            }
            attach_pipeline_metadata(&mut result_json, pipeline_meta.as_ref());
            let _ = send_sse_event(
                stream,
                &json!({
                    "type": "progress",
                    "percent": 100,
                    "message": "Documento completado"
                }),
            );
            let _ = send_sse_event(
                stream,
                &json!({
                    "type": "done",
                    "result": result_json
                }),
            );
        }
        Err(err) => {
            let detail = err.to_string();
            let _ = send_sse_event(
                stream,
                &json!({ "type": "error", "code": 500, "detail": detail, "error": detail }),
            );
        }
    }
    Ok(())
}

fn handle_excel(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, err_json("Invalid JSON body"));
    };

    let output_path = match resolve_request_output_path(&req, &ctx.paths, "xlsx") {
        Ok(p) => p,
        Err(msg) => return (path_error_status(&msg), err_json(msg)),
    };

    let candidate = req
        .get("snapshot")
        .or_else(|| req.get("payload"))
        .unwrap_or(&req);

    let snapshot_value = if candidate.get("sheets").and_then(Value::as_array).is_some() {
        candidate.clone()
    } else {
        let topic = req
            .get("topic")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if topic.is_empty() {
            return (
                400,
                err_json("Excel request must include a 'sheets' array or 'topic'"),
            );
        }
        let source_content = req
            .get("source_content")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let prompt = format!(
            "Genera un libro Excel (.xlsx) en JSON estricto sobre: {topic}.\n\
             Esquema exacto: {{\"title\":\"Título\",\"sheets\":[{{\"id\":\"sheet_0\",\"name\":\"Hoja1\",\"headers\":[\"Col A\",\"Col B\"],\"rows\":[[\"Dato\",10]],\"formulas\":{{\"C2\":\"=B2*2\"}}}}]}}.\n\
             Usa números JSON para valores numéricos, fórmulas empezando por '=' y nombres de hoja <= 31 caracteres.{}\n\
             Responde únicamente con JSON válido.",
            if source_content.is_empty() {
                String::new()
            } else {
                format!("\nDatos de referencia:\n{source_content}")
            }
        );
        let mut opts = build_generate_options_from_json(&req);
        opts.json_schema = Some(excel_json_schema());
        match ctx.llm.generate_json(&prompt, &opts) {
            Ok(val) => val,
            Err(err) => {
                return (
                    llm_error_status(&err),
                    err_json(format!("Error generando Excel con LLM: {err}")),
                );
            }
        }
    };

    let mut snapshot: XlsxSnapshot = match serde_json::from_value(snapshot_value) {
        Ok(s) => s,
        Err(err) => {
            return (
                400,
                err_json(format!("Invalid XlsxSnapshot payload: {err}")),
            )
        }
    };
    for (i, sheet) in snapshot.sheets.iter_mut().enumerate() {
        if sheet.id.trim().is_empty() {
            sheet.id = format!("sheet_{i}");
        }
    }

    match write_xlsx(&output_path, &snapshot) {
        Ok(written) => {
            let resp = OfficeResponse {
                ok: true,
                path: Some(written.to_string_lossy().to_string()),
                error: None,
            };
            office_response_json(&resp)
        }
        Err(err) => (500, err_json(err.to_string())),
    }
}

fn handle_inspect(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, err_json("Invalid JSON body"));
    };

    let raw_path = req
        .get("path")
        .or_else(|| req.get("file_path"))
        .or_else(|| req.get("output_path"))
        .or_else(|| req.get("filename"))
        .and_then(Value::as_str);

    let Some(raw_path) = raw_path else {
        return (400, err_json("Missing 'path' or 'file_path'"));
    };

    let resolved = match resolve_contained_read_path(
        raw_path,
        &[&ctx.paths.output_dir, &ctx.paths.archivos_dir],
    ) {
        Ok(p) => p,
        Err(msg) => return (path_error_status(&msg), err_json(msg)),
    };

    match ctx.office.inspect(&resolved) {
        Ok(snapshot) => match serde_json::to_value(&snapshot) {
            Ok(val) => (200, val),
            Err(err) => (500, err_json(err.to_string())),
        },
        Err(err) => (500, err_json(err.to_string())),
    }
}

fn handle_save_snapshot(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, err_json("Invalid JSON body"));
    };

    let snapshot_val = req.get("snapshot").unwrap_or(&req);
    let mut snapshot: OfficeSnapshot = match serde_json::from_value(snapshot_val.clone()) {
        Ok(s) => s,
        Err(err) => {
            return (
                400,
                err_json(format!("Invalid OfficeSnapshot: {err}")),
            )
        }
    };
    snapshot.ensure_ids();

    let default_ext = snapshot.format_name();
    let output_path = match resolve_request_output_path(&req, &ctx.paths, default_ext) {
        Ok(p) => p,
        Err(msg) => return (path_error_status(&msg), err_json(msg)),
    };

    match ctx.office.save_snapshot(&output_path, &snapshot) {
        Ok(resp) => office_response_json(&resp),
        Err(err) => (500, err_json(err.to_string())),
    }
}

fn handle_patch_element(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, err_json("Invalid JSON body"));
    };

    let raw_path = req
        .get("path")
        .or_else(|| req.get("file_path"))
        .or_else(|| req.get("output_path"))
        .or_else(|| req.get("filename"))
        .and_then(Value::as_str);

    let Some(raw_path) = raw_path else {
        return (400, err_json("Missing 'path' or 'file_path'"));
    };

    let target_id = req
        .get("target_id")
        .or_else(|| req.get("targetId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let Some(target_id) = target_id else {
        return (400, err_json("Missing 'target_id'"));
    };

    let Some(patch) = req.get("patch").cloned() else {
        return (400, err_json("Missing 'patch' JSON object"));
    };

    let resolved = match resolve_contained_read_path(
        raw_path,
        &[&ctx.paths.output_dir, &ctx.paths.archivos_dir],
    ) {
        Ok(p) => p,
        Err(msg) => return (path_error_status(&msg), err_json(msg)),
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
        Err(err) => (500, err_json(err.to_string())),
    }
}

fn has_valid_image_magic(ext: &str, bytes: &[u8]) -> bool {
    match ext {
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" | "jpeg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "webp" => bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        _ => false,
    }
}

fn handle_upload_asset(body: &[u8], ctx: &BridgeContext) -> (u16, Value) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (400, err_json("Invalid JSON body"));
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
        return (400, err_json("Missing 'data_base64'"));
    }

    let ext = Path::new(raw_filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
        return (
            400,
            err_json("Unsupported image format. Allowed: .png, .jpg, .jpeg, .webp"),
        );
    }

    let b64_payload = raw_b64
        .split_once(',')
        .map(|(_, rhs)| rhs)
        .unwrap_or(raw_b64);
    let Ok(bytes) = decode_base64(b64_payload) else {
        return (400, err_json("Invalid base64 image data"));
    };

    if bytes.is_empty() || bytes.len() > MAX_ASSET_BYTES {
        return (
            400,
            err_json("Image size must be between 1 byte and 15 MB"),
        );
    }

    if !has_valid_image_magic(&ext, &bytes) {
        return (
            400,
            err_json(format!(
                "Image magic bytes do not match declared '.{ext}' format"
            )),
        );
    }

    let preview_dir = ctx.paths.cache_dir.join("preview_assets");
    if let Err(err) = fs::create_dir_all(&preview_dir) {
        return (500, err_json(err.to_string()));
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
        return (500, err_json(err.to_string()));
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

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn extract_multipart_boundary(content_type: Option<&str>) -> Option<String> {
    let ct = content_type?;
    if !ct.to_ascii_lowercase().contains("multipart/form-data") {
        return None;
    }
    for param in ct.split(';').skip(1) {
        let trimmed = param.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim().eq_ignore_ascii_case("boundary") {
                let val = v.trim().trim_matches('"').trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

fn extract_disposition_attr(header_line: &str, attr: &str) -> Option<String> {
    let lower = header_line.to_ascii_lowercase();
    let needle = format!("{attr}=");
    let mut offset = 0usize;
    while let Some(pos) = lower[offset..].find(&needle) {
        let idx = offset + pos;
        let prev_ok = idx == 0
            || matches!(
                lower.as_bytes()[idx - 1],
                b';' | b' ' | b'\t'
            );
        if prev_ok {
            let val_start = idx + needle.len();
            let rest = &header_line[val_start..];
            if let Some(quoted) = rest.strip_prefix('"') {
                if let Some(end_q) = quoted.find('"') {
                    return Some(quoted[..end_q].to_string());
                }
            } else {
                let end = rest.find(';').unwrap_or(rest.len());
                return Some(rest[..end].trim().to_string());
            }
        }
        offset = idx + needle.len();
    }
    None
}

fn parse_multipart_file_part<'a>(
    body: &'a [u8],
    boundary: &str,
) -> Option<(String, &'a [u8])> {
    let delim = format!("--{boundary}").into_bytes();
    let mut cursor = find_subslice(body, &delim)?;
    let mut fallback: Option<(String, &'a [u8])> = None;

    while cursor < body.len() {
        let after_delim = cursor + delim.len();
        if after_delim >= body.len() {
            break;
        }
        if body[after_delim..].starts_with(b"--") {
            break;
        }
        let part_start = if body[after_delim..].starts_with(b"\r\n") {
            after_delim + 2
        } else if body[after_delim..].starts_with(b"\n") {
            after_delim + 1
        } else {
            break;
        };

        let rest = &body[part_start..];
        let next_rel = find_subslice(rest, &delim)?;
        let raw_part = &rest[..next_rel];
        cursor = part_start + next_rel;

        let (hdr_end, sep_len) = if let Some(p) = find_subslice(raw_part, b"\r\n\r\n") {
            (p, 4)
        } else if let Some(p) = find_subslice(raw_part, b"\n\n") {
            (p, 2)
        } else {
            continue;
        };

        let headers_text = String::from_utf8_lossy(&raw_part[..hdr_end]);
        let mut payload = &raw_part[hdr_end + sep_len..];
        if payload.ends_with(b"\r\n") {
            payload = &payload[..payload.len() - 2];
        } else if payload.ends_with(b"\n") {
            payload = &payload[..payload.len() - 1];
        }

        let mut field_name: Option<String> = None;
        let mut filename: Option<String> = None;
        for line in headers_text.lines() {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-disposition") {
                    field_name = extract_disposition_attr(v, "name");
                    filename = extract_disposition_attr(v, "filename");
                }
            }
        }

        if let Some(fname) = filename.filter(|f| !f.trim().is_empty()) {
            if field_name.as_deref() == Some("file") {
                return Some((fname, payload));
            }
            if fallback.is_none() {
                fallback = Some((fname, payload));
            }
        }
    }

    fallback
}

fn handle_file_upload(
    body: &[u8],
    content_type: Option<&str>,
    ctx: &BridgeContext,
) -> (u16, Value) {
    let Some(boundary) = extract_multipart_boundary(content_type) else {
        return (
            400,
            err_json("Expected multipart/form-data Content-Type with boundary"),
        );
    };
    let Some((filename, file_bytes)) = parse_multipart_file_part(body, &boundary) else {
        return (400, err_json("Missing uploaded 'file' field"));
    };

    match ingest_bytes(&filename, file_bytes, &ctx.paths.archivos_dir) {
        Ok(ingested) => (
            200,
            json!({
                "success": true,
                "filename": ingested.filename,
                "stored_path": ingested.saved_path.to_string_lossy(),
                "text_content": ingested.text_content,
                "file_type": ingested.file_type,
            }),
        ),
        Err(err) => (400, err_json(err.to_string())),
    }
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

fn serve_package_download(
    stream: &mut TcpStream,
    ctx: &BridgeContext,
    raw_filename: &str,
    allowed_origin: Option<&str>,
) -> std::io::Result<()> {
    serve_contained_file(
        stream,
        &ctx.paths.packages_dir,
        raw_filename,
        true,
        allowed_origin,
    )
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
            &err_json("Invalid filename").to_string(),
            allowed_origin,
        );
    };

    let Ok(canon_root) = fs::canonicalize(root_dir) else {
        return write_json(
            stream,
            404,
            &err_json("Asset not found").to_string(),
            allowed_origin,
        );
    };

    let candidate = canon_root.join(&filename);
    let Ok(canon_target) = fs::canonicalize(&candidate) else {
        return write_json(
            stream,
            404,
            &err_json("File not found").to_string(),
            allowed_origin,
        );
    };

    if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
        return write_json(
            stream,
            403,
            &err_json("Access denied").to_string(),
            allowed_origin,
        );
    }

    let Ok(bytes) = fs::read(&canon_target) else {
        return write_json(
            stream,
            500,
            &err_json("Failed to read file").to_string(),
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
        let msg = resp
            .error
            .clone()
            .unwrap_or_else(|| "Office generation error".to_string());
        return (500, err_json(msg));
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

fn err_json(msg: impl Into<String>) -> Value {
    let s = msg.into();
    json!({
        "ok": false,
        "error": s,
        "detail": s,
    })
}

fn llm_error_status(err: &LlmError) -> u16 {
    match err {
        LlmError::NoModelAvailable => NO_MODEL_ERROR_CODE,
        _ => 500,
    }
}

fn path_error_status(msg: &str) -> u16 {
    if msg.contains("Access denied") || msg.contains("Path traversal") {
        403
    } else {
        400
    }
}

fn has_parent_dir_component(p: &Path) -> bool {
    p.components()
        .any(|c| matches!(c, Component::ParentDir))
}

pub(crate) fn resolve_contained_write_path(raw: &str, root: &Path) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("Invalid output path".to_string());
    }
    let p = Path::new(trimmed);
    if has_parent_dir_component(p) {
        return Err("Path traversal ('..') is not allowed".to_string());
    }

    fs::create_dir_all(root)
        .map_err(|e| format!("Failed to prepare output directory: {e}"))?;
    let canon_root = fs::canonicalize(root)
        .map_err(|e| format!("Invalid output root directory: {e}"))?;

    let candidate = if p.is_absolute() {
        p.to_path_buf()
    } else {
        canon_root.join(p)
    };
    if has_parent_dir_component(&candidate) {
        return Err("Path traversal ('..') is not allowed".to_string());
    }

    if fs::symlink_metadata(&candidate).is_ok() {
        let canon_target = fs::canonicalize(&candidate)
            .map_err(|_| "Access denied: invalid or dangling symlink".to_string())?;
        if !canon_target.starts_with(&canon_root) || canon_target == canon_root {
            return Err("Access denied: path escapes output directory".to_string());
        }
        return Ok(canon_target);
    }

    let mut tail: Vec<OsString> = Vec::new();
    let mut cur = candidate.as_path();
    while fs::symlink_metadata(cur).is_err() {
        let Some(name) = cur.file_name() else {
            return Err("Access denied: invalid output path".to_string());
        };
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            return Err("Access denied: invalid output path".to_string());
        };
        cur = parent;
    }

    let canon_anc = fs::canonicalize(cur)
        .map_err(|_| "Access denied: invalid ancestor directory".to_string())?;
    if !canon_anc.starts_with(&canon_root) {
        return Err("Access denied: path escapes output directory".to_string());
    }

    let mut resolved = canon_anc;
    for comp in tail.into_iter().rev() {
        resolved.push(comp);
    }
    if resolved == canon_root || resolved.file_name().is_none() {
        return Err("Invalid output file path".to_string());
    }
    Ok(resolved)
}

pub(crate) fn resolve_contained_read_path(raw: &str, roots: &[&Path]) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("Invalid file path".to_string());
    }
    let p = Path::new(trimmed);
    if has_parent_dir_component(p) {
        return Err("Path traversal ('..') is not allowed".to_string());
    }

    let canon_roots: Vec<PathBuf> = roots
        .iter()
        .filter_map(|r| fs::canonicalize(r).ok())
        .collect();
    if canon_roots.is_empty() {
        return Err("No readable directories available".to_string());
    }

    if p.is_absolute() {
        let canon = fs::canonicalize(p)
            .map_err(|_| "Access denied: file not found or outside allowed directories".to_string())?;
        if canon_roots.iter().any(|r| canon.starts_with(r)) && canon.is_file() {
            return Ok(canon);
        }
        return Err("Access denied: path outside allowed directories".to_string());
    }

    for canon_root in &canon_roots {
        let candidate = canon_root.join(p);
        if let Ok(canon) = fs::canonicalize(&candidate) {
            if canon.starts_with(canon_root) && canon.is_file() {
                return Ok(canon);
            }
        }
    }

    Err("File not found in allowed directories".to_string())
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
        return resolve_contained_write_path(raw_out, &paths.output_dir);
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
    resolve_contained_write_path(&file_name, &paths.output_dir)
}

pub(crate) fn sanitize_single_segment(raw: &str) -> Option<String> {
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
        "zip" => "application/zip",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "dotx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.template",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "potx" => "application/vnd.openxmlformats-officedocument.presentationml.template",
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
        418 => "I'm a Teapot",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    }
}

fn is_allowed_local_origin(origin: &str, sec_fetch_site: Option<&str>) -> bool {
    let trimmed = origin.trim();
    if trimmed.eq_ignore_ascii_case("null") {
        return sec_fetch_site == Some("same-origin");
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
                if !port_str.is_empty()
                    && port_str.bytes().all(|b| b.is_ascii_digit())
                    && port_str.parse::<u16>().is_ok_and(|p| p >= 1)
                {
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
                 Access-Control-Allow-Methods: GET, POST, PUT, DELETE, OPTIONS\r\n\
                 Access-Control-Allow-Headers: Content-Type, Authorization\r\n"
            )
        }
        None => "Vary: Origin\r\n".to_string(),
    }
}

fn write_sse_headers(
    stream: &mut TcpStream,
    allowed_origin: Option<&str>,
) -> std::io::Result<()> {
    let cors = cors_origin_headers(allowed_origin);
    let header = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/event-stream; charset=utf-8\r\n\
         Cache-Control: no-cache\r\n\
         {cors}\
         Connection: close\r\n\r\n"
    );
    stream.write_all(header.as_bytes())?;
    stream.flush()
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
    use super::*;
    use kofu_core::{encode_json_kbin, LlamaServerConfig, LlmConfig};
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn make_test_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("kofu_tauri_test_{tag}_{stamp}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_test_context(root: &Path) -> BridgeContext {
        let base_dir = root.join("base");
        let exec_dir = root.join("exec");
        fs::create_dir_all(&base_dir).unwrap();
        fs::create_dir_all(&exec_dir).unwrap();
        let mut paths = KofuPaths::from_dirs(base_dir.clone(), exec_dir.clone());
        paths.templates_dir = base_dir.join("templates");
        paths.packages_dir = paths.templates_dir.join("packages");
        paths.output_dir = root.join("output");
        paths.archivos_dir = root.join("archivos");
        paths.cache_dir = root.join(".kofu_cache");
        paths.models_dir = root.join("models");
        paths.ensure_dirs().unwrap();
        fs::create_dir_all(paths.templates_dir.join("word")).unwrap();
        fs::create_dir_all(paths.templates_dir.join("powerpoint")).unwrap();
        fs::create_dir_all(&paths.packages_dir).unwrap();

        let llama_mgr = LlamaServerManager::new(LlamaServerConfig::new(
            paths.bin_dir.clone(),
            paths.models_dir.clone(),
        ));
        let llama_state = llama_mgr.state();
        let mut llm_cfg = LlmConfig::default();
        llm_cfg.ollama_url = "http://127.0.0.1:9".to_string();
        llm_cfg.llama_server_url = "http://127.0.0.1:9".to_string();
        let llm = Arc::new(LlmClient::with_llama_state(llm_cfg, llama_state));
        let office = Arc::new(OfficeBridge::from_paths(&paths));

        BridgeContext {
            paths,
            llm,
            office,
            llama_server: Arc::new(Mutex::new(llama_mgr)),
            downloads: Arc::new(DownloadManager::new()),
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            on_shutdown: None,
        }
    }

    fn send_raw_http(port: u16, req: &[u8]) -> (u16, String, Vec<u8>) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.write_all(req).unwrap();
        stream.flush().unwrap();
        let mut resp = Vec::new();
        let _ = stream.read_to_end(&mut resp);
        let split_pos = resp
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .unwrap_or(resp.len());
        let header_str = String::from_utf8_lossy(&resp[..split_pos]).to_string();
        let body = if split_pos + 4 <= resp.len() {
            resp[split_pos + 4..].to_vec()
        } else {
            Vec::new()
        };
        let status = header_str
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        (status, header_str, body)
    }

    #[test]
    fn test_tauri_and_local_origins() {
        assert!(is_allowed_local_origin("tauri://localhost", Some("cross-site")));
        assert!(is_allowed_local_origin("http://tauri.localhost", Some("cross-site")));
        assert!(is_allowed_local_origin("https://tauri.localhost", Some("cross-site")));
        assert!(is_allowed_local_origin("http://127.0.0.1:8000", Some("cross-site")));
        assert!(is_allowed_local_origin("http://localhost:5173", Some("cross-site")));
        assert!(!is_allowed_local_origin("http://localhost:0", None));
        assert!(!is_allowed_local_origin("http://localhost:99999", None));
        assert!(!is_allowed_local_origin("http://localhost:+80", None));
        assert!(is_allowed_local_origin("null", Some("same-origin")));
        assert!(!is_allowed_local_origin("null", None));
        assert!(!is_allowed_local_origin("null", Some("none")));
        assert!(!is_allowed_local_origin("null", Some("cross-site")));
        assert!(!is_allowed_local_origin("https://evil.com", None));
        assert!(!is_allowed_local_origin("http://localhost.evil.com", None));
    }

    #[test]
    fn test_path_containment_helpers() {
        let root = make_test_dir("path_contain");
        let ctx = make_test_context(&root);

        assert!(resolve_contained_write_path("../../evil.xlsx", &ctx.paths.output_dir).is_err());
        assert!(resolve_contained_write_path("/tmp/outside_kofu.xlsx", &ctx.paths.output_dir).is_err());
        assert!(resolve_contained_write_path("a\0b.xlsx", &ctx.paths.output_dir).is_err());
        let ok_write = resolve_contained_write_path("sub/report.xlsx", &ctx.paths.output_dir).unwrap();
        assert!(ok_write.starts_with(fs::canonicalize(&ctx.paths.output_dir).unwrap()));

        // Read containment must only permit output_dir and archivos_dir (NOT base_dir)
        let base_secret = ctx.paths.base_dir.join("secret.docx");
        fs::write(&base_secret, b"PK\x03\x04test").unwrap();
        assert!(resolve_contained_read_path(
            base_secret.to_str().unwrap(),
            &[&ctx.paths.output_dir, &ctx.paths.archivos_dir],
        )
        .is_err());
        assert!(resolve_contained_read_path(
            "secret.docx",
            &[&ctx.paths.output_dir, &ctx.paths.archivos_dir],
        )
        .is_err());

        let archivo_ok = ctx.paths.archivos_dir.join("input.docx");
        fs::write(&archivo_ok, b"PK\x03\x04ok").unwrap();
        let resolved = resolve_contained_read_path(
            "input.docx",
            &[&ctx.paths.output_dir, &ctx.paths.archivos_dir],
        )
        .unwrap();
        assert_eq!(resolved, fs::canonicalize(&archivo_ok).unwrap());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_http_bridge_security_and_endpoints() {
        let root = make_test_dir("bridge_e2e");
        let ctx = make_test_context(&root);

        // Seed packages catalog & zip
        let catalog_json = json!([
            {
                "filename": "PackTest.zip",
                "title": "Pack Test",
                "template_count": 1,
                "items": [{ "type": "word", "filename": "APA7_Ensayo_Academico.dotx" }]
            }
        ]);
        fs::write(
            ctx.paths.packages_dir.join("templates_catalog.json"),
            catalog_json.to_string(),
        )
        .unwrap();

        let pkg_zip = ctx.paths.packages_dir.join("PackTest.zip");
        {
            let f = fs::File::create(&pkg_zip).unwrap();
            let mut zw = ZipWriter::new(f);
            zw.start_file("word/APA7_Ensayo_Academico.dotx", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"PK\x03\x04dummy_dotx").unwrap();
            zw.finish().unwrap();
        }

        let port = start_server(ctx.clone(), 0);
        assert_ne!(port, 0);

        // 1. CSRF: Origin: null without Sec-Fetch-Site: same-origin -> 403
        let csrf_block = format!(
            "POST /chat HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: null\r\nContent-Length: 2\r\n\r\n{{}}"
        );
        let (st, _, _) = send_raw_http(port, csrf_block.as_bytes());
        assert_eq!(st, 403);

        let csrf_none = format!(
            "POST /chat HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: null\r\nSec-Fetch-Site: none\r\nContent-Length: 2\r\n\r\n{{}}"
        );
        let (st, _, _) = send_raw_http(port, csrf_none.as_bytes());
        assert_eq!(st, 403);

        // 2. WebKitGTK rule: tauri://localhost + Sec-Fetch-Site: cross-site allowed
        let tauri_req = format!(
            "POST /chat HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: tauri://localhost\r\nSec-Fetch-Site: cross-site\r\nContent-Length: 2\r\n\r\n{{}}"
        );
        let (st, hdr, _) = send_raw_http(port, tauri_req.as_bytes());
        assert_eq!(st, 400); // passed CSRF, failed validation on empty JSON
        assert!(hdr.contains("Access-Control-Allow-Origin: tauri://localhost"));
        assert!(hdr.contains("GET, POST, PUT, DELETE, OPTIONS"));

        // 3. Forged PNG magic bytes -> 400
        let forged_body = json!({
            "filename": "fake.png",
            "data_base64": "aGVsbG8=" // "hello"
        })
        .to_string();
        let forged_req = format!(
            "POST /office/upload-asset HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{forged_body}",
            forged_body.len()
        );
        let (st, _, _) = send_raw_http(port, forged_req.as_bytes());
        assert_eq!(st, 400);

        // 4. Path traversal blocked on /office/inspect & /office/excel
        let trav_body = json!({ "path": "../../etc/passwd" }).to_string();
        let trav_req = format!(
            "POST /office/inspect HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{trav_body}",
            trav_body.len()
        );
        let (st, _, _) = send_raw_http(port, trav_req.as_bytes());
        assert!(st == 403 || st == 400);

        // 5. /templates/packages returns raw JSON array
        let pkg_req = format!("GET /templates/packages HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        let (st, _, body) = send_raw_http(port, pkg_req.as_bytes());
        assert_eq!(st, 200);
        let parsed: Value = serde_json::from_slice(&body).unwrap();
        assert!(parsed.is_array());
        assert_eq!(parsed[0]["filename"], "PackTest.zip");

        // 6. /templates/packages/download/PackTest.zip serves zip
        let dl_req = format!(
            "GET /templates/packages/download/PackTest.zip HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
        );
        let (st, _, body) = send_raw_http(port, dl_req.as_bytes());
        assert_eq!(st, 200);
        assert!(body.starts_with(b"PK\x03\x04"));

        // 7. /models/catalog returns catalog + installed_models + local_ggufs
        let cat_req = format!("GET /models/catalog HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        let (st, _, body) = send_raw_http(port, cat_req.as_bytes());
        assert_eq!(st, 200);
        let cat_val: Value = serde_json::from_slice(&body).unwrap();
        assert!(cat_val["models"].as_array().is_some_and(|m| !m.is_empty()));
        assert!(cat_val["installed_models"].is_array());
        assert!(cat_val["local_ggufs"].is_array());
        assert!(cat_val["models"][0]["installed"].is_boolean());

        // 8. /files/upload multipart
        let boundary = "----KofuBoundary123";
        let mp_body = format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"file\"; filename=\"notas.txt\"\r\n\
             Content-Type: text/plain\r\n\r\n\
             Hola desde Kofu multipart\r\n\
             --{boundary}--\r\n"
        );
        let mp_req = format!(
            "POST /files/upload HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\n\r\n{mp_body}",
            mp_body.len()
        );
        let (st, _, body) = send_raw_http(port, mp_req.as_bytes());
        assert_eq!(st, 200);
        let up_val: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(up_val["success"], true);
        assert_eq!(up_val["filename"], "notas.txt");
        assert!(up_val["text_content"]
            .as_str()
            .unwrap()
            .contains("Hola desde Kofu multipart"));

        // 9. /office/excel round-trip + chunked transfer-encoding
        let xl_body = json!({
            "filename": "ventas_test.xlsx",
            "sheets": [
                {
                    "id": "sheet_0",
                    "name": "Resumen",
                    "headers": ["Producto", "Total"],
                    "rows": [["Laptop", 1500]],
                    "formulas": {}
                }
            ]
        })
        .to_string();
        let chunked_payload = format!("{:x}\r\n{xl_body}\r\n0\r\n\r\n", xl_body.len());
        let xl_req = format!(
            "POST /office/excel HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{chunked_payload}"
        );
        let (st, _, body) = send_raw_http(port, xl_req.as_bytes());
        assert_eq!(st, 200);
        let xl_val: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(xl_val["ok"], true);
        assert_eq!(xl_val["filename"], "ventas_test.xlsx");

        // Inspect generated Excel
        let insp_body = json!({ "path": "ventas_test.xlsx" }).to_string();
        let insp_req = format!(
            "POST /office/inspect HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{insp_body}",
            insp_body.len()
        );
        let (st, _, body) = send_raw_http(port, insp_req.as_bytes());
        assert_eq!(st, 200);
        let insp_val: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(insp_val["format"], "xlsx");
        assert_eq!(insp_val["sheets"][0]["rows"][0][0], "Laptop");

        // 10. resolve_template_file extracts from ZIP into cache & blocks unsafe names
        assert!(resolve_template_file(&ctx, OfficeFormat::Docx, "../evil.dotx").is_err());
        let resolved_tpl =
            resolve_template_file(&ctx, OfficeFormat::Docx, "APA7_Ensayo_Academico.dotx")
                .unwrap()
                .expect("should extract template from PackTest.zip");
        assert!(Path::new(&resolved_tpl).is_file());
        assert_eq!(
            fs::read(&resolved_tpl).unwrap(),
            b"PK\x03\x04dummy_dotx"
        );

        // 11. /health, /ollama/models, /templates filtering (~$, ., _temp)
        fs::write(ctx.paths.templates_dir.join("word").join("Formal.dotx"), b"w1").unwrap();
        fs::write(ctx.paths.templates_dir.join("word").join("~$Formal.dotx"), b"lock").unwrap();
        fs::write(ctx.paths.templates_dir.join("word").join(".hidden.dotx"), b"hid").unwrap();
        fs::write(ctx.paths.templates_dir.join("word").join("_temp_draft.docx"), b"tmp").unwrap();
        fs::write(ctx.paths.templates_dir.join("powerpoint").join("Deck.potm"), b"p1").unwrap();

        let (st, _, body) = send_raw_http(
            port,
            format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes(),
        );
        assert_eq!(st, 200);
        let h_val: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(h_val["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(h_val["active_engine"], "none");
        assert!(h_val["local_ggufs"].is_array());
        assert!(h_val["models"].is_array());

        let (st, _, body) = send_raw_http(
            port,
            format!("GET /ollama/models HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes(),
        );
        assert_eq!(st, 200);
        let om_val: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(om_val["active_engine"], "none");
        assert!(om_val["local_ggufs"].is_array());

        let (st, _, body) = send_raw_http(
            port,
            format!("GET /templates HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes(),
        );
        assert_eq!(st, 200);
        let tpl_val: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(tpl_val["word"], json!(["Formal.dotx"]));
        assert_eq!(tpl_val["powerpoint"], json!(["Deck.potm"]));

        // 12. Model download status/cancel/activate & validation errors
        let (st, _, body) = send_raw_http(
            port,
            format!("GET /models/download/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n")
                .as_bytes(),
        );
        assert_eq!(st, 200);
        let st_val: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(st_val["ok"], true);
        assert!(st_val["downloads"].is_array());

        let (st, _, _) = send_raw_http(
            port,
            format!("GET /models/download/status?model_id=missing HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n")
                .as_bytes(),
        );
        assert_eq!(st, 404);

        let dl_bad = json!({ "model_id": "unknown-no-repo", "provider": "gguf" }).to_string();
        let (st, _, body) = send_raw_http(
            port,
            format!(
                "POST /models/download HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\n\r\n{dl_bad}",
                dl_bad.len()
            )
            .as_bytes(),
        );
        assert_eq!(st, 400);
        let dl_err: Value = serde_json::from_slice(&body).unwrap();
        assert!(dl_err["detail"].is_string());

        let act_missing = json!({ "model": "nonexistent.gguf" }).to_string();
        let (st, _, _) = send_raw_http(
            port,
            format!(
                "POST /models/activate HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\n\r\n{act_missing}",
                act_missing.len()
            )
            .as_bytes(),
        );
        assert_eq!(st, 404);

        // 13. Origin: null with Sec-Fetch-Site: same-origin allowed, oversized header -> 431
        let same_orig_body = json!({ "model_id": "x" }).to_string();
        let (st, hdr, _) = send_raw_http(
            port,
            format!(
                "POST /models/download/cancel HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: null\r\nSec-Fetch-Site: same-origin\r\nContent-Length: {}\r\n\r\n{same_orig_body}",
                same_orig_body.len()
            )
            .as_bytes(),
        );
        assert_eq!(st, 200);
        assert!(hdr.contains("Access-Control-Allow-Origin: null"));

        let big_hdr = "X-Big: ".to_string() + &"a".repeat(MAX_HEADER_LINE_BYTES + 128);
        let (st, _, _) = send_raw_http(
            port,
            format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{big_hdr}\r\n\r\n")
                .as_bytes(),
        );
        assert_eq!(st, 431);

        // 14. /office/excel with topic when no LLM -> 418 with detail + error; /office/word/stream validation SSE
        let xl_topic = json!({ "topic": "Presupuesto Q1" }).to_string();
        let (st, _, body) = send_raw_http(
            port,
            format!(
                "POST /office/excel HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\n\r\n{xl_topic}",
                xl_topic.len()
            )
            .as_bytes(),
        );
        assert_eq!(st, 418);
        let xl_err: Value = serde_json::from_slice(&body).unwrap();
        assert!(xl_err["detail"].is_string());
        assert!(xl_err["error"].is_string());

        let (st, hdr, body) = send_raw_http(
            port,
            format!(
                "POST /office/word/stream HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 2\r\n\r\n{{}}"
            )
            .as_bytes(),
        );
        assert_eq!(st, 200);
        assert!(hdr.contains("text/event-stream"));
        let sse_text = String::from_utf8_lossy(&body);
        assert!(sse_text.contains("\"percent\":15"));
        assert!(sse_text.contains("\"type\":\"error\""));
        assert!(sse_text.contains("\"code\":400"));

        // Shutdown clean
        let shut_req = format!("POST /system/shutdown HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\n\r\n");
        let (st, _, _) = send_raw_http(port, shut_req.as_bytes());
        assert_eq!(st, 200);
        assert!(ctx.shutdown_flag.load(Ordering::Acquire));

        let _ = fs::remove_dir_all(&root);
    }

    fn spawn_mock_llm_server<F>(handler: F) -> (String, Arc<AtomicBool>)
    where
        F: Fn(&str, &str, &str) -> (u16, &'static str, Vec<u8>) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let handler = Arc::new(handler);

        listener.set_nonblocking(true).unwrap();
        thread::spawn(move || {
            while !stop_clone.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let h = Arc::clone(&handler);
                        thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let mut reader = BufReader::new(stream.try_clone().unwrap());
                            let mut req_line = String::new();
                            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                                return;
                            }
                            let mut parts = req_line.split_whitespace();
                            let method = parts.next().unwrap_or("GET").to_string();
                            let path = parts.next().unwrap_or("/").to_string();

                            let mut content_len = 0usize;
                            loop {
                                let mut line = String::new();
                                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                    break;
                                }
                                if line.trim().is_empty() {
                                    break;
                                }
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                            let mut body_buf = vec![0u8; content_len];
                            if content_len > 0 {
                                let _ = reader.read_exact(&mut body_buf);
                            }
                            let body_str = String::from_utf8_lossy(&body_buf).to_string();
                            let (status, content_type, resp_body) = h(&method, &path, &body_str);
                            let header = format!(
                                "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                resp_body.len()
                            );
                            let _ = stream.write_all(header.as_bytes());
                            let _ = stream.write_all(&resp_body);
                            let _ = stream.flush();
                        });
                    }
                    Err(ref e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        (format!("http://127.0.0.1:{port}"), stop)
    }

    #[test]
    fn test_template_packages_kbin_and_json_fallback() {
        let root = make_test_dir("pkg_kbin");
        let ctx = make_test_context(&root);

        // 1. JSON fallback when templates_catalog.kbin does not exist
        let fallback_json = json!([
            {
                "filename": "PackFallback.zip",
                "title": "Pack Fallback",
                "template_count": 1,
                "items": [{ "type": "word", "filename": "Fallback.dotx" }]
            }
        ]);
        fs::write(
            ctx.paths.packages_dir.join("templates_catalog.json"),
            fallback_json.to_string(),
        )
        .unwrap();

        let (st, val) = handle_template_packages(&ctx);
        assert_eq!(st, 200);
        assert!(val.is_array());
        assert_eq!(val[0]["filename"], "PackFallback.zip");

        // 2. KBIN takes precedence over JSON when present
        let kbin_payload = json!([
            {
                "filename": "PackBinary.zip",
                "title": "Pack Binary",
                "template_count": 2,
                "items": [{ "type": "word", "filename": "Binario.dotx" }]
            }
        ]);
        let encoded = encode_json_kbin(&kbin_payload).unwrap();
        fs::write(ctx.paths.packages_dir.join("templates_catalog.kbin"), &encoded).unwrap();

        let (st, val) = handle_template_packages(&ctx);
        assert_eq!(st, 200);
        assert!(val.is_array());
        assert_eq!(val[0]["filename"], "PackBinary.zip");

        // 3. Also handles {"packages": [...]} wrapper inside KBIN
        let wrapped = json!({ "packages": [{ "filename": "PackWrapped.zip" }] });
        fs::write(
            ctx.paths.packages_dir.join("templates_catalog.kbin"),
            encode_json_kbin(&wrapped).unwrap(),
        )
        .unwrap();
        let (st, val) = handle_template_packages(&ctx);
        assert_eq!(st, 200);
        assert_eq!(val[0]["filename"], "PackWrapped.zip");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_office_pipeline_stream_and_sync_with_mock_llm() {
        let root = make_test_dir("rag_pipeline");
        let mut ctx = make_test_context(&root);

        let long_prose = (0..105)
            .map(|i| format!("analisis{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let long_notes = (0..95)
            .map(|i| format!("nota{i}"))
            .collect::<Vec<_>>()
            .join(" ");

        let (llama_url, stop_llama) = spawn_mock_llm_server(move |method, path, body| {
            if method == "GET" && path == "/v1/models" {
                return (
                    200,
                    "application/json",
                    json!({ "data": [{ "id": "qwen2.5-7b.gguf" }] })
                        .to_string()
                        .into_bytes(),
                );
            }
            if method == "POST" && path == "/v1/embeddings" {
                return (
                    404,
                    "application/json",
                    json!({ "error": "embeddings disabled" })
                        .to_string()
                        .into_bytes(),
                );
            }
            if method == "POST" && path == "/v1/chat/completions" {
                let req: Value = serde_json::from_str(body).unwrap();
                let schema_str = req
                    .pointer("/response_format/json_schema/schema")
                    .map(|v| v.to_string())
                    .unwrap_or_default();

                let content = if schema_str.contains("\"sections\"") {
                    json!({
                        "title": "Inteligencia Artificial en Sistemas Empresariales",
                        "subtitle": "Análisis Técnico y Gobernanza",
                        "thesis": "La adopción efectiva de inteligencia artificial requiere arquitectura modular.",
                        "sections": [
                            { "title": "Introducción", "objective": "Contexto", "key_points": ["Base"], "include_table": false, "rag_query": "inteligencia artificial" },
                            { "title": "Marco Metodológico", "objective": "Enfoque", "key_points": ["Datos"], "include_table": false, "rag_query": "gobernanza datos" },
                            { "title": "Arquitectura", "objective": "Diseño", "key_points": ["Capas"], "include_table": false, "rag_query": "arquitectura modular" },
                            { "title": "Evaluación", "objective": "Métricas", "key_points": ["KPIs"], "include_table": false, "rag_query": "evaluación sistemas" },
                            { "title": "Conclusiones", "objective": "Síntesis", "key_points": ["Cierre"], "include_table": false, "rag_query": "conclusiones" }
                        ]
                    })
                    .to_string()
                } else if schema_str.contains("\"slides\"") {
                    json!({
                        "title": "Estrategia IA Corporativa",
                        "subtitle": "Hoja de Ruta 2026",
                        "slides": [
                            { "title": "Visión General", "objective": "Contexto", "rag_query": "inteligencia artificial" },
                            { "title": "Arquitectura", "objective": "Capas", "rag_query": "arquitectura" },
                            { "title": "Gobernanza", "objective": "Reglas", "rag_query": "datos" },
                            { "title": "Seguridad", "objective": "Control", "rag_query": "seguridad" },
                            { "title": "Implementación", "objective": "Fases", "rag_query": "fases" },
                            { "title": "Conclusiones", "objective": "Cierre", "rag_query": "cierre" }
                        ]
                    })
                    .to_string()
                } else if schema_str.contains("\"bullets\"") {
                    json!({
                        "bullets": [
                            "Definición clara de arquitectura modular",
                            "Integración segura con fuentes internas",
                            "Métricas continuas de precisión y latencia",
                            "Despliegue local sin dependencias externas"
                        ],
                        "notes": long_notes
                    })
                    .to_string()
                } else {
                    format!("El análisis técnico confirma estos hallazgos.\n\n{long_prose}")
                };

                return (
                    200,
                    "application/json",
                    json!({
                        "choices": [{ "message": { "content": content } }]
                    })
                    .to_string()
                    .into_bytes(),
                );
            }
            (404, "application/json", b"{}".to_vec())
        });

        let mut llm_cfg = LlmConfig::default();
        llm_cfg.llama_server_url = llama_url.clone();
        llm_cfg.ollama_url = "http://127.0.0.1:9".to_string();
        let llama_state = ctx.llama_server.lock().unwrap().state();
        llama_state.set_base_url(&llama_url);
        ctx.llm = Arc::new(LlmClient::with_llama_state(llm_cfg, llama_state));

        let fake_worker = root.join("fake_office_worker.py");
        fs::write(
            &fake_worker,
            r#"import json, pathlib, sys
req = json.loads(sys.stdin.read())
out = pathlib.Path(req["output_path"])
out.parent.mkdir(parents=True, exist_ok=True)
out.write_bytes(b"PK\x03\x04fake_office_doc")
print(json.dumps({"ok": True, "path": str(out)}))
"#,
        )
        .unwrap();

        #[cfg(target_os = "windows")]
        let py_bin = PathBuf::from("python");
        #[cfg(not(target_os = "windows"))]
        let py_bin = PathBuf::from("python3");
        ctx.office = Arc::new(OfficeBridge::new_oneshot(py_bin, fake_worker));

        let port = start_server(ctx.clone(), 0);
        assert_ne!(port, 0);

        // 1. Streaming /office/word/stream emits multi-section progress + done metadata
        let stream_body = json!({
            "topic": "Inteligencia Artificial en Sistemas Empresariales",
            "template": "APA7_Ensayo_Academico.dotx",
            "source_content": "Documento fuente interno sobre gobernanza de datos y modelos locales.",
            "filename": "rag_stream_test.docx"
        })
        .to_string();
        let stream_req = format!(
            "POST /office/word/stream HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{stream_body}",
            stream_body.len()
        );
        let (st, hdr, body) = send_raw_http(port, stream_req.as_bytes());
        assert_eq!(st, 200);
        assert!(hdr.contains("text/event-stream"));

        let sse_text = String::from_utf8_lossy(&body);
        let events: Vec<Value> = sse_text
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .filter_map(|raw| serde_json::from_str::<Value>(raw).ok())
            .collect();

        let progress_pcts: Vec<u64> = events
            .iter()
            .filter(|e| e["type"] == "progress")
            .filter_map(|e| e["percent"].as_u64())
            .collect();
        assert!(progress_pcts.contains(&15));
        assert!(progress_pcts.contains(&20));
        assert!(progress_pcts.iter().any(|&p| (30..=88).contains(&p)));
        assert!(progress_pcts.contains(&92));
        assert!(progress_pcts.contains(&100));

        let done_evt = events
            .iter()
            .find(|e| e["type"] == "done")
            .expect("expected done SSE event");
        let res_obj = &done_evt["result"];
        assert_eq!(res_obj["ok"], true);
        assert_eq!(res_obj["filename"], "rag_stream_test.docx");
        assert!(res_obj["word_count"].as_u64().unwrap_or(0) > 100);
        assert_eq!(res_obj["section_count"], 5);
        assert_eq!(res_obj["style_id"], "apa7");
        assert!(res_obj["rag_sources"].as_array().is_some_and(|a| !a.is_empty()));

        // 2. Non-streaming /office/word returns the same metadata fields
        let sync_body = json!({
            "topic": "Arquitectura de Sistemas",
            "filename": "rag_sync_test.docx"
        })
        .to_string();
        let sync_req = format!(
            "POST /office/word HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{sync_body}",
            sync_body.len()
        );
        let (st, _, body) = send_raw_http(port, sync_req.as_bytes());
        assert_eq!(st, 200);
        let sync_val: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(sync_val["ok"], true);
        assert_eq!(sync_val["filename"], "rag_sync_test.docx");
        assert!(sync_val["word_count"].as_u64().unwrap_or(0) > 100);
        assert_eq!(sync_val["section_count"], 5);
        assert!(sync_val["style_id"].is_string());
        assert!(sync_val["rag_sources"].is_array());

        // 3. Streaming /office/powerpoint/stream uses generate_pptx_deck + emits metadata
        let pptx_body = json!({
            "topic": "Estrategia IA Corporativa",
            "filename": "rag_deck_test.pptx"
        })
        .to_string();
        let pptx_req = format!(
            "POST /office/powerpoint/stream HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{pptx_body}",
            pptx_body.len()
        );
        let (st, _, body) = send_raw_http(port, pptx_req.as_bytes());
        assert_eq!(st, 200);
        let pptx_events: Vec<Value> = String::from_utf8_lossy(&body)
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .filter_map(|raw| serde_json::from_str::<Value>(raw).ok())
            .collect();
        let pptx_done = pptx_events
            .iter()
            .find(|e| e["type"] == "done")
            .expect("expected pptx done SSE event");
        assert_eq!(pptx_done["result"]["ok"], true);
        assert_eq!(pptx_done["result"]["filename"], "rag_deck_test.pptx");
        assert!(pptx_done["result"]["section_count"].as_u64().unwrap_or(0) >= 6);
        assert!(pptx_done["result"]["word_count"].as_u64().unwrap_or(0) > 100);
        assert!(pptx_done["result"]["style_id"].is_string());

        stop_llama.store(true, Ordering::Release);
        let shut_req = format!(
            "POST /system/shutdown HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\n\r\n"
        );
        let _ = send_raw_http(port, shut_req.as_bytes());
        let _ = fs::remove_dir_all(&root);
    }
}
