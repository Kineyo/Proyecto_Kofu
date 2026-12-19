//! Pure-Rust headless & CLI engine for Kofu AI (`--headless` and `--only-cli`).

use std::env;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::io::IsTerminal;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::json;

use crate::doc_options::{style_template_hint, DocSize};
use crate::doc_pipeline::{generate_pptx_deck, generate_word_document};
use crate::excel_engine::write_xlsx;
use crate::llama_server::{LlamaServerConfig, LlamaServerManager};
use crate::llm_client::{GenerateOptions, LlmClient, LlmConfig};
use crate::model_downloader::{load_models_catalog, DownloadManager, DownloadState};
use crate::office_bridge::{OfficeBridge, OfficeFormat, OfficeRequest};
use crate::office_snapshot::{XlsxSheet, XlsxSnapshot};
use crate::paths::{load_dotenv_for_paths, prepend_library_paths, KofuPaths};
use crate::rag_engine::{load_base_rag, load_muda_rag, retrieve_fused_context};
use crate::text::sanitize_filename;

pub const RECOMMENDED_MODEL_ID: &str = "hf.co/shebxyd/gemma-3-270m-muda-rag-gguf";
pub const RECOMMENDED_MODEL_QUANT: &str = "Q8_0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliMode {
    Gui,
    HeadlessServer,
    OnlyCli,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliOptions {
    pub headless: bool,
    pub only_cli: bool,
    pub help: bool,
    pub version: bool,
    pub json: bool,
    pub health: bool,
    pub list_models: bool,
    pub download_model: Option<String>,
    pub rag_query: Option<String>,
    pub prompt: Option<String>,
    pub model: Option<String>,
    pub system_prompt: Option<String>,
    pub doc_format: Option<String>,
    pub topic: Option<String>,
    pub out_path: Option<PathBuf>,
    pub port: Option<u16>,
    pub no_llama_server: bool,
    pub doc_size: Option<String>,
    pub style: Option<String>,
    pub no_tui: bool,
    pub verbose: bool,
    pub quiet: bool,
    pub cpu: bool,
    pub gpu: bool,
    pub slides: Option<u32>,
    pub sheets: Option<u32>,
    pub ctx_size: Option<u32>,
    pub threads: Option<usize>,
    pub input_file: Option<PathBuf>,
}

impl CliOptions {
    pub fn mode(&self) -> CliMode {
        if self.only_cli {
            CliMode::OnlyCli
        } else if self.headless {
            if self.has_oneshot_action() {
                CliMode::OnlyCli
            } else {
                CliMode::HeadlessServer
            }
        } else {
            CliMode::Gui
        }
    }

    pub fn has_oneshot_action(&self) -> bool {
        self.help
            || self.version
            || self.health
            || self.list_models
            || self.download_model.is_some()
            || self.rag_query.is_some()
            || self.prompt.is_some()
            || self.doc_format.is_some()
    }
}

