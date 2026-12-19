use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use kofu_core::{
    generate_pptx_deck, generate_word_document, GenerateOptions, LlmClient, LlmConfig, LlmError,
};
use serde_json::{json, Value};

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
fn test_word_sequential_pipeline_rolling_context_expansion_and_stripping() {
    let captured_requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let req_clone = Arc::clone(&captured_requests);
    let chat_calls = Arc::new(AtomicUsize::new(0));
    let calls_clone = Arc::clone(&chat_calls);

    let long_prose = (0..105)
        .map(|i| format!("analisis{i}"))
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
        if method == "POST" && path == "/v1/chat/completions" {
            let n = calls_clone.fetch_add(1, Ordering::SeqCst);
            let req: Value = serde_json::from_str(body).unwrap();
            req_clone.lock().unwrap().push(req);

            let content = if n == 0 {
                // Stage 1 Architect JSON (5 sections)
                json!({
                    "title": "Inteligencia Artificial en Sistemas Empresariales",
                    "subtitle": "Análisis Técnico y Organizacional",
                    "thesis": "La adopción de inteligencia artificial requiere arquitectura modular y gobernanza de datos.",
                    "sections": [
                        {
                            "title": "Introducción y Contexto",
                            "objective": "Contextualizar el problema",
                            "key_points": ["Antecedentes", "Objetivos"],
                            "include_table": false,
                            "rag_query": "inteligencia artificial historia"
                        },
                        {
                            "title": "Marco Conceptual",
                            "objective": "Definir fundamentos técnicos",
                            "key_points": ["Modelos", "Agentes"],
                            "include_table": true,
                            "rag_query": "aprendizaje automatico"
                        },
                        {
                            "title": "Arquitectura de Solución",
                            "objective": "Detallar componentes",
                            "key_points": ["Ingesta", "RAG"],
                            "include_table": false,
                            "rag_query": "arquitectura software"
                        },
                        {
                            "title": "Evaluación y Riesgos",
                            "objective": "Analizar mitigaciones",
                            "key_points": ["Sesgos", "Privacidad"],
                            "include_table": false,
                            "rag_query": "etica inteligencia artificial"
                        },
                        {
                            "title": "Conclusiones",
                            "objective": "Sintetizar hallazgos",
                            "key_points": ["Síntesis"],
                            "include_table": false,
                            "rag_query": "inteligencia artificial"
                        }
                    ]
                })
                .to_string()
            } else if n == 1 {
                // Section 1 initial draft: deliberately < 85 words to trigger expansion retry!
                "<think>razonamiento interno oculto</think>\n\
                 Claro, aquí tienes la sección:\n\
                 ## Introducción y Contexto\n\
                 Según la APA 7ma edición, este texto inicial es muy corto para probar la expansión automática."
                    .to_string()
            } else if n == 2 {
                // Section 1 expansion retry: rich Markdown with heading, list, quote, code, >85 words
                format!(
                    "<think>pensando</think>\n\
                     De acuerdo con los estándares de la APA, iniciamos el desarrollo.\n\
                     ### Alcance del Estudio\n\
                     {long_prose}.\n\n\
                     - Primer hallazgo relevante sobre agentes inteligentes.\n\
                     - Segundo hallazgo sobre trazabilidad documental.\n\n\
                     1. Paso uno de validación.\n\
                     2. Paso dos de despliegue.\n\n\
                     > La calidad documental depende de fuentes verificables.\n\n\
                     ```rust\nlet x = 42;\n```"
                )
            } else {
                // Sections 2..5: include a Markdown table on section 2
                format!(
                    "## {}\n\
                     {long_prose} con continuidad narrativa.\n\n\
                     | Criterio | Valor |\n\
                     | --- | --- |\n\
                     | Latencia | Baja |\n\
                     | Modo | Offline |",
                    match n {
                        3 => "Marco Conceptual",
                        4 => "Arquitectura de Solución",
                        5 => "Evaluación y Riesgos",
                        _ => "Conclusiones",
                    }
                )
            };

            return (
                200,
                "application/json",
                json!({ "choices": [{ "message": { "content": content } }] })
                    .to_string()
                    .into_bytes(),
            );
        }
        (404, "text/plain", b"not found".to_vec())
    });

    let mut cfg = LlmConfig::default();
    cfg.llama_server_url = llama_url;
    cfg.ollama_url = "http://127.0.0.1:1".into();
    let client = LlmClient::new(cfg);

    let mut progress_log: Vec<(u8, String)> = Vec::new();
    let res = generate_word_document(
        &client,
        "Inteligencia artificial en sistemas empresariales",
        Some("APA7_Ensayo_Academico.dotx"),
        "[Archivo: notas_empresa.txt]\nLa arquitectura Kofu ejecuta inferencia 100% local mediante llama-server y RAG binario.",
        &GenerateOptions::default(),
        None,
        |pct, msg| progress_log.push((pct, msg.to_string())),
    )
    .unwrap();

    assert_eq!(res.style_id, "apa7");
    assert_eq!(res.section_count, 5);
    assert!(res.word_count >= 400);
    assert!(!res.rag_sources.is_empty());
    assert!(progress_log.iter().any(|(p, _)| *p == 12));
    assert!(progress_log.iter().any(|(p, _)| *p == 20));
    assert!(progress_log.iter().any(|(p, _)| *p == 92));

    let reqs = captured_requests.lock().unwrap();
    // 1 architect + 1 short sec1 + 1 expand sec1 + 4 sections (2..5) = 7 LLM calls
    assert_eq!(reqs.len(), 7);
    // Stage 1 checks
    assert!(reqs[0]["response_format"]["json_schema"]["strict"].as_bool() == Some(true));
    assert_eq!(reqs[0]["chat_template_kwargs"]["enable_thinking"], json!(false));
    // Stage 2 checks: no response_format, disable_thinking=true, stable system prompt
    assert!(reqs[1].get("response_format").is_none());
    assert_eq!(reqs[1]["chat_template_kwargs"]["enable_thinking"], json!(false));
    assert_eq!(reqs[1]["messages"][0]["content"], reqs[3]["messages"][0]["content"]);
    // Rolling context in section 2 prompt references section 1 content!
    let sec2_prompt = reqs[3]["messages"][1]["content"].as_str().unwrap();
    assert!(sec2_prompt.contains("Introducción y Contexto"));
    assert!(sec2_prompt.contains("analisis0"));

    // Verify rendered blocks & anti-meta-talk stripping
    let blocks = res.payload_value["content"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], json!("document_title"));
    assert_eq!(blocks[1]["type"], json!("document_subtitle"));

    let serialized = serde_json::to_string(blocks).unwrap();
    assert!(!serialized.contains("<think>"));
    assert!(!serialized.contains("razonamiento interno"));
    assert!(!serialized.contains("Claro, aquí tienes"));
    assert!(!serialized.contains("Según la APA 7ma edición"));
    assert!(!serialized.contains("De acuerdo con los estándares de la APA"));

    assert!(blocks.iter().any(|b| b["type"] == json!("table")));
    assert!(blocks.iter().any(|b| b["type"] == json!("bullets")));
    assert!(blocks.iter().any(|b| b["type"] == json!("numbered_list")));
    assert!(blocks.iter().any(|b| b["type"] == json!("quote")));
    assert!(blocks.iter().any(|b| b["type"] == json!("code")));
    assert!(blocks.iter().any(|b| {
        b["type"] == json!("heading") && b["text"] == json!("Referencias / Fuentes Consultadas")
    }));

    stop_llama.store(true, Ordering::Release);
}

