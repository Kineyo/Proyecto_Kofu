use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use kofu_core::{
    decode_json_kbin, decode_kbin, decode_rag_index_kbin, decode_text_kbin, detect_style_guide,
    encode_json_kbin, encode_rag_index_kbin, encode_text_kbin, load_base_rag,
    load_models_catalog, load_style_guides, retrieve_fused_context, tokenize_es_en,
    BinaryStoreError, LlmClient, LlmConfig, RagIndex, RagSourceKind, KBIN_HEADER_LEN,
    KBIN_KIND_JSON, KBIN_KIND_TEXT,
};
use serde_json::json;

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
fn test_kbin_roundtrip_and_crc_corruption_detection() {
    let payload = json!({
        "name": "Kofu RAG",
        "items": [1, 2, 3],
        "unicode": "inteligencia artificial y evaluación"
    });
    let encoded = encode_json_kbin(&payload).unwrap();
    assert!(encoded.len() > KBIN_HEADER_LEN);
    assert_eq!(&encoded[0..4], b"KBIN");
    assert_eq!(encoded[4], 1);
    assert_eq!(encoded[5], KBIN_KIND_JSON);

    let decoded: serde_json::Value = decode_json_kbin(&encoded).unwrap();
    assert_eq!(decoded, payload);

    // Flip a CRC byte -> must fail with CrcMismatch
    let mut bad_crc = encoded.clone();
    bad_crc[10] ^= 0xFF;
    let err = decode_json_kbin::<serde_json::Value>(&bad_crc).unwrap_err();
    assert!(matches!(err, BinaryStoreError::CrcMismatch { .. }));

    // Flip magic -> must fail with InvalidMagic
    let mut bad_magic = encoded.clone();
    bad_magic[0] = b'X';
    assert!(matches!(
        decode_kbin(&bad_magic, None).unwrap_err(),
        BinaryStoreError::InvalidMagic
    ));

    // Wrong version -> UnsupportedVersion
    let mut bad_ver = encoded.clone();
    bad_ver[4] = 99;
    assert!(matches!(
        decode_kbin(&bad_ver, None).unwrap_err(),
        BinaryStoreError::UnsupportedVersion(99)
    ));

    // Text roundtrip + kind mismatch check
    let text_kbin = encode_text_kbin("Hola Kofu v1.5").unwrap();
    assert_eq!(decode_text_kbin(&text_kbin).unwrap(), "Hola Kofu v1.5");
    assert!(matches!(
        decode_kbin(&text_kbin, Some(KBIN_KIND_JSON)).unwrap_err(),
        BinaryStoreError::UnexpectedKind {
            expected: KBIN_KIND_JSON,
            actual: KBIN_KIND_TEXT
        }
    ));

    // Ensure embedded models_catalog.kbin decodes cleanly
    let catalog = load_models_catalog();
    assert_eq!(catalog.categories.len(), 5);
    assert_eq!(catalog.models.len(), 35);
}

#[test]
fn test_style_guides_loading_and_detection() {
    let guides = load_style_guides();
    assert_eq!(guides.len(), 12);

    assert_eq!(
        detect_style_guide(Some("APA7_Ensayo_Academico.dotx"), "cualquier tema", "docx").id,
        "apa7"
    );
    assert_eq!(
        detect_style_guide(Some("Tech_Arquitectura.dotx"), "tema", "docx").id,
        "technical_arch"
    );
    assert_eq!(
        detect_style_guide(Some("Corporativo_Ejecutivo.dotx"), "tema", "docx").id,
        "corporate"
    );
    assert_eq!(
        detect_style_guide(Some("Legal_Contrato.dotx"), "tema", "docx").id,
        "legal"
    );
    assert_eq!(
        detect_style_guide(Some("Marketing_Campana.dotx"), "tema", "docx").id,
        "marketing"
    );
    assert_eq!(
        detect_style_guide(Some("Edu_Syllabus.dotx"), "tema", "docx").id,
        "education"
    );
    assert_eq!(
        detect_style_guide(Some("Institucional_Publico.dotx"), "tema", "docx").id,
        "institutional"
    );
    assert_eq!(
        detect_style_guide(Some("Creativo_Cronica.dotx"), "tema", "docx").id,
        "creative"
    );
    assert_eq!(
        detect_style_guide(Some("HR_Onboarding.dotx"), "tema", "docx").id,
        "hr"
    );
    assert_eq!(
        detect_style_guide(None, "Arquitectura de microservicios y DevOps", "docx").id,
        "technical_arch"
    );
    assert_eq!(
        detect_style_guide(None, "Pitch deck para inversores startup SaaS", "pptx").id,
        "pitch_deck"
    );
    assert_eq!(
        detect_style_guide(None, "Historia del arte moderno", "pptx").id,
        "generic_pptx"
    );
}