pub fn parse_cli_args<I, S>(args: I) -> Result<CliOptions, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut opts = CliOptions::default();
    let mut iter = args.into_iter().map(Into::into);

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--headless" => opts.headless = true,
            "--agent" => {
                opts.headless = true;
                opts.json = true;
                opts.no_tui = true;
            }
            "--only-cli" | "--cli" => opts.only_cli = true,
            "--help" | "-h" => opts.help = true,
            "--version" | "-V" => opts.version = true,
            "--json" => opts.json = true,
            "--verbose" | "-v" => opts.verbose = true,
            "--quiet" | "-q" => opts.quiet = true,
            "--cpu" => {
                opts.cpu = true;
                opts.gpu = false;
            }
            "--gpu" => {
                opts.gpu = true;
                opts.cpu = false;
            }
            "--word" | "--docx" => opts.doc_format = Some("word".to_string()),
            "--powerpoint" | "--pptx" => opts.doc_format = Some("pptx".to_string()),
            "--excel" | "--xlsx" => opts.doc_format = Some("excel".to_string()),
            "--health" => opts.health = true,
            "--models" => opts.list_models = true,
            "--no-llama-server" => opts.no_llama_server = true,
            "--no-tui" => opts.no_tui = true,
            "--slides" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--slides requiere un número de diapositivas".to_string())?;
                let parsed = val
                    .parse::<u32>()
                    .ok()
                    .filter(|&n| n > 0 && n <= 100)
                    .ok_or_else(|| format!("Valor inválido para --slides: {val} (1..=100)"))?;
                opts.slides = Some(parsed);
                if opts.doc_format.is_none() {
                    opts.doc_format = Some("pptx".to_string());
                }
            }
            "--sheets" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--sheets requiere un número de hojas".to_string())?;
                let parsed = val
                    .parse::<u32>()
                    .ok()
                    .filter(|&n| n > 0 && n <= 50)
                    .ok_or_else(|| format!("Valor inválido para --sheets: {val} (1..=50)"))?;
                opts.sheets = Some(parsed);
                if opts.doc_format.is_none() {
                    opts.doc_format = Some("excel".to_string());
                }
            }
            "--ctx" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--ctx requiere un tamaño de contexto numérico".to_string())?;
                let parsed = val
                    .parse::<u32>()
                    .ok()
                    .filter(|&n| n >= 256)
                    .ok_or_else(|| format!("Valor inválido para --ctx: {val}"))?;
                opts.ctx_size = Some(parsed);
            }
            "--threads" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--threads requiere un número de hilos".to_string())?;
                let parsed = val
                    .parse::<usize>()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or_else(|| format!("Valor inválido para --threads: {val}"))?;
                opts.threads = Some(parsed);
            }
            "--input" | "-i" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--input requiere una ruta de archivo de contexto".to_string())?;
                opts.input_file = Some(PathBuf::from(val));
            }
            "--size" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--size requiere corto|estandar|extenso|exhaustivo".to_string())?;
                opts.doc_size = Some(val);
            }
            "--style" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--style requiere un id de estilo (ej. apa7)".to_string())?;
                opts.style = Some(val);
            }
            "--download" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--download requiere un model_id".to_string())?;
                opts.download_model = Some(val);
            }
            "--rag" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--rag requiere una consulta".to_string())?;
                opts.rag_query = Some(val);
            }
            "--prompt" | "-p" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--prompt requiere un texto".to_string())?;
                opts.prompt = Some(val);
            }
            "--model" | "-m" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--model requiere un identificador de modelo".to_string())?;
                opts.model = Some(val);
            }
            "--system" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--system requiere un prompt de sistema".to_string())?;
                opts.system_prompt = Some(val);
            }
            "--doc" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--doc requiere word, pptx o excel".to_string())?;
                opts.doc_format = Some(val);
            }
            "--topic" | "-t" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--topic requiere un tema".to_string())?;
                opts.topic = Some(val);
            }
            "--out" | "-o" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--out requiere una ruta de salida".to_string())?;
                opts.out_path = Some(PathBuf::from(val));
            }
            "--port" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--port requiere un puerto numérico".to_string())?;
                let parsed = val
                    .parse::<u16>()
                    .map_err(|_| format!("Puerto inválido: {val}"))?;
                opts.port = Some(parsed);
            }
            other => {
                if let Some(rest) = other.strip_prefix("--port=") {
                    let parsed = rest
                        .parse::<u16>()
                        .map_err(|_| format!("Puerto inválido: {rest}"))?;
                    opts.port = Some(parsed);
                } else if let Some(rest) = other.strip_prefix("--model=") {
                    opts.model = Some(rest.to_string());
                } else if let Some(rest) = other.strip_prefix("--prompt=") {
                    opts.prompt = Some(rest.to_string());
                } else if let Some(rest) = other.strip_prefix("--rag=") {
                    opts.rag_query = Some(rest.to_string());
                } else if let Some(rest) = other.strip_prefix("--topic=") {
                    opts.topic = Some(rest.to_string());
                } else if let Some(rest) = other.strip_prefix("--out=") {
                    opts.out_path = Some(PathBuf::from(rest));
                } else if let Some(rest) = other.strip_prefix("--style=") {
                    opts.style = Some(rest.to_string());
                } else if let Some(rest) = other.strip_prefix("--size=") {
                    opts.doc_size = Some(rest.to_string());
                } else if let Some(rest) = other.strip_prefix("--slides=") {
                    let parsed = rest
                        .parse::<u32>()
                        .ok()
                        .filter(|&n| n > 0 && n <= 100)
                        .ok_or_else(|| format!("Valor inválido para --slides: {rest}"))?;
                    opts.slides = Some(parsed);
                    if opts.doc_format.is_none() {
                        opts.doc_format = Some("pptx".to_string());
                    }
                } else if let Some(rest) = other.strip_prefix("--sheets=") {
                    let parsed = rest
                        .parse::<u32>()
                        .ok()
                        .filter(|&n| n > 0 && n <= 50)
                        .ok_or_else(|| format!("Valor inválido para --sheets: {rest}"))?;
                    opts.sheets = Some(parsed);
                    if opts.doc_format.is_none() {
                        opts.doc_format = Some("excel".to_string());
                    }
                } else if let Some(rest) = other.strip_prefix("--doc=") {
                    opts.doc_format = Some(rest.to_string());
                } else if let Some(rest) = other.strip_prefix("--input=") {
                    opts.input_file = Some(PathBuf::from(rest));
                } else {
                    return Err(format!("Flag desconocida: {other}"));
                }
            }
        }
    }

    Ok(opts)
}