#[test]
fn test_word_pipeline_fallback_outline_and_cancellation() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_clone = Arc::clone(&calls);

    let (llama_url, stop_llama) = spawn_mock_llm_server(move |method, path, _body| {
        if method == "GET" && path == "/v1/models" {
            return (
                200,
                "application/json",
                json!({ "data": [{ "id": "test.gguf" }] })
                    .to_string()
                    .into_bytes(),
            );
        }
        if method == "POST" && path == "/v1/chat/completions" {
            let n = calls_clone.fetch_add(1, Ordering::SeqCst);
            let content = if n == 0 {
                // Return < 4 sections to force deterministic StyleGuide fallback outline!
                json!({
                    "title": "Manual Técnico",
                    "subtitle": "Subtítulo",
                    "thesis": "Tesis",
                    "sections": [{ "title": "Única", "objective": "Obj", "key_points": [], "include_table": false, "rag_query": "tech" }]
                })
                .to_string()
            } else {
                (0..95).map(|i| format!("palabra{i}")).collect::<Vec<_>>().join(" ")
            };
            return (
                200,
                "application/json",
                json!({ "choices": [{ "message": { "content": content } }] })
                    .to_string()
                    .into_bytes(),
            );
        }
        (404, "text/plain", b"nope".to_vec())
    });

    let mut cfg = LlmConfig::default();
    cfg.llama_server_url = llama_url;
    cfg.ollama_url = "http://127.0.0.1:1".into();
    let client = LlmClient::new(cfg);

    let res = generate_word_document(
        &client,
        "Arquitectura de microservicios",
        Some("Tech_Arquitectura.dotx"),
        "",
        &GenerateOptions::default(),
        None,
        |_, _| {},
    )
    .unwrap();
    assert!(res.section_count >= 5, "expected StyleGuide fallback >= 5 sections");
    assert_eq!(res.style_id, "technical_arch");

    // Verify immediate cancellation
    let cancel = AtomicBool::new(true);
    let err = generate_word_document(
        &client,
        "Tema cancelado",
        None,
        "",
        &GenerateOptions::default(),
        Some(&cancel),
        |_, _| {},
    )
    .unwrap_err();
    assert!(matches!(err, LlmError::Cancelled));

    stop_llama.store(true, Ordering::Release);
}

