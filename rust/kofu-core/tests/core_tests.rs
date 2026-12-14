use std::ffi::{CStr, CString};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use kofu_core::ffi::{
    kofu_clean_text, kofu_extract_json, kofu_free_string, kofu_sanitize_filename,
    kofu_strip_think_tags,
};
use kofu_core::{
    clean_text, extract_json, load_dotenv_from, sanitize_filename, strip_think_tags, KofuPaths,
    LlamaServerConfig, LlamaServerManager, OfficeBridge, OfficeBridgeError, OfficeFormat,
    OfficeRequest,
};
use serde_json::json;

fn temp_test_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "kofu_core_test_{label}_{}_{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn test_strip_think_tags_parity() {
    assert_eq!(strip_think_tags(""), "");
    assert_eq!(
        strip_think_tags("  <think>secret</think>  Hello  "),
        "Hello"
    );
    assert_eq!(
        strip_think_tags("<THINK>a</Think>Mid<think>unclosed"),
        "Mid"
    );
    assert_eq!(strip_think_tags("<think>only thought"), "");
    // Nested <think> tags handled with depth counter.
    assert_eq!(
        strip_think_tags("<think>outer <think>inner</think> still thinking</think>Answer"),
        "Answer"
    );
}

#[test]
fn test_extract_json_parity() {
    assert_eq!(extract_json(""), "");
    assert_eq!(
        extract_json("<think>plan</think>\n```json\n{\"ok\": true, \"n\": [1, 2]}\n```"),
        "{\"ok\": true, \"n\": [1, 2]}"
    );
    assert_eq!(
        extract_json("Here is data: [1, {\"a\": \"}\"}, 3] trailing"),
        "[1, {\"a\": \"}\"}, 3]"
    );
    // Raw JSON containing triple backticks inside a string literal must stay intact.
    let raw_with_fence = "{\"code\": \"```python\\nprint(1)\\n```\"}";
    assert_eq!(extract_json(raw_with_fence), raw_with_fence);
    // Unbalanced prefix bracket skipped in favor of next valid object.
    assert_eq!(extract_json("{ broken [ {\"valid\": 1}"), "{\"valid\": 1}");
    // Balanced-looking invalid JSON skipped in favor of valid JSON.
    assert_eq!(
        extract_json("{not: valid json} then {\"ok\": 42}"),
        "{\"ok\": 42}"
    );
    // Prioritize ```json fence over an earlier ```python fence.
    assert_eq!(
        extract_json("```python\nx = {1: 2}\n```\n\n```json\n{\"winner\": true}\n```"),
        "{\"winner\": true}"
    );
    // Fallback to trimmed text.
    assert_eq!(extract_json("  no json here  "), "no json here");
}

#[test]
fn test_clean_text_parity() {
    let input = "  Hola\x00\x07\t\tMundo\u{0085}\nLinea 2\x7f  ";
    assert_eq!(clean_text(input), "Hola Mundo\nLinea 2");
    assert_eq!(clean_text("\x01\x02   \t "), "");
}

#[test]
fn test_sanitize_filename_parity() {
    assert_eq!(sanitize_filename(""), "documento_kofu");
    assert_eq!(sanitize_filename("...  "), "documento_kofu");
    assert_eq!(sanitize_filename("dir/sub\\report:v1?.docx"), "report_v1_.docx");
    assert_eq!(sanitize_filename("CON.txt"), "_CON.txt");
    assert_eq!(sanitize_filename("CON.tar.gz"), "_CON.tar.gz");
    assert_eq!(sanitize_filename("AUX .txt"), "_AUX .txt");
    assert_eq!(sanitize_filename("com3"), "_com3");
    assert_eq!(sanitize_filename("LPT9.pptx"), "_LPT9.pptx");

    // 255-byte UTF-8 truncation without splitting multi-byte char ('é' is 2 bytes).
    let long_utf8 = "é".repeat(150); // 300 bytes
    let sanitized = sanitize_filename(&long_utf8);
    assert!(sanitized.len() <= 255);
    assert_eq!(sanitized.len(), 254);
    assert!(std::str::from_utf8(sanitized.as_bytes()).is_ok());
}