pub fn print_cli_help() {
    println!(
        "Kofu AI v{} — Motor Headless & CLI Puro\n\
         Modelo recomendado: {} ({})\n\
         Dataset RAG: shebxyd/muda-rag-synthetic-es\n\n\
         USO:\n\
           kofu-cli [FLAGS] [OPCIONES]\n\
           kofu --headless [--port 8000]          Inicia el puente HTTP local sin ventana gráfica\n\
           kofu --only-cli [OPCIONES]             Inicia el motor CLI puro sin WebView/GUI\n\
           kofu --headless --only-cli [OPCIONES]  Modo CLI puro headless (REPL o comando único)\n\n\
         OPCIONES:\n\
           -h, --help                 Muestra esta ayuda\n\
           -V, --version              Muestra la versión del motor\n\
           --json                     Emite la salida en formato JSON\n\
           --health                   Muestra el estado del motor, modelos y base RAG\n\
           --models                   Lista los modelos del catálogo y locales disponibles\n\
           --download <MODEL_ID>      Descarga un modelo GGUF/Ollama (ej. {})\n\
           --rag <CONSULTA>           Consulta directa al índice RAG offline (muda-rag-synthetic-es)\n\
           -p, --prompt <TEXTO>       Ejecuta un prompt único con contexto RAG\n\
           -m, --model <MODEL_ID>     Modelo a usar (por defecto el disponible o recomendado)\n\
           --system <TEXTO>           Prompt de sistema personalizado\n\
           --doc <word|pptx|excel>    Genera un documento ofimático en modo headless\n\
           --word / --docx            Atajo para --doc word\n\
           --powerpoint / --pptx      Atajo para --doc pptx\n\
           --excel / --xlsx           Atajo para --doc excel\n\
           --slides <N>               Número de diapositivas objetivo (1..=100)\n\
           --sheets <N>               Número de hojas objetivo en Excel (1..=50)\n\
           -t, --topic <TEMA>         Tema del documento a generar\n\
           -i, --input <ARCHIVO>      Archivo de texto/contexto para grounding RAG\n\
           -o, --out <RUTA>           Ruta de salida del documento\n\
           --agent                    Alias de --headless --json --no-tui (para agentes)\n\
           --cpu                      Fuerza inferencia en CPU (KOFU_VARIANT=cpu, NGL=0)\n\
           --gpu                      Fuerza offload GPU (KOFU_VARIANT=gpu, NGL=99)\n\
           --ctx <N>                  Tamaño de contexto para llama-server (>=256)\n\
           --threads <N>              Hilos de CPU para llama-server\n\
           -v, --verbose              Emite progreso detallado por stderr\n\
           -q, --quiet                Suprime salida informativa en stderr\n\
           --port <PUERTO>            Puerto para modo --headless (por defecto 8000)\n\
           --size <TAMAÑO>            Tamaño del documento: short|standard|extended|exhaustive\n\
           --style <ID>               Estilo de escritura (apa7, corporate, technical_arch, legal, ...)\n\
           --no-tui                   Desactiva la TUI interactiva y usa el REPL simple\n\
           --no-llama-server          No auto-inicia bin/llama-server",
        env!("CARGO_PKG_VERSION"),
        RECOMMENDED_MODEL_ID,
        RECOMMENDED_MODEL_QUANT,
        RECOMMENDED_MODEL_ID
    );
}

pub(crate) type Runtime = (
    KofuPaths,
    Option<Arc<Mutex<LlamaServerManager>>>,
    Arc<LlmClient>,
    Arc<OfficeBridge>,
);

pub(crate) fn apply_compute_env(opts: &CliOptions) {
    if opts.cpu {
        env::set_var("KOFU_VARIANT", "cpu");
        env::set_var("KOFU_LLAMA_NGL", "0");
    } else if opts.gpu {
        env::set_var("KOFU_VARIANT", "gpu");
        env::set_var("KOFU_LLAMA_NGL", "99");
    }
    if let Some(ctx) = opts.ctx_size {
        env::set_var("KOFU_LLAMA_CTX", ctx.to_string());
    }
    if let Some(threads) = opts.threads {
        env::set_var("KOFU_LLAMA_THREADS", threads.to_string());
    }
}

pub(crate) fn init_runtime(start_llama: bool) -> Runtime {
    let paths = KofuPaths::resolve();
    let _ = paths.ensure_dirs();
    load_dotenv_for_paths(&paths);
    prepend_library_paths(&paths.exec_dir);

    let (llama_mgr, llm) = if start_llama {
        let mut mgr = LlamaServerManager::new(LlamaServerConfig::new(
            paths.bin_dir.clone(),
            paths.models_dir.clone(),
        ));
        let llama_state = mgr.state();
        let _ = mgr.start();
        let client = Arc::new(LlmClient::with_llama_state(LlmConfig::default(), llama_state));
        (Some(Arc::new(Mutex::new(mgr))), client)
    } else {
        (None, Arc::new(LlmClient::new(LlmConfig::default())))
    };

    let office = Arc::new(OfficeBridge::from_paths(&paths));
    (paths, llama_mgr, llm, office)
}

