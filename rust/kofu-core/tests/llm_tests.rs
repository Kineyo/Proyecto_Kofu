use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kofu_core::{
    load_models_catalog, resolve_gguf_target, select_best_gguf_file, DownloadManager,
    DownloadState, GenerateOptions, LlamaRuntimeState, LlamaServerConfig, LlamaServerManager,
    LlmClient, LlmConfig,
};
use serde_json::{json, Value};

fn temp_test_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "kofu_llm_test_{label}_{}_{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn spawn_mock_http_server<F>(handler: F) -> (String, Arc<AtomicBool>)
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
                        let status_text = match status {
                            200 => "OK",
                            404 => "Not Found",
                            _ => "Error",
                        };
                        let header = format!(
                            "HTTP/1.1 {status} {status_text}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            resp_body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&resp_body);
                        let _ = stream.flush();
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    (format!("http://127.0.0.1:{port}"), stop)
}

#[test]
fn test_llm_client_prioritizes_llama_server_over_ollama_without_env_var() {
    std::env::remove_var("KOFU_LLAMA_SERVER_ACTIVE");

    let captured_payloads: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let cap_clone = Arc::clone(&captured_payloads);
    let llama_calls = Arc::new(AtomicUsize::new(0));
    let llama_calls_clone = Arc::clone(&llama_calls);

    let (llama_url, stop_llama) = spawn_mock_http_server(move |method, path, body| {
        if method == "GET" && path == "/v1/models" {
            return (
                200,
                "application/json",
                json!({ "data": [{ "id": "kofu-edge.gguf" }] })
                    .to_string()
                    .into_bytes(),
            );
        }
        if method == "POST" && path == "/v1/chat/completions" {
            let n = llama_calls_clone.fetch_add(1, Ordering::SeqCst);
            if let Ok(v) = serde_json::from_str::<Value>(body) {
                cap_clone.lock().unwrap().push(v);
            }
            // First call returns invalid JSON to test repair retry at temp 0.1.
            let content = if n == 0 {
                "not valid json at all".to_string()
            } else {
                r#"{"status":"repaired","ok":true}"#.to_string()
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
        (404, "text/plain", b"not found".to_vec())
    });

    let (ollama_url, stop_ollama) = spawn_mock_http_server(|method, path, _body| {
        if method == "GET" && path == "/api/tags" {
            return (
                200,
                "application/json",
                json!({ "models": [{ "name": "qwen2.5:7b" }] })
                    .to_string()
                    .into_bytes(),
            );
        }
        (404, "text/plain", b"not found".to_vec())
    });

    let state = Arc::new(LlamaRuntimeState::new(&llama_url));
    let mut cfg = LlmConfig::default();
    cfg.ollama_url = ollama_url;
    cfg.llama_server_url = "http://127.0.0.1:1".to_string(); // verify LlamaRuntimeState overrides!

    let client = LlmClient::with_llama_state(cfg, Arc::clone(&state));
    assert_eq!(client.llama_url(), llama_url);

    let models = client.list_models(true);
    assert_eq!(models, vec!["kofu-edge.gguf".to_string()]);
    assert_eq!(client.active_provider(), Some("llama-server"));

    let mut opts = GenerateOptions::default();
    opts.json_schema = Some(json!({ "type": "object" }));
    let val = client.generate_json("Return status", &opts).unwrap();
    assert_eq!(val["status"], json!("repaired"));
    assert_eq!(val["ok"], json!(true));

    let payloads = captured_payloads.lock().unwrap();
    assert_eq!(payloads.len(), 2, "expected initial call + 1 repair retry");
    assert_eq!(payloads[0]["cache_prompt"], json!(true));
    assert_eq!(payloads[0]["response_format"]["json_schema"]["strict"], json!(true));
    assert_eq!(
        payloads[0]["chat_template_kwargs"]["enable_thinking"],
        json!(false)
    );
    assert!((payloads[1]["temperature"].as_f64().unwrap() - 0.1).abs() < 1e-6);

    // Stop llama-server -> invalidate_cache -> must fall back to Ollama.
    stop_llama.store(true, Ordering::Release);
    thread::sleep(Duration::from_millis(30));
    client.invalidate_cache();
    let fallback_models = client.list_models(true);
    assert_eq!(fallback_models, vec!["qwen2.5:7b".to_string()]);
    assert_eq!(client.active_provider(), Some("ollama"));

    stop_ollama.store(true, Ordering::Release);
}

#[test]
fn test_llama_server_manager_reuse_local_ggufs_and_retry_cpu() {
    // 1. Reuse existing healthy llama-server without spawning a process.
    let (mock_url, stop_mock) = spawn_mock_http_server(|method, path, _body| {
        if method == "GET" && path == "/v1/models" {
            return (
                200,
                "application/json",
                json!({ "data": [{ "id": "reused.gguf" }] })
                    .to_string()
                    .into_bytes(),
            );
        }
        (404, "text/plain", b"nope".to_vec())
    });
    let port: u16 = mock_url.rsplit(':').next().unwrap().parse().unwrap();

    let dir = temp_test_dir("llama_mgr");
    let bin_dir = dir.join("bin");
    let models_dir = dir.join("models");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&models_dir).unwrap();
    fs::write(models_dir.join("b.gguf"), b"gguf").unwrap();
    fs::write(models_dir.join("a.gguf"), b"gguf").unwrap();

    let mut cfg = LlamaServerConfig::new(bin_dir.clone(), models_dir.clone());
    cfg.port = port;
    let mut mgr = LlamaServerManager::new(cfg);
    assert_eq!(
        mgr.list_local_ggufs(),
        vec![models_dir.join("a.gguf"), models_dir.join("b.gguf")]
    );
    assert_eq!(mgr.start().unwrap(), false);
    assert!(mgr.state().is_active());
    assert_eq!(mgr.state().get_active_model().as_deref(), Some("reused.gguf"));
    stop_mock.store(true, Ordering::Release);

    // 2. Spawn mock binary that rejects --flash-attn and -ngl 99, succeeds on -ngl 0.
    #[cfg(not(target_os = "windows"))]
    {
        use std::os::unix::fs::PermissionsExt;
        let args_log = dir.join("args.log");
        let mock_bin = bin_dir.join("llama-server");
        fs::write(
            &mock_bin,
            format!(
                r#"#!/usr/bin/env python3
import sys, time
with open({args_log:?}, "a", encoding="utf-8") as f:
    f.write(" ".join(sys.argv[1:]) + "\n")
if "--flash-attn" in sys.argv:
    sys.exit(2)
if "-ngl" in sys.argv and sys.argv[sys.argv.index("-ngl") + 1] != "0":
    sys.exit(3)
time.sleep(5)
"#,
                args_log = args_log.to_string_lossy().to_string()
            ),
        )
        .unwrap();
        let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_bin, perms).unwrap();

        let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
        let occ_port = occupied.local_addr().unwrap().port();
        let mut cfg2 = LlamaServerConfig::new(bin_dir, models_dir.clone());
        cfg2.port = occ_port;
        let mut mgr2 = LlamaServerManager::new(cfg2);
        let started = mgr2.start().unwrap();
        assert!(started);
        assert!(mgr2.is_running());
        assert!(mgr2.state().is_active());
        assert!((11435..=11455).contains(&mgr2.config().port));

        let logged = fs::read_to_string(&args_log).unwrap();
        let lines: Vec<&str> = logged.lines().collect();
        assert_eq!(lines.len(), 3, "expected FA fail -> ngl fail -> CPU retry");
        assert!(lines[0].contains("--flash-attn auto"));
        assert!(lines[2].contains("-ngl 0"));
        assert!(!lines[2].contains("--flash-attn"));
        assert!(lines[2].contains("--cont-batching"));
        assert!(lines[2].contains("--cache-reuse 256"));
        assert!(lines[2].contains("--jinja"));

        mgr2.stop();
        assert!(!mgr2.is_running());
        assert!(!mgr2.state().is_active());
        drop(occupied);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_models_catalog_parity_and_download_manager() {
    let catalog = load_models_catalog();
    assert_eq!(catalog.categories.len(), 5);
    assert_eq!(catalog.models.len(), 35);
    assert_eq!(catalog.models[0].id, "hf.co/shebxyd/gemma-3-270m-muda-rag-gguf");
    assert_eq!(catalog.models[0].gguf_quant.as_deref(), Some("Q8_0"));
    assert_eq!(catalog.resources.len(), 13);
    assert_eq!(catalog.workflows.len(), 6);

    for m in &catalog.models {
        assert!(
            m.gguf_repo.is_some(),
            "model {} missing gguf_repo metadata",
            m.id
        );
    }

    let (repo, quant) = resolve_gguf_target("qwen2.5:7b").unwrap();
    assert_eq!(repo, "bartowski/Qwen2.5-7B-Instruct-GGUF");
    assert_eq!(quant, "Q4_K_M");

    let (shebxyd_repo, _) = resolve_gguf_target("hf.co/shebxyd/kofu-gemma4-edge").unwrap();
    assert_eq!(shebxyd_repo, "shebxyd/kofu-gemma4-edge");

    let tree = json!([
        { "type": "file", "path": "README.md", "size": 100 },
        { "type": "file", "path": "mmproj-model-f16.gguf", "size": 500 },
        { "type": "file", "path": "model-Q8_0.gguf", "size": 8000 },
        { "type": "file", "path": "model-Q4_K_M.gguf", "size": 4000 }
    ]);
    let picked = select_best_gguf_file(&tree, "Q4_K_M").unwrap();
    assert_eq!(picked.0, "model-Q4_K_M.gguf");

    // End-to-end GGUF download against local mock Hugging Face server.
    let gguf_bytes = b"GGUF_MOCK_PAYLOAD_BYTES_1234567890".to_vec();
    let gguf_clone = gguf_bytes.clone();
    let (hf_url, stop_hf) = spawn_mock_http_server(move |method, path, _body| {
        if method == "GET" && path.starts_with("/api/models/shebxyd/kofu-gemma4-edge/tree/main") {
            return (
                200,
                "application/json",
                json!([
                    { "type": "file", "path": "kofu-gemma4-edge-Q4_K_M.gguf", "size": gguf_clone.len() }
                ])
                .to_string()
                .into_bytes(),
            );
        }
        if method == "GET"
            && path.starts_with("/shebxyd/kofu-gemma4-edge/resolve/main/kofu-gemma4-edge-Q4_K_M.gguf")
        {
            return (200, "application/octet-stream", gguf_clone.clone());
        }
        (404, "text/plain", b"not found".to_vec())
    });

    let dir = temp_test_dir("downloader");
    let models_dir = dir.join("models");
    let manager = DownloadManager::with_hf_base_url(hf_url);
    let completed_path: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
    let completed_clone = Arc::clone(&completed_path);

    let initial = manager
        .start_download(
            "hf.co/shebxyd/kofu-gemma4-edge",
            "gguf",
            &models_dir,
            "http://127.0.0.1:1",
            move |path| {
                *completed_clone.lock().unwrap() = Some(path);
            },
        )
        .unwrap();
    assert_eq!(initial.model_id, "hf.co/shebxyd/kofu-gemma4-edge");

    for _ in 0..100 {
        if let Some(st) = manager.get_status("hf.co/shebxyd/kofu-gemma4-edge") {
            if st.state == DownloadState::Completed {
                break;
            }
            if st.state == DownloadState::Failed {
                panic!("download failed unexpectedly: {:?}", st.error);
            }
        }
        thread::sleep(Duration::from_millis(20));
    }

    let final_status = manager
        .get_status("hf.co/shebxyd/kofu-gemma4-edge")
        .unwrap();
    assert_eq!(final_status.state, DownloadState::Completed);
    assert_eq!(final_status.downloaded_bytes, gguf_bytes.len() as u64);
    let expected_file = models_dir.join("kofu-gemma4-edge-Q4_K_M.gguf");
    assert!(expected_file.is_file());
    assert!(!models_dir.join("kofu-gemma4-edge-Q4_K_M.gguf.part").exists());
    assert_eq!(fs::read(&expected_file).unwrap(), gguf_bytes);
    assert_eq!(
        completed_path.lock().unwrap().as_ref(),
        Some(&expected_file)
    );
    assert_eq!(manager.list_statuses().len(), 1);

    stop_hf.store(true, Ordering::Release);
    let _ = fs::remove_dir_all(&dir);
}
