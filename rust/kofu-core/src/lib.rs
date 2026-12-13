//! `kofu-core`: Native Rust core for Kofu AI.
//!
//! Replaces `native/kofu_native.cpp` and `launcher.cpp`, providing:
//! - [`text`]: `strip_think_tags`, `extract_json`, `clean_text`, `sanitize_filename`
//! - [`ffi`]: C-ABI exports (`kofu_*`) for `cdylib` consumers
//! - [`paths`]: Portable/system path resolution, `.env` loading, and library path setup
//! - [`llama_server`]: `llama-server` child process lifecycle management
//! - [`llm_client`]: Ollama and `llama-server` HTTP client (sync & streaming)
//! - [`office_snapshot`]: Unified `.docx` / `.pptx` / `.xlsx` snapshot types & targeted patching
//! - [`excel_engine`]: Native Rust `.xlsx` reader/writer (`rust_xlsxwriter` + `calamine`)
//! - [`office_bridge`]: Warm `--daemon` Python bridge for `.docx` / `.pptx` and native `.xlsx` routing

pub mod excel_engine;
pub mod ffi;
pub mod llama_server;
pub mod llm_client;
pub mod office_bridge;
pub mod office_snapshot;
pub mod paths;
pub mod text;

pub use excel_engine::{format_a1_ref, parse_a1_ref, read_xlsx, write_xlsx, ExcelEngineError};
pub use llama_server::{LlamaServerConfig, LlamaServerError, LlamaServerManager};
pub use llm_client::{
    GenerateOptions, LlmClient, LlmConfig, LlmError, DEFAULT_LLAMA_SERVER_URL, DEFAULT_OLLAMA_URL,
    NO_MODEL_ERROR_CODE, NO_MODEL_ERROR_MESSAGE,
};
pub use office_bridge::{OfficeBridge, OfficeBridgeError, OfficeFormat, OfficeRequest, OfficeResponse};
pub use office_snapshot::{
    apply_target_patch, DocxBlock, DocxBlockKind, DocxSnapshot, OfficeSnapshot,
    OfficeSnapshotError, PptxSlide, PptxSnapshot, XlsxSheet, XlsxSnapshot,
};
pub use paths::{
    load_dotenv_for_paths, load_dotenv_from, prepend_library_paths, resolve_data_dir, KofuPaths,
};
pub use text::{clean_text, extract_json, sanitize_filename, strip_think_tags};