fn run_rag_command(query: &str, as_json: bool) -> ExitCode {
    let base_rag = load_base_rag();
    let muda_rag = load_muda_rag();
    let fused = retrieve_fused_context(None, base_rag, query, 2400, None);
    let muda_hits = muda_rag.retrieve_bm25(query, 5);

    if as_json {
        println!(
            "{}",
            json!({
                "query": query,
                "base_docs": base_rag.docs.len(),
                "muda_docs": muda_rag.docs.len(),
                "muda_hits": muda_hits,
                "fused_context": fused,
            })
        );
    } else {
        println!("=== Consulta RAG: {query} ===");
        println!(
            "Índices cargados: {} docs totales ({} de shebxyd/muda-rag-synthetic-es)\n",
            base_rag.docs.len(),
            muda_rag.docs.len()
        );
        if muda_hits.is_empty() && fused.context_block.is_empty() {
            println!("NO_DATA: Sin coincidencias relevantes.");
        } else {
            for (i, hit) in muda_hits.iter().enumerate() {
                println!(
                    "[{}] {} (score={:.3})\n    {}\n",
                    i + 1,
                    hit.citation,
                    hit.score,
                    hit.text.replace('\n', " ")
                );
            }
        }
    }
    ExitCode::SUCCESS
}

fn run_download_command(paths: &KofuPaths, model_id: &str, as_json: bool) -> ExitCode {
    let mgr = DownloadManager::new();
    let ollama_url = env::var("OLLAMA_URL").unwrap_or_else(|_| "http://127.0.0.1:11434".to_string());
    if let Err(err) = mgr.start_download(model_id, "auto", &paths.models_dir, &ollama_url, |_| {}) {
        eprintln!("Error iniciando descarga: {err}");
        return ExitCode::FAILURE;
    }

    loop {
        if let Some(st) = mgr.get_status(model_id) {
            match st.state {
                DownloadState::Completed => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&st).unwrap_or_default());
                    } else {
                        println!(
                            "\nDescarga completada: {}",
                            st.target_path
                                .as_ref()
                                .map(|p| p.display().to_string())
                                .unwrap_or_else(|| st.model_id.clone())
                        );
                    }
                    return ExitCode::SUCCESS;
                }
                DownloadState::Failed | DownloadState::Cancelled => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&st).unwrap_or_default());
                    } else {
                        eprintln!(
                            "\nDescarga fallida: {}",
                            st.error.unwrap_or_else(|| "error desconocido".to_string())
                        );
                    }
                    return ExitCode::FAILURE;
                }
                DownloadState::Queued | DownloadState::Downloading => {
                    if !as_json {
                        print!("\rDescargando {}: {:.1}%", st.model_id, st.progress_pct);
                        let _ = io::stdout().flush();
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(250));
    }
}

/// Result of a headless document build.
pub struct BuiltDocument {
    pub path: PathBuf,
    pub format: String,
    pub rag_sources: Vec<String>,
}