#[test]
fn test_pptx_sequential_pipeline_and_disable_thinking_ollama() {
    let ollama_payloads: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let ol_clone = Arc::clone(&ollama_payloads);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_clone = Arc::clone(&calls);

    let (ollama_url, stop_ollama) = spawn_mock_llm_server(move |method, path, body| {
        if method == "GET" && path == "/api/tags" {
            return (
                200,
                "application/json",
                json!({ "models": [{ "name": "qwen3:8b" }] })
                    .to_string()
                    .into_bytes(),
            );
        }
        if method == "POST" && path == "/api/generate" {
            let n = calls_clone.fetch_add(1, Ordering::SeqCst);
            let req: Value = serde_json::from_str(body).unwrap();
            ol_clone.lock().unwrap().push(req);

            let resp = if n == 0 {
                json!({
                    "title": "Estrategia Kofu Offline",
                    "subtitle": "Presentación Ejecutiva",
                    "slides": [
                        { "title": "Problema de Privacidad", "objective": "Mostrar riesgos cloud", "rag_query": "seguridad informatica" },
                        { "title": "Solución Local", "objective": "Arquitectura llama-server", "rag_query": "inteligencia artificial" },
                        { "title": "Motor RAG Binario", "objective": "BM25 + RRF", "rag_query": "base de datos" },
                        { "title": "Rendimiento", "objective": "Baja latencia", "rag_query": "computacion" },
                        { "title": "Casos de Uso", "objective": "Word, PPTX y Excel", "rag_query": "gestion proyectos" },
                        { "title": "Hoja de Ruta", "objective": "Siguientes pasos", "rag_query": "estrategia" }
                    ]
                })
                .to_string()
            } else {
                let notes = (0..100).map(|i| format!("nota{i}")).collect::<Vec<_>>().join(" ");
                json!({
                    "bullets": [
                        "Inferencia 100% local sin fuga de datos corporativos",
                        "Arquitectura modular en Rust con baja latencia real",
                        "Esta viñeta es intencionalmente demasiado larga para superar los sesenta y cinco caracteres",
                        "Motor híbrido BM25 y embeddings locales opcionales"
                    ],
                    "notes": notes
                })
                .to_string()
            };

            return (
                200,
                "application/json",
                json!({ "response": resp, "done": true })
                    .to_string()
                    .into_bytes(),
            );
        }
        (404, "text/plain", b"nope".to_vec())
    });

    let mut cfg = LlmConfig::default();
    cfg.llama_server_url = "http://127.0.0.1:1".into();
    cfg.ollama_url = ollama_url;
    let client = LlmClient::new(cfg);

    // Check disable_thinking on plain text generate() too
    let mut plain_opts = GenerateOptions::default();
    plain_opts.disable_thinking = true;
    let _ = client.generate("Ping", &plain_opts).unwrap();

    let res = generate_pptx_deck(
        &client,
        "Pitch deck plataforma de IA local",
        None,
        "",
        &GenerateOptions::default(),
        None,
        |_, _| {},
    )
    .unwrap();

    assert_eq!(res.style_id, "pitch_deck");
    let slides = res.payload_value["slides"].as_array().unwrap();
    // 1 cover + 6 content slides
    assert_eq!(slides.len(), 7);
    assert_eq!(slides[0]["layout"], json!(0));
    assert_eq!(slides[1]["layout"], json!(1));
    for slide in &slides[1..] {
        let bullets = slide["bullets"].as_array().unwrap();
        assert!((4..=6).contains(&bullets.len()));
        for b in bullets {
            assert!(
                b.as_str().unwrap().chars().count() <= 65,
                "bullet exceeded 65 chars: {:?}",
                b
            );
        }
        assert!(slide["notes"].as_str().unwrap().split_whitespace().count() >= 90);
    }

    let payloads = ollama_payloads.lock().unwrap();
    assert_eq!(payloads[0]["think"], json!(false));

    stop_ollama.store(true, Ordering::Release);
}

