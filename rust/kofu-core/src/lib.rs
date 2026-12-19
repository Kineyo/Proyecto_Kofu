//! `kofu-core`: Native Rust core for Kofu AI.
//!
//! Replaces `native/kofu_native.cpp` and `launcher.cpp`, providing:
//! - [`text`]: `strip_think_tags`, `extract_json`, `clean_text`, `sanitize_filename`
//! - [`ffi`]: C-ABI exports (`kofu_*`) for `cdylib` consumers
//! - [`paths`]: Portable/system path resolution, `.env` loading, and library path setup
//! - [`llama_server`]: `llama-server` child process lifecycle management & shared runtime state
//! - [`llm_client`]: `llama-server` (priority 1) and Ollama (fallback) HTTP client
//! - [`model_downloader`]: Embedded model catalog & async GGUF / Ollama downloader
//! - [`file_ingest`]: Pure-Rust file validation, ZIP-bomb checks & text extraction
//! - [`office_snapshot`]: Unified `.docx` / `.pptx` / `.xlsx` snapshot types & targeted patching
//! - [`excel_engine`]: Native Rust `.xlsx` reader/writer (`rust_xlsxwriter` + `calamine`)
//! - [`office_bridge`]: Warm `--daemon` Python bridge for `.docx` / `.pptx` and native `.xlsx` routing

pub mod binary_store;
pub mod cli;
pub mod doc_options;
pub mod doc_pipeline;
pub mod excel_engine;
pub mod ffi;
pub mod file_ingest;
pub mod llama_server;
pub mod llm_client;
pub mod model_downloader;
pub mod office_bridge;
pub mod office_snapshot;
pub mod paths;
pub mod rag_engine;
pub mod style_guides;
pub mod telemetry;
pub mod text;
pub mod tui;

pub use binary_store::{
    decode_json_kbin, decode_kbin, decode_text_kbin, encode_json_kbin, encode_kbin,
    encode_text_kbin, BinaryStoreError, KBIN_HEADER_LEN, KBIN_KIND_JSON, KBIN_KIND_RAG_INDEX,
    KBIN_KIND_TEXT, KBIN_MAX_UNCOMPRESSED_BYTES,
};
pub use cli::{
    build_document, execute_cli, parse_cli_args, print_cli_help, run_cli_from_env, CliMode, CliOptions,
    RECOMMENDED_MODEL_ID, RECOMMENDED_MODEL_QUANT,
};
pub use doc_pipeline::{
    extract_tool_call, generate_pptx_deck, generate_word_document, is_muda_rag_model,
    map_muda_docx_json_to_blocks, parse_markdown_to_docx_blocks, DocPipelineResult,
};

pub use doc_options::{style_options, style_template_hint, DocSize};
pub use telemetry::{
    estimate_tokens, memory_snapshot, record_turn, token_usage, MemorySnapshot, TokenUsageStats,
};
pub use excel_engine::{
    format_a1_ref, is_excel_formula, parse_a1_ref, read_xlsx, write_xlsx, ExcelEngineError,
};
pub use file_ingest::{
    ingest_bytes, is_supported_extension, FileIngestError, IngestedFile, MAX_INGEST_BYTES,
    MAX_ZIP_ENTRIES, MAX_ZIP_UNCOMPRESSED_BYTES,
};
pub use llama_server::{
    find_role_gguf, is_cpu_only_build, LlamaRuntimeState, LlamaServerConfig, LlamaServerError,
    LlamaServerManager, ModelRole, CPU_CHAT_MODEL_ID, DOC_MUDA_MODEL_ID,
};
pub use llm_client::{
    GenerateOptions, LlmClient, LlmConfig, LlmError, DEFAULT_LLAMA_SERVER_URL, DEFAULT_OLLAMA_URL,
    NO_MODEL_ERROR_CODE, NO_MODEL_ERROR_MESSAGE,
};
pub use model_downloader::{
    load_models_catalog, resolve_gguf_target, select_best_gguf_file, CatalogModel, DownloadError,
    DownloadManager, DownloadState, DownloadStatus, HubCategory, HubResource, HubWorkflow,
    ModelsCatalog, MODELS_CATALOG_KBIN,
};
pub use office_bridge::{OfficeBridge, OfficeBridgeError, OfficeFormat, OfficeRequest, OfficeResponse};
pub use office_snapshot::{
    apply_target_patch, DocxBlock, DocxBlockKind, DocxSnapshot, OfficeSnapshot,
    OfficeSnapshotError, PptxSlide, PptxSnapshot, XlsxSheet, XlsxSnapshot,
};
pub use paths::{
    load_dotenv_for_paths, load_dotenv_from, prepend_library_paths, resolve_data_dir, KofuPaths,
};
pub use rag_engine::{
    decode_rag_index_kbin, encode_rag_index_kbin, load_base_rag, load_muda_rag,
    retrieve_fused_context, FusedRagContext, RagDoc, RagHit, RagIndex, RagPosting, RagSourceKind,
    RagTermEntry, tokenize_es_en, BASE_RAG_KBIN, MUDA_RAG_KBIN,
};
pub use style_guides::{
    detect_style_guide, find_style_guide_by_id, load_style_guides, StyleGuide, StyleSectionSpec,
    STYLE_GUIDES_KBIN,
};
pub use text::{clean_text, extract_json, sanitize_filename, strip_think_tags};