/// Generates a `.docx` / `.pptx` / `.xlsx` honouring the selected size and writing style.
/// Shared by the one-shot `--doc` command and the interactive TUI (never prints to stdout).
pub fn build_document<F: FnMut(u8, &str)>(
    paths: &KofuPaths,
    llm: &LlmClient,
    office: &OfficeBridge,
    format: &str,
    topic: &str,
    model: Option<String>,
    size: DocSize,
    style_id: Option<&str>,
    out_path: Option<PathBuf>,
    cancel: Option<&AtomicBool>,
    on_progress: F,
) -> Result<BuiltDocument, String> {
    let fmt = format.trim().to_ascii_lowercase();
    let mut gen_opts = GenerateOptions::default();
    gen_opts.model = model;
    let hint = style_id.map(style_template_hint);

    match fmt.as_str() {
        "word" | "docx" => {
            let sized_topic = size.apply_to_topic(topic, false);
            let res = generate_word_document(
                llm,
                &sized_topic,
                hint.as_deref(),
                "",
                &gen_opts,
                cancel,
                on_progress,
            )
            .map_err(|e| format!("Error generando Word: {e}"))?;
            let path = out_path.unwrap_or_else(|| {
                paths.output_dir.join(format!("{}.docx", sanitize_filename(topic)))
            });
            let req = OfficeRequest {
                format: OfficeFormat::Docx,
                output_path: path.clone(),
                payload: res.payload_value,
            };
            match office.generate(&req) {
                Ok(r) if r.ok => {}
                Ok(r) => return Err(format!("Error escribiendo .docx: {:?}", r.error)),
                Err(e) => return Err(format!("Error escribiendo .docx: {e}")),
            }
            Ok(BuiltDocument { path, format: "docx".into(), rag_sources: res.rag_sources })
        }
        "pptx" | "powerpoint" | "slides" => {
            let sized_topic = size.apply_to_topic(topic, true);
            let res = generate_pptx_deck(
                llm,
                &sized_topic,
                hint.as_deref(),
                "",
                &gen_opts,
                cancel,
                on_progress,
            )
            .map_err(|e| format!("Error generando PowerPoint: {e}"))?;
            let path = out_path.unwrap_or_else(|| {
                paths.output_dir.join(format!("{}.pptx", sanitize_filename(topic)))
            });
            let req = OfficeRequest {
                format: OfficeFormat::Pptx,
                output_path: path.clone(),
                payload: res.payload_value,
            };
            match office.generate(&req) {
                Ok(r) if r.ok => {}
                Ok(r) => return Err(format!("Error escribiendo .pptx: {:?}", r.error)),
                Err(e) => return Err(format!("Error escribiendo .pptx: {e}")),
            }
            Ok(BuiltDocument { path, format: "pptx".into(), rag_sources: res.rag_sources })
        }
        "excel" | "xlsx" => {
            let path = out_path.unwrap_or_else(|| {
                paths.output_dir.join(format!("{}.xlsx", sanitize_filename(topic)))
            });
            let snap = XlsxSnapshot {
                title: topic.to_string(),
                sheets: vec![XlsxSheet {
                    id: "sheet_0".to_string(),
                    name: "Resumen".to_string(),
                    headers: vec!["Tema".to_string(), "Motor".to_string(), "Estado".to_string()],
                    rows: vec![vec![json!(topic), json!("Kofu CLI Headless"), json!("Generado")]],
                    formulas: None,
                }],
            };
            write_xlsx(&path, &snap).map_err(|e| format!("Error escribiendo .xlsx: {e}"))?;
            Ok(BuiltDocument { path, format: "xlsx".into(), rag_sources: Vec::new() })
        }
        other => Err(format!("Formato --doc no soportado: {other} (usa word, pptx o excel)")),
    }
}