#[test]
fn test_word_muda_rag_tool_call_and_docx_apa7_mapping() {
    assert!(kofu_core::is_muda_rag_model("Qwen3.5-4B-Base-Muda-Q4_K_M.gguf"));
    assert!(!kofu_core::is_muda_rag_model("qwen2.5:7b"));

    let (tool, args) = kofu_core::extract_tool_call(
        "<tool_call>\n{\"name\":\"rag_hybrid_search\",\"arguments\":{\"semantic_query\":\"inteligencia artificial\",\"top_k\":5}}\n</tool_call>",
    )
    .unwrap();
    assert_eq!(tool, "rag_hybrid_search");
    assert_eq!(args["semantic_query"], json!("inteligencia artificial"));

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_clone = Arc::clone(&calls);

    let (llama_url, stop_llama) = spawn_mock_llm_server(move |method, path, _body| {
        if method == "GET" && path == "/v1/models" {
            return (
                200,
                "application/json",
                json!({ "data": [{ "id": "Qwen3.5-4B-Base-Muda-Q4_K_M.gguf" }] })
                    .to_string()
                    .into_bytes(),
            );
        }
        if method == "POST" && path == "/v1/chat/completions" {
            let n = calls_clone.fetch_add(1, Ordering::SeqCst);
            let req: Value = serde_json::from_str(_body).unwrap_or(Value::Null);
            let is_stream = req.get("stream").and_then(Value::as_bool) == Some(true);
            let content = if n == 0 {
                "<tool_call>\n{\"name\": \"rag_hybrid_search\", \"arguments\": {\"semantic_query\": \"inteligencia artificial\", \"keywords\": [\"IA\"], \"collection\": \"kofu\", \"top_k\": 5}}\n</tool_call>".to_string()
            } else {
                json!({
                    "schema_version": "1.0",
                    "doc_type": "docx",
                    "status": "ok",
                    "cover_page": {
                        "title": "Inteligencia Artificial: Fundamentos y Aplicaciones",
                        "subtitle": "Análisis Documental APA 7"
                    },
                    "abstract": "Este documento analiza los fundamentos técnicos y aplicaciones de la inteligencia artificial.",
                    "sections": [
                        {
                            "title": "Fundamentos de la Inteligencia Artificial",
                            "level": 1,
                            "elements": [
                                {
                                    "type": "paragraph",
                                    "text": "La inteligencia artificial abarca sistemas capaces de aprender patrones y razonar sobre datos."
                                },
                                {
                                    "type": "bullet_list",
                                    "items": ["Aprendizaje supervisado", "Redes neuronales profundas"]
                                }
                            ]
                        },
                        {
                            "title": "Comparativa de Paradigmas",
                            "level": 1,
                            "elements": [
                                {
                                    "type": "table",
                                    "headers": ["Paradigma", "Uso Principal"],
                                    "rows": [["Simbólico", "Reglas lógicas"], ["Conexión", "Procesamiento de lenguaje"]]
                                }
                            ]
                        }
                    ],
                    "references_apa7": [
                        "Russell, S., & Norvig, P. (2021). Artificial Intelligence: A Modern Approach (4th ed.). Pearson."
                    ]
                })
                .to_string()
            };
            if is_stream {
                let ev = json!({ "choices": [{ "delta": { "content": content } }] }).to_string();
                let sse = format!("data: {ev}\n\ndata: [DONE]\n\n");
                return (200, "text/event-stream", sse.into_bytes());
            }
            return (
                200,
                "application/json",
                json!({ "choices": [{ "message": { "content": content } }] })
                    .to_string()
                    .into_bytes(),
            );
        }
        (404, "text/plain", b"not found".to_vec())
    });

    let mut cfg = LlmConfig::default();
    cfg.llama_server_url = llama_url;
    cfg.ollama_url = "http://127.0.0.1:1".into();
    let client = LlmClient::new(cfg);

    let res = generate_word_document(
        &client,
        "Inteligencia Artificial",
        Some("APA7_Ensayo_Academico.dotx"),
        "",
        &GenerateOptions::default(),
        None,
        |_, _| {},
    )
    .unwrap();

    assert_eq!(res.title, "Inteligencia Artificial: Fundamentos y Aplicaciones");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let blocks = res.payload_value["content"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], json!("document_title"));
    assert!(blocks.iter().any(|b| b["type"] == json!("bullets")));
    assert!(blocks.iter().any(|b| b["type"] == json!("table")));
    assert!(blocks.iter().any(|b| b["type"] == json!("heading") && b["text"] == json!("Referencias")));

    stop_llama.store(true, Ordering::Release);
}