#[test]
fn test_tokenizer_and_base_rag_kbin_bm25_and_roundtrip() {
    let toks = tokenize_es_en("Inteligencia Artificial: evaluación de la computación en la nube & AI!");
    assert!(toks.contains(&"inteligencia".to_string()));
    assert!(toks.contains(&"artificial".to_string()));
    assert!(toks.contains(&"evaluacion".to_string()));
    assert!(toks.contains(&"computacion".to_string()));
    assert!(toks.contains(&"nube".to_string()));
    assert!(!toks.contains(&"de".to_string()));
    assert!(!toks.contains(&"la".to_string()));
    assert!(!toks.contains(&"ai".to_string())); // len < 3

    let base_rag = load_base_rag();
    assert!(
        base_rag.docs.len() >= 250,
        "expected >= 250 chunks in kofu_rag_wiki_alpaca.kbin, got {}",
        base_rag.docs.len()
    );
    assert!(base_rag
        .docs
        .iter()
        .any(|d| d.source_kind == RagSourceKind::WikipediaEs));
    assert!(base_rag
        .docs
        .iter()
        .any(|d| d.source_kind == RagSourceKind::AlpacaEs));
    assert!(base_rag
        .docs
        .iter()
        .any(|d| d.source_kind == RagSourceKind::MudaRagEs));

    let muda_rag = kofu_core::load_muda_rag();
    assert_eq!(muda_rag.docs.len(), 2500);
    let muda_hits = muda_rag.retrieve_bm25("PostgreSQL telemetria sensores Rust", 3);
    assert!(!muda_hits.is_empty(), "expected BM25 hits from muda_rag_synthetic_es.kbin");

    let hits = base_rag.retrieve_bm25("inteligencia artificial agentes autonomos", 5);
    assert!(!hits.is_empty(), "expected BM25 hits from base RAG");

    // Binary encode/decode roundtrip of a subset index
    let encoded = encode_rag_index_kbin(base_rag).unwrap();
    let decoded = decode_rag_index_kbin(&encoded).unwrap();
    assert_eq!(decoded.docs.len(), base_rag.docs.len());
    assert_eq!(decoded.terms.len(), base_rag.terms.len());
}

#[test]
fn test_user_attachment_chunking_fused_rag_and_hybrid_rrf_with_mock_embed() {
    let long_body = (0..500)
        .map(|i| format!("termino{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let source_content = format!(
        "[Archivo: informe_interno.txt]\n{long_body} arquitectura kofu rust\n\n\
         [Archivo: notas.txt]\nDatos clave sobre seguridad informatica y criptografia."
    );

    let user_rag = RagIndex::from_user_source_content(&source_content).unwrap();
    // 503 words -> 2 overlapping chunks (420 + overlap) + 1 chunk from notas.txt = 3 chunks
    assert!(user_rag.docs.len() >= 3);
    assert!(user_rag
        .docs
        .iter()
        .all(|d| d.source_kind == RagSourceKind::UserAttachment));

    let base_rag = load_base_rag();
    let fused = retrieve_fused_context(
        Some(&user_rag),
        base_rag,
        "seguridad informatica criptografia arquitectura kofu",
        2400,
        None,
    );
    assert!(fused.context_block.len() <= 2450);
    assert!(!fused.user_sources.is_empty());
    assert!(!fused.wiki_sources.is_empty());

    // Hybrid RRF re-ranking with mock /v1/embeddings server (3 docs so BM25 rank 2 + cos rank 1 beats BM25 rank 1 + cos rank 3)
    let small_rag = RagIndex::build_from_records(vec![
        (
            RagSourceKind::UserAttachment,
            "Doc A".into(),
            "test".into(),
            "Archivo: a.txt".into(),
            "inteligencia artificial inteligencia redes neuronales".into(),
        ),
        (
            RagSourceKind::UserAttachment,
            "Doc B".into(),
            "test".into(),
            "Archivo: b.txt".into(),
            "inteligencia artificial agentes autonomos multiagente".into(),
        ),
        (
            RagSourceKind::UserAttachment,
            "Doc C".into(),
            "test".into(),
            "Archivo: c.txt".into(),
            "inteligencia aprendizaje profundo computacion".into(),
        ),
    ]);

    let (embed_url, stop_embed) = spawn_mock_http_server(|method, path, body| {
        if method == "POST" && path == "/v1/embeddings" {
            let req: serde_json::Value = serde_json::from_str(body).unwrap();
            let inputs = req["input"].as_array().unwrap();
            let mut data = Vec::new();
            for (idx, item) in inputs.iter().enumerate() {
                let s = item.as_str().unwrap_or("");
                // Query aligns strongest with Doc B ("multiagente"), then Doc C ("computacion"), least with Doc A
                let emb = if idx == 0 || s.contains("multiagente") {
                    vec![1.0, 0.0]
                } else if s.contains("computacion") {
                    vec![0.6, 0.8]
                } else {
                    vec![0.0, 1.0]
                };
                data.push(json!({ "index": idx, "embedding": emb }));
            }
            return (
                200,
                "application/json",
                json!({ "data": data }).to_string().into_bytes(),
            );
        }
        (404, "text/plain", b"nope".to_vec())
    });

    let mut cfg = LlmConfig::default();
    cfg.llama_server_url = embed_url;
    cfg.ollama_url = "http://127.0.0.1:1".into();
    let client = LlmClient::new(cfg);

    let hits = small_rag.retrieve_hybrid("inteligencia artificial", 3, 2000, Some(&client));
    assert_eq!(hits.len(), 3);
    assert_eq!(hits[0].title, "Doc B");

    stop_embed.store(true, Ordering::Release);
}