fn run_doc_command(
    paths: &KofuPaths,
    llm: &LlmClient,
    office: &OfficeBridge,
    format: &str,
    opts: &CliOptions,
) -> ExitCode {
    let base_topic = opts
        .topic
        .as_deref()
        .or(opts.prompt.as_deref())
        .unwrap_or("Documento técnico generado por Kofu CLI");
    let topic_owned = match (format.trim().to_ascii_lowercase().as_str(), opts.slides) {
        ("pptx" | "powerpoint" | "slides", Some(n)) => {
            format!("{base_topic} (Exactamente {n} diapositivas de contenido)")
        }
        _ => base_topic.to_string(),
    };
    let size = opts
        .doc_size
        .as_deref()
        .and_then(DocSize::from_id)
        .unwrap_or_default();
    let source_content = opts
        .input_file
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    let cancel = AtomicBool::new(false);
    let verbose = opts.verbose;
    let quiet = opts.quiet;
    let json_out = opts.json;
    let result = if matches!(format.trim().to_ascii_lowercase().as_str(), "excel" | "xlsx") {
        let out_path = opts.out_path.clone().unwrap_or_else(|| {
            paths
                .output_dir
                .join(format!("{}.xlsx", sanitize_filename(base_topic)))
        });
        let sheet_count = opts.sheets.unwrap_or(1).clamp(1, 50) as usize;
        let mut sheets = Vec::with_capacity(sheet_count);
        for i in 0..sheet_count {
            let name = if i == 0 {
                "Resumen".to_string()
            } else {
                format!("Hoja {}", i + 1)
            };
            sheets.push(XlsxSheet {
                id: format!("sheet_{i}"),
                name,
                headers: vec!["Tema".to_string(), "Hoja".to_string(), "Estado".to_string()],
                rows: vec![vec![
                    json!(base_topic),
                    json!(i + 1),
                    json!("Generado"),
                ]],
                formulas: None,
            });
        }
        let snap = XlsxSnapshot {
            title: base_topic.to_string(),
            sheets,
        };
        write_xlsx(&out_path, &snap)
            .map(|_| BuiltDocument {
                path: out_path,
                format: "xlsx".into(),
                rag_sources: Vec::new(),
            })
            .map_err(|e| format!("Error escribiendo .xlsx: {e}"))
    } else if !source_content.is_empty() && matches!(format.trim().to_ascii_lowercase().as_str(), "word" | "docx") {
        let sized_topic = size.apply_to_topic(&topic_owned, false);
        let mut gen_opts = GenerateOptions::default();
        gen_opts.model = opts.model.clone();
        let hint = opts.style.as_deref().map(style_template_hint);
        generate_word_document(
            llm,
            &sized_topic,
            hint.as_deref(),
            &source_content,
            &gen_opts,
            Some(&cancel),
            |pct, msg| {
                if verbose || (!json_out && !quiet) {
                    eprintln!("[{pct}%] {msg}");
                }
            },
        )
        .map_err(|e| format!("Error generando Word: {e}"))
        .and_then(|res| {
            let path = opts.out_path.clone().unwrap_or_else(|| {
                paths
                    .output_dir
                    .join(format!("{}.docx", sanitize_filename(base_topic)))
            });
            let req = OfficeRequest {
                format: OfficeFormat::Docx,
                output_path: path.clone(),
                payload: res.payload_value,
            };
            match office.generate(&req) {
                Ok(r) if r.ok => Ok(BuiltDocument {
                    path,
                    format: "docx".into(),
                    rag_sources: res.rag_sources,
                }),
                Ok(r) => Err(format!("Error escribiendo .docx: {:?}", r.error)),
                Err(e) => Err(format!("Error escribiendo .docx: {e}")),
            }
        })
    } else {
        build_document(
            paths,
            llm,
            office,
            format,
            &topic_owned,
            opts.model.clone(),
            size,
            opts.style.as_deref(),
            opts.out_path.clone(),
            Some(&cancel),
            |pct, msg| {
                if verbose || (!json_out && !quiet) {
                    eprintln!("[{pct}%] {msg}");
                }
            },
        )
    };
    match result {
        Ok(doc) => {
            if opts.json {
                println!(
                    "{}",
                    json!({
                        "ok": true,
                        "format": doc.format,
                        "path": doc.path,
                        "slides": opts.slides,
                        "sheets": opts.sheets,
                        "size": size.id(),
                        "style": opts.style,
                        "rag_sources": doc.rag_sources,
                    })
                );
            } else {
                println!("Documento {} generado en: {}", doc.format, doc.path.display());
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            if opts.json {
                println!("{}", json!({ "ok": false, "error": err }));
            } else {
                eprintln!("{err}");
            }
            ExitCode::FAILURE
        }
    }
}


fn run_repl(paths: &KofuPaths, llm: &LlmClient, office: &OfficeBridge, initial_model: Option<String>) -> ExitCode {
    let mut active_model = initial_model;
    let base_rag = load_base_rag();
    let muda_rag = load_muda_rag();

    println!("Kofu AI — Modo CLI Puro (--only-cli)");
    println!(
        "Modelo recomendado: {} ({}) | RAG: {} docs ({} Muda-RAG-ES)",
        RECOMMENDED_MODEL_ID,
        RECOMMENDED_MODEL_QUANT,
        base_rag.docs.len(),
        muda_rag.docs.len()
    );
    println!("Comandos: /help, /rag <consulta>, /models, /health, /model <id>, /doc <word|pptx|excel> <tema>, /exit\n");

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    print!("kofu> ");
    let _ = stdout.flush();
    for line in stdin.lock().lines() {
        let Ok(raw) = line else {
            break;
        };
        let input = raw.trim();
        if input.is_empty() {
            print!("kofu> ");
            let _ = stdout.flush();
            continue;
        }
        if matches!(input, "/exit" | "/quit" | "exit" | "quit") {
            break;
        }
        if input == "/help" {
            print_cli_help();
        } else if input == "/models" {
            let local = llm.list_models(true);
            println!("Recomendado: {} ({})", RECOMMENDED_MODEL_ID, RECOMMENDED_MODEL_QUANT);
            println!("Modelos locales detectados: {:?}", local);
        } else if input == "/health" {
            println!(
                "Motor activo: {:?} | Modelos: {:?} | RAG: {} docs",
                llm.active_provider(),
                llm.list_models(false),
                base_rag.docs.len()
            );
        } else if let Some(q) = input.strip_prefix("/rag ") {
            let _ = run_rag_command(q.trim(), false);
        } else if let Some(m) = input.strip_prefix("/model ") {
            let trimmed = m.trim();
            if trimmed.is_empty() {
                println!("Modelo actual: {:?}", active_model);
            } else {
                active_model = Some(trimmed.to_string());
                println!("Modelo activo cambiado a: {trimmed}");
            }
        } else if let Some(rest) = input.strip_prefix("/doc ") {
            let mut parts = rest.splitn(2, ' ');
            let fmt = parts.next().unwrap_or("word");
            let topic = parts.next().unwrap_or("Documento Kofu").trim();
            let doc_opts = CliOptions {
                model: active_model.clone(),
                topic: Some(topic.to_string()),
                ..Default::default()
            };
            let _ = run_doc_command(paths, llm, office, fmt, &doc_opts);
        } else {
            let fused = retrieve_fused_context(None, base_rag, input, 1600, None);
            let mut gen_opts = GenerateOptions::default();
            gen_opts.model = active_model.clone();
            if !fused.context_block.is_empty() {
                gen_opts.system_prompt = Some(format!(
                    "Responde usando el siguiente contexto RAG cuando sea relevante. Si no hay datos suficientes, dilo con claridad.\n\n{}",
                    fused.context_block
                ));
            }
            println!();
            match llm.generate_stream(input, &gen_opts, None, |chunk| {
                print!("{chunk}");
                let _ = io::stdout().flush();
            }) {
                Ok(_) => println!("\n"),
                Err(err) => eprintln!("Error LLM: {err}\n"),
            }
        }
        print!("kofu> ");
        let _ = stdout.flush();
    }
    ExitCode::SUCCESS
}

/// Executes the pure-Rust CLI engine from parsed [`CliOptions`].
pub fn execute_cli(opts: &CliOptions) -> ExitCode {
    if opts.help {
        print_cli_help();
        return ExitCode::SUCCESS;
    }
    if opts.version {
        println!(
            "kofu-cli {} (recommended={} {}, rag=muda-rag-synthetic-es)",
            env!("CARGO_PKG_VERSION"),
            RECOMMENDED_MODEL_ID,
            RECOMMENDED_MODEL_QUANT
        );
        return ExitCode::SUCCESS;
    }
    if let Some(ref query) = opts.rag_query {
        return run_rag_command(query, opts.json);
    }

    let need_llm = opts.prompt.is_some()
        || opts.doc_format.is_some()
        || opts.health
        || opts.list_models
        || (!opts.has_oneshot_action() && opts.only_cli);
    let start_llama = need_llm && !opts.no_llama_server;
    apply_compute_env(opts);
    let (paths, llama_mgr, llm, office) = init_runtime(start_llama);

    let code = if let Some(ref model_id) = opts.download_model {
        run_download_command(&paths, model_id, opts.json)
    } else if opts.health {
        let base_rag = load_base_rag();
        let muda_rag = load_muda_rag();
        let models = llm.list_models(true);
        let active = llm.active_provider().unwrap_or("none");
        if opts.json {
            println!(
                "{}",
                json!({
                    "status": "ok",
                    "mode": if opts.only_cli { "only-cli" } else { "headless" },
                    "recommended_model": RECOMMENDED_MODEL_ID,
                    "recommended_quant": RECOMMENDED_MODEL_QUANT,
                    "active_engine": active,
                    "models": models,
                    "rag_docs": base_rag.docs.len(),
                    "muda_rag_docs": muda_rag.docs.len(),
                })
            );
        } else {
            println!("Estado: ok");
            println!("Motor activo: {active}");
            println!("Modelo recomendado: {RECOMMENDED_MODEL_ID} ({RECOMMENDED_MODEL_QUANT})");
            println!("Modelos locales: {models:?}");
            println!(
                "RAG base: {} docs ({} de shebxyd/muda-rag-synthetic-es)",
                base_rag.docs.len(),
                muda_rag.docs.len()
            );
        }
        ExitCode::SUCCESS
    } else if opts.list_models {
        let catalog = load_models_catalog();
        let local = llm.list_models(true);
        if opts.json {
            println!(
                "{}",
                json!({
                    "recommended": {
                        "id": RECOMMENDED_MODEL_ID,
                        "quant": RECOMMENDED_MODEL_QUANT,
                    },
                    "local_models": local,
                    "catalog_count": catalog.models.len(),
                    "catalog_models": catalog.models,
                })
            );
        } else {
            println!("Modelo recomendado: {RECOMMENDED_MODEL_ID} ({RECOMMENDED_MODEL_QUANT})");
            println!("Modelos locales activos: {local:?}\n");
            println!("Catálogo Kofu ({} modelos):", catalog.models.len());
            for m in &catalog.models {
                println!(
                    "  - {} [{}] ({})",
                    m.id,
                    m.gguf_quant.as_deref().unwrap_or("auto"),
                    m.badge
                );
            }
        }
        ExitCode::SUCCESS
    } else if let Some(ref fmt) = opts.doc_format {
        run_doc_command(&paths, &llm, &office, fmt, opts)
    } else if let Some(ref prompt) = opts.prompt {
        let base_rag = load_base_rag();
        let fused = retrieve_fused_context(None, base_rag, prompt, 1800, Some(&llm));
        let mut gen_opts = GenerateOptions::default();
        gen_opts.model = opts.model.clone();
        if let Some(ref sys) = opts.system_prompt {
            gen_opts.system_prompt = Some(sys.clone());
        } else if !fused.context_block.is_empty() {
            gen_opts.system_prompt = Some(format!(
                "Usa el siguiente contexto RAG si es relevante. Si no hay evidencia, responde con claridad.\n\n{}",
                fused.context_block
            ));
        }
        match llm.generate(prompt, &gen_opts) {
            Ok(answer) => {
                if opts.json {
                    println!(
                        "{}",
                        json!({
                            "ok": true,
                            "response": answer,
                            "muda_rag_sources": fused.muda_rag_sources,
                            "wiki_sources": fused.wiki_sources,
                        })
                    );
                } else {
                    println!("{answer}");
                }
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("Error ejecutando prompt: {err}");
                ExitCode::FAILURE
            }
        }
    } else {
        if !opts.no_tui && io::stdin().is_terminal() && io::stdout().is_terminal() {
            crate::tui::run_tui(crate::tui::TuiContext {
                paths: paths.clone(),
                llm: Arc::clone(&llm),
                office: Arc::clone(&office),
                llama_server: llama_mgr.clone(),
                initial_model: opts.model.clone(),
                initial_size: opts
                    .doc_size
                    .as_deref()
                    .and_then(DocSize::from_id)
                    .unwrap_or_default(),
                initial_style: opts.style.clone(),
            })
        } else {
            run_repl(&paths, &llm, &office, opts.model.clone())
        }
    };

    office.shutdown_daemon();
    if let Some(ref mgr_arc) = llama_mgr {
        if let Ok(mut mgr) = mgr_arc.lock() {
            mgr.stop();
        }
    }
    code
}

/// Parses `std::env::args().skip(1)` and runs [`execute_cli`].
pub fn run_cli_from_env() -> ExitCode {
    match parse_cli_args(env::args().skip(1)) {
        Ok(opts) => execute_cli(&opts),
        Err(err) => {
            eprintln!("Error en argumentos CLI: {err}\nUsa --help para ver las opciones.");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_headless_and_only_cli_modes() {
        let gui = parse_cli_args::<[&str; 0], &str>([]).unwrap();
        assert_eq!(gui.mode(), CliMode::Gui);

        let headless = parse_cli_args(["--headless", "--port", "9100"]).unwrap();
        assert!(headless.headless);
        assert!(!headless.only_cli);
        assert_eq!(headless.port, Some(9100));
        assert_eq!(headless.mode(), CliMode::HeadlessServer);

        let only_cli = parse_cli_args(["--only-cli"]).unwrap();
        assert!(only_cli.only_cli);
        assert_eq!(only_cli.mode(), CliMode::OnlyCli);

        let both = parse_cli_args(["--headless", "--only-cli", "--rag", "PostgreSQL"]).unwrap();
        assert!(both.headless && both.only_cli);
        assert_eq!(both.rag_query.as_deref(), Some("PostgreSQL"));
        assert_eq!(both.mode(), CliMode::OnlyCli);

        let headless_oneshot =
            parse_cli_args(["--headless", "--doc", "excel", "--topic", "Ventas"]).unwrap();
        assert_eq!(headless_oneshot.mode(), CliMode::OnlyCli);
        assert_eq!(headless_oneshot.doc_format.as_deref(), Some("excel"));
        assert_eq!(headless_oneshot.topic.as_deref(), Some("Ventas"));
    }

    #[test]
    fn test_parse_cli_args_rejects_unknown_flags() {
        let err = parse_cli_args(["--unknown-flag"]).unwrap_err();
        assert!(err.contains("Flag desconocida"));
    }

    #[test]
    fn test_parse_agent_and_format_flags() {
        let ppt = parse_cli_args([
            "--agent",
            "--powerpoint",
            "--slides",
            "8",
            "--cpu",
            "--verbose",
            "--topic",
            "IA Local",
            "--model",
            "hf.co/shebxyd/gemma-3-270m-muda-rag-gguf",
        ])
        .unwrap();
        assert!(ppt.headless && ppt.json && ppt.no_tui && ppt.cpu && ppt.verbose);
        assert_eq!(ppt.doc_format.as_deref(), Some("pptx"));
        assert_eq!(ppt.slides, Some(8));
        assert_eq!(ppt.topic.as_deref(), Some("IA Local"));
        assert_eq!(ppt.mode(), CliMode::OnlyCli);

        let xls = parse_cli_args(["--headless", "--excel", "--sheets", "3", "--gpu"]).unwrap();
        assert!(xls.gpu && !xls.cpu);
        assert_eq!(xls.doc_format.as_deref(), Some("excel"));
        assert_eq!(xls.sheets, Some(3));

        let doc = parse_cli_args(["--headless", "--word", "--json", "--style=apa7"]).unwrap();
        assert_eq!(doc.doc_format.as_deref(), Some("word"));
        assert_eq!(doc.style.as_deref(), Some("apa7"));
    }
}