#[test]
fn test_ffi_roundtrip() {
    unsafe {
        let null_san = kofu_sanitize_filename(std::ptr::null());
        assert_eq!(CStr::from_ptr(null_san).to_str().unwrap(), "documento_kofu");
        kofu_free_string(null_san);

        let null_strip = kofu_strip_think_tags(std::ptr::null());
        assert_eq!(CStr::from_ptr(null_strip).to_str().unwrap(), "");
        kofu_free_string(null_strip);

        let input = CString::new("<think>x</think>```json\n{\"a\":1}\n```").unwrap();
        let json_ptr = kofu_extract_json(input.as_ptr());
        assert_eq!(CStr::from_ptr(json_ptr).to_str().unwrap(), "{\"a\":1}");
        kofu_free_string(json_ptr);

        let dirty = CString::new("  a\x01\t\tb  ").unwrap();
        let clean_ptr = kofu_clean_text(dirty.as_ptr());
        assert_eq!(CStr::from_ptr(clean_ptr).to_str().unwrap(), "a b");
        kofu_free_string(clean_ptr);
    }
}

#[test]
fn test_paths_and_dotenv_loading() {
    let dir = temp_test_dir("paths");
    let models_dir = dir.join("models");
    fs::create_dir_all(&models_dir).unwrap();
    fs::write(models_dir.join("qwen.gguf"), b"gguf").unwrap();

    let paths = KofuPaths::from_dirs(dir.clone(), dir.clone());
    assert_eq!(paths.data_dir, dir);
    assert_eq!(paths.models_dir, models_dir);
    paths.ensure_dirs().unwrap();
    assert!(paths.output_dir.is_dir());
    assert!(paths.archivos_dir.is_dir());
    assert!(paths.cache_dir.is_dir());

    let key = "KOFU_CORE_TEST_DOTENV_KEY";
    std::env::remove_var(key);
    fs::write(dir.join(".env"), format!("{key}=\"hello_kofu\"\n")).unwrap();
    let loaded = load_dotenv_from(&[dir.as_path()]);
    assert_eq!(loaded.len(), 1);
    assert_eq!(std::env::var(key).unwrap(), "hello_kofu");
    std::env::remove_var(key);

    // target/debug exec_dir with writable base_dir sets data_dir = base_dir and resolves bin_dir/models_dir.
    let base_dir = dir.join("repo_root");
    let target_exec = base_dir.join("target").join("debug");
    fs::create_dir_all(&target_exec).unwrap();
    fs::create_dir_all(base_dir.join("bin")).unwrap();
    fs::create_dir_all(base_dir.join("models")).unwrap();
    #[cfg(target_os = "windows")]
    fs::write(base_dir.join("bin").join("llama-server.exe"), b"bin").unwrap();
    #[cfg(not(target_os = "windows"))]
    fs::write(base_dir.join("bin").join("llama-server"), b"bin").unwrap();
    fs::write(base_dir.join("models").join("base.gguf"), b"gguf").unwrap();

    let dev_paths = KofuPaths::from_dirs(base_dir.clone(), target_exec);
    assert_eq!(dev_paths.data_dir, base_dir);
    assert_eq!(dev_paths.bin_dir, base_dir.join("bin"));
    assert_eq!(dev_paths.models_dir, base_dir.join("models"));
    dev_paths.ensure_dirs().unwrap();
    assert!(dev_paths.models_dir.is_dir());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_llama_server_manager_skips_when_missing() {
    let dir = temp_test_dir("llama");
    let cfg = LlamaServerConfig::new(dir.join("bin"), dir.join("models"));
    let mut mgr = LlamaServerManager::new(cfg);
    assert_eq!(mgr.start().unwrap(), false);
    assert!(!mgr.is_running());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_office_bridge_missing_worker_and_mock_roundtrip() {
    let dir = temp_test_dir("office");
    let missing_bridge = OfficeBridge::new(PathBuf::from("python3"), dir.join("missing.py"));
    let req = OfficeRequest {
        format: OfficeFormat::Docx,
        output_path: dir.join("out.docx"),
        payload: json!({"title": "Test"}),
    };
    assert!(matches!(
        missing_bridge.generate(&req),
        Err(OfficeBridgeError::WorkerNotFound(_))
    ));

    let worker = dir.join("mock_worker.py");
    fs::write(
        &worker,
        r#"import json, sys
if "--daemon" in sys.argv:
    sys.exit(2)
req = json.load(sys.stdin)
print(json.dumps({"ok": True, "path": req["output_path"]}))
"#,
    )
    .unwrap();
    let bridge = OfficeBridge::new(PathBuf::from("python3"), worker);
    let resp = bridge.generate(&req).unwrap();
    assert!(resp.ok);
    assert_eq!(
        resp.path.as_deref(),
        Some(dir.join("out.docx").to_string_lossy().as_ref())
    );

    let _ = fs::remove_dir_all(&dir);
}
