//! Interactive terminal UI for `--only-cli` (ratatui + crossterm, Elm / Bubble Tea architecture).
//!
//! `App` is the *Model*, `AppMsg` the *Msg* flowing from worker threads through an `mpsc`
//! channel, `App::on_key` / `App::on_msg` the *update* and `ui()` the *view*.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Gauge, List, ListItem, ListState, Paragraph, Wrap,
};
use ratatui::{DefaultTerminal, Frame};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::cli::{build_document, BuiltDocument, RECOMMENDED_MODEL_ID, RECOMMENDED_MODEL_QUANT};
use crate::doc_options::DocSize;
use crate::llama_server::{is_cpu_only_build, LlamaServerManager, ModelRole};
use crate::llm_client::{GenerateOptions, LlmClient};
use crate::model_downloader::{load_models_catalog, DownloadManager, DownloadState, DownloadStatus};
use crate::office_bridge::OfficeBridge;
use crate::paths::KofuPaths;
use crate::rag_engine::{load_base_rag, load_muda_rag, retrieve_fused_context, RagHit};
use crate::style_guides::load_style_guides;
use crate::telemetry::{memory_snapshot, token_usage, MemorySnapshot};

const CYAN: Color = Color::Rgb(0, 245, 212);
const INDIGO: Color = Color::Rgb(99, 102, 241);
const VIOLET: Color = Color::Rgb(168, 85, 247);
const MUTED: Color = Color::Rgb(113, 113, 122);
const TEXT: Color = Color::Rgb(244, 244, 246);
const DANGER: Color = Color::Rgb(248, 113, 113);
const WARN: Color = Color::Rgb(251, 191, 36);
const OK: Color = Color::Rgb(74, 222, 128);

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

const LOGO: [&str; 5] = [
    "           ",
    "    ▄█▄    ",
    "  ▄██▀██▄  ",
    "  ▀██▄██▀  ",
    "    ▀█▀    ",
];

const WORDMARK: [&str; 5] = [
    "█  █  ████  ████  █  █",
    "█ █   █  █  █     █  █",
    "██    █  █  ███   █  █",
    "█ █   █  █  █     █  █",
    "█  █  ████  █     ████",
];

/// `(command, description, needs_args)`
pub const COMMANDS: [(&str, &str, bool); 10] = [
    ("/model", "Cambiar de modelo (↑↓ + Enter)", false),
    ("/rag", "Buscar en la base RAG: /rag <consulta>", true),
    ("/archive", "Explorar los documentos generados", false),
    ("/usage", "RAM y tokens de la sesión", false),
    ("/size", "Tamaño del documento (↑↓ + Enter)", false),
    ("/style", "Estilo de escritura (↑↓ + Enter)", false),
    ("/doc", "Generar documento: /doc <word|pptx|excel> <tema>", true),
    ("/clear", "Limpiar la conversación", false),
    ("/help", "Mostrar ayuda y atajos", false),
    ("/exit", "Salir de Kofu", false),
];

/// Everything the TUI needs from the runtime created in `cli.rs`.
pub struct TuiContext {
    pub paths: KofuPaths,
    pub llm: Arc<LlmClient>,
    pub office: Arc<OfficeBridge>,
    pub llama_server: Option<Arc<Mutex<LlamaServerManager>>>,
    pub initial_model: Option<String>,
    pub initial_size: DocSize,
    pub initial_style: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    User,
    Assistant,
    System,
    Error,
    Activity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivityStatus {
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone)]
struct ActivityMeta {
    verb: &'static str,
    label: String,
    detail: String,
    status: ActivityStatus,
    started_at: Instant,
    elapsed_ms: Option<u64>,
}

#[derive(Debug, Clone)]
struct ChatEntry {
    role: Role,
    text: String,
    activity: Option<ActivityMeta>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerKind {
    Model,
    Size,
    Style,
}

#[derive(Debug, Clone)]
struct PickerItem {
    value: String,
    label: String,
    detail: String,
}

#[derive(Debug, Clone)]
struct ArchiveEntry {
    name: String,
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

enum Overlay {
    None,
    Picker {
        kind: PickerKind,
        title: String,
        items: Vec<PickerItem>,
        selected: usize,
        catalog_view: bool,
    },
    Download {
        status: DownloadStatus,
    },
    Rag {
        query: String,
        hits: Vec<RagHit>,
        selected: usize,
    },
    Archive {
        entries: Vec<ArchiveEntry>,
        selected: usize,
    },
    Usage,
    Help,
}

enum AppMsg {
    Chunk(String),
    Done,
    Error(String),
    Activity {
        verb: &'static str,
        label: String,
        summary: String,
        detail: String,
        status: ActivityStatus,
    },
    DocProgress(u8, String),
    DocDone(Result<BuiltDocument, String>),
    DlProgress(DownloadStatus),
    DlDone {
        model_id: String,
        result: Result<String, String>,
    },
}

/// The TUI *Model*.
pub struct App {
    ctx: TuiContext,
    active_model: Option<String>,
    size: DocSize,
    style: Option<String>,
    entries: Vec<ChatEntry>,
    input: String,
    cursor: usize,
    history: Vec<String>,
    hist_idx: Option<usize>,
    popup_sel: usize,
    overlay: Overlay,
    scroll: usize,
    streaming: bool,
    doc_status: Option<(u8, String)>,
    spinner: usize,
    tx: Sender<AppMsg>,
    rx: Receiver<AppMsg>,
    cancel: Arc<AtomicBool>,
    downloads: DownloadManager,
    dl_active_model: Option<String>,
    verbose: bool,
    mem: MemorySnapshot,
    mem_at: Instant,
    quit: bool,
}

// ───────────────────────────── helpers ─────────────────────────────

fn lerp(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t.clamp(0.0, 1.0)).round() as u8
}

fn gradient(t: f32) -> Color {
    Color::Rgb(lerp(0, 99, t), lerp(245, 102, t), lerp(212, 241, t))
}

fn byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map(|(i, _)| i).unwrap_or(s.len())
}

fn truncate_right(s: &str, max: usize) -> String {
    if UnicodeWidthStr::width(s) <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    for ch in s.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw + 1 > max {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

fn truncate_left(s: &str, max: usize) -> String {
    if UnicodeWidthStr::width(s) <= max {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out: Vec<char> = Vec::new();
    let mut w = 0;
    for ch in chars.iter().rev() {
        let cw = UnicodeWidthChar::width(*ch).unwrap_or(0);
        if w + cw + 1 > max {
            break;
        }
        out.push(*ch);
        w += cw;
    }
    out.reverse();
    format!("…{}", out.into_iter().collect::<String>())
}

/// Greedy word wrap honouring explicit newlines and wide characters.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(4);
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        let mut cur = String::new();
        let mut cur_w = 0usize;
        for word in raw.split(' ') {
            let ww = UnicodeWidthStr::width(word);
            let sep = if cur.is_empty() { 0 } else { 1 };
            if cur_w + sep + ww <= width {
                if sep == 1 {
                    cur.push(' ');
                }
                cur.push_str(word);
                cur_w += sep + ww;
                continue;
            }
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
                cur_w = 0;
            }
            if ww <= width {
                cur.push_str(word);
                cur_w = ww;
            } else {
                for ch in word.chars() {
                    let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
                    if cur_w + cw > width {
                        lines.push(std::mem::take(&mut cur));
                        cur_w = 0;
                    }
                    cur.push(ch);
                    cur_w += cw;
                }
            }
        }
        lines.push(cur);
    }
    lines
}

fn fmt_bytes(n: u64) -> String {
    if n >= 1_048_576 {
        format!("{:.1} MB", n as f64 / 1_048_576.0)
    } else if n >= 1024 {
        format!("{:.0} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

fn fmt_age(t: SystemTime) -> String {
    let secs = SystemTime::now().duration_since(t).map(|d| d.as_secs()).unwrap_or(0);
    match secs {
        0..=59 => format!("hace {secs} s"),
        60..=3599 => format!("hace {} min", secs / 60),
        3600..=86399 => format!("hace {} h", secs / 3600),
        _ => format!("hace {} d", secs / 86400),
    }
}

fn open_path(path: &Path) {
    #[cfg(target_os = "linux")]
    let mut cmd = Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", ""]);
        c
    };
    let _ = cmd
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

// ───────────────────────────── model / update ─────────────────────────────

impl App {
    pub fn new(ctx: TuiContext) -> Self {
        let (tx, rx) = mpsc::channel();
        let active_model = ctx
            .initial_model
            .clone()
            .or_else(|| ctx.llm.resolve_model(None).ok());
        let size = ctx.initial_size;
        let style = ctx.initial_style.clone();
        let mut app = Self {
            ctx,
            active_model,
            size,
            style,
            entries: Vec::new(),
            input: String::new(),
            cursor: 0,
            history: Vec::new(),
            hist_idx: None,
            popup_sel: 0,
            overlay: Overlay::None,
            scroll: 0,
            streaming: false,
            doc_status: None,
            spinner: 0,
            tx,
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
            downloads: DownloadManager::new(),
            dl_active_model: None,
            verbose: false,
            mem: memory_snapshot(),
            mem_at: Instant::now(),
            quit: false,
        };
        app.system(format!(
            "Bienvenido a Kofu. Escribe un mensaje o '/' para ver los comandos. Modelo recomendado: {RECOMMENDED_MODEL_ID} ({RECOMMENDED_MODEL_QUANT})."
        ));
        app
    }

    fn busy(&self) -> bool {
        self.streaming || self.doc_status.is_some()
    }

    fn system(&mut self, text: impl Into<String>) {
        self.entries.push(ChatEntry {
            role: Role::System,
            text: text.into(),
            activity: None,
        });
        self.scroll = 0;
    }

    fn error(&mut self, text: impl Into<String>) {
        self.entries.push(ChatEntry {
            role: Role::Error,
            text: text.into(),
            activity: None,
        });
        self.scroll = 0;
    }

    fn finish_running_activities(&mut self, final_status: ActivityStatus) {
        for e in self.entries.iter_mut().rev() {
            if let Some(ref mut act) = e.activity {
                if act.status == ActivityStatus::Running {
                    act.status = final_status;
                    if act.elapsed_ms.is_none() {
                        act.elapsed_ms = Some(act.started_at.elapsed().as_millis() as u64);
                    }
                }
            }
        }
    }

    fn push_activity(
        &mut self,
        verb: &'static str,
        label: impl Into<String>,
        summary: impl Into<String>,
        detail: impl Into<String>,
        status: ActivityStatus,
    ) {
        if status == ActivityStatus::Running {
            self.finish_running_activities(ActivityStatus::Done);
        }
        self.entries.push(ChatEntry {
            role: Role::Activity,
            text: summary.into(),
            activity: Some(ActivityMeta {
                verb,
                label: label.into(),
                detail: detail.into(),
                status,
                started_at: Instant::now(),
                elapsed_ms: if status == ActivityStatus::Running {
                    None
                } else {
                    Some(0)
                },
            }),
        });
        self.scroll = 0;
    }

    fn style_label(&self) -> String {
        match self.style.as_deref() {
            None => "Auto".to_string(),
            Some(id) => load_style_guides()
                .iter()
                .find(|g| g.id == id)
                .map(|g| g.label.clone())
                .unwrap_or_else(|| id.to_string()),
        }
    }

    fn suggestions(&self) -> Vec<(&'static str, &'static str, bool)> {
        if !self.input.starts_with('/') || self.input.contains(' ') {
            return Vec::new();
        }
        COMMANDS
            .iter()
            .copied()
            .filter(|(c, _, _)| c.starts_with(self.input.as_str()))
            .collect()
    }

    // ---- input editing ----

    fn insert_char(&mut self, c: char) {
        let at = byte_index(&self.input, self.cursor);
        self.input.insert(at, c);
        self.cursor += 1;
        self.popup_sel = 0;
        self.hist_idx = None;
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let at = byte_index(&self.input, self.cursor - 1);
        self.input.remove(at);
        self.cursor -= 1;
        self.popup_sel = 0;
    }

    fn delete(&mut self) {
        if self.cursor < self.input.chars().count() {
            let at = byte_index(&self.input, self.cursor);
            self.input.remove(at);
        }
    }

    fn set_input(&mut self, s: String) {
        self.cursor = s.chars().count();
        self.input = s;
        self.popup_sel = 0;
    }

    // ---- keys ----

    pub fn on_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl {
            match key.code {
                KeyCode::Char('c') => {
                    if self.busy() {
                        self.cancel.store(true, Ordering::Release);
                        self.system("Generación cancelada.");
                    } else {
                        self.quit = true;
                    }
                    return;
                }
                KeyCode::Char('d') => {
                    self.quit = true;
                    return;
                }
                KeyCode::Char('o') => {
                    self.verbose = !self.verbose;
                    self.scroll = 0;
                    return;
                }
                _ => {}
            }
        }
        if !matches!(self.overlay, Overlay::None) {
            self.on_overlay_key(key);
            return;
        }
        if ctrl {
            match key.code {
                KeyCode::Char('u') => self.set_input(String::new()),
                KeyCode::Char('a') => self.cursor = 0,
                KeyCode::Char('e') => self.cursor = self.input.chars().count(),
                KeyCode::Char('l') => self.entries.clear(),
                _ => {}
            }
            return;
        }
        let sugg = self.suggestions();
        match key.code {
            KeyCode::Char(c) => self.insert_char(c),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.input.chars().count()),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.input.chars().count(),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_add(5),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(5),
            KeyCode::Esc => {
                if self.busy() {
                    self.cancel.store(true, Ordering::Release);
                    self.system("Generación cancelada.");
                } else {
                    self.set_input(String::new());
                }
            }
            KeyCode::Up => {
                if !sugg.is_empty() {
                    self.popup_sel = if self.popup_sel == 0 { sugg.len() - 1 } else { self.popup_sel - 1 };
                } else if !self.history.is_empty() {
                    let idx = match self.hist_idx {
                        None => self.history.len() - 1,
                        Some(i) => i.saturating_sub(1),
                    };
                    self.hist_idx = Some(idx);
                    let h = self.history[idx].clone();
                    self.set_input(h);
                }
            }
            KeyCode::Down => {
                if !sugg.is_empty() {
                    self.popup_sel = (self.popup_sel + 1) % sugg.len();
                } else if let Some(i) = self.hist_idx {
                    if i + 1 < self.history.len() {
                        self.hist_idx = Some(i + 1);
                        let h = self.history[i + 1].clone();
                        self.set_input(h);
                    } else {
                        self.hist_idx = None;
                        self.set_input(String::new());
                    }
                }
            }
            KeyCode::Tab => {
                if let Some((cmd, _, args)) = sugg.get(self.popup_sel.min(sugg.len().saturating_sub(1))) {
                    self.set_input(if *args { format!("{cmd} ") } else { cmd.to_string() });
                }
            }
            KeyCode::Enter => {
                if let Some((cmd, _, args)) = sugg.get(self.popup_sel.min(sugg.len().saturating_sub(1))) {
                    if self.input != *cmd {
                        if *args {
                            self.set_input(format!("{cmd} "));
                            return;
                        }
                        self.set_input(cmd.to_string());
                    }
                }
                self.submit();
            }
            _ => {}
        }
    }

    fn on_overlay_key(&mut self, key: KeyEvent) {
        let code = key.code;
        match &mut self.overlay {
            Overlay::Picker {
                kind,
                items,
                selected,
                catalog_view,
                ..
            } => match code {
                KeyCode::Up | KeyCode::Char('k') => {
                    *selected = if *selected == 0 {
                        items.len().saturating_sub(1)
                    } else {
                        *selected - 1
                    };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    *selected = (*selected + 1) % items.len().max(1);
                }
                KeyCode::Home => *selected = 0,
                KeyCode::End => *selected = items.len().saturating_sub(1),
                KeyCode::Tab if *kind == PickerKind::Model => {
                    let next_view = !*catalog_view;
                    self.open_model_picker(next_view);
                }
                KeyCode::Esc | KeyCode::Char('q') => self.overlay = Overlay::None,
                KeyCode::Enter => {
                    if let Overlay::Picker {
                        kind,
                        items,
                        selected,
                        ..
                    } = std::mem::replace(&mut self.overlay, Overlay::None)
                    {
                        if let Some(item) = items.get(selected) {
                            self.apply_pick(kind, item.clone());
                        }
                    }
                }
                _ => {}
            },
            Overlay::Download { status } => {
                if matches!(code, KeyCode::Esc | KeyCode::Char('q')) {
                    let mid = status.model_id.clone();
                    self.downloads.cancel(&mid);
                    self.dl_active_model = None;
                    self.overlay = Overlay::None;
                    self.system(format!("Descarga cancelada: {mid}"));
                }
            }
            Overlay::Rag { hits, selected, .. } => match code {
                KeyCode::Up | KeyCode::Char('k') => {
                    *selected = if *selected == 0 { hits.len().saturating_sub(1) } else { *selected - 1 };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    *selected = (*selected + 1) % hits.len().max(1);
                }
                KeyCode::Esc | KeyCode::Char('q') => self.overlay = Overlay::None,
                KeyCode::Enter => {
                    if let Overlay::Rag { hits, selected, .. } =
                        std::mem::replace(&mut self.overlay, Overlay::None)
                    {
                        if let Some(h) = hits.get(selected) {
                            let msg = format!("RAG · {}\n{}", h.citation, h.text);
                            self.system(msg);
                        }
                    }
                }
                _ => {}
            },
            Overlay::Archive { entries, selected } => match code {
                KeyCode::Up | KeyCode::Char('k') => {
                    *selected = if *selected == 0 { entries.len().saturating_sub(1) } else { *selected - 1 };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    *selected = (*selected + 1) % entries.len().max(1);
                }
                KeyCode::Char('o') => {
                    if let Some(e) = entries.get(*selected) {
                        open_path(&e.path);
                    }
                }
                KeyCode::Esc | KeyCode::Char('q') => self.overlay = Overlay::None,
                KeyCode::Enter => {
                    if let Overlay::Archive { entries, selected } =
                        std::mem::replace(&mut self.overlay, Overlay::None)
                    {
                        if let Some(e) = entries.get(selected) {
                            let msg = format!("Archivo: {}", e.path.display());
                            self.system(msg);
                        }
                    }
                }
                _ => {}
            },
            Overlay::Usage | Overlay::Help => {
                if matches!(code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) {
                    self.overlay = Overlay::None;
                }
            }
            Overlay::None => {}
        }
    }

    fn apply_pick(&mut self, kind: PickerKind, item: PickerItem) {
        match kind {
            PickerKind::Model => {
                if item.value == "__download_catalog__" {
                    self.open_model_picker(true);
                    return;
                }
                if item.value == "__installed_only__" {
                    self.open_model_picker(false);
                    return;
                }
                let local = self.ctx.llm.list_models(false);
                if local.iter().any(|m| m == &item.value) {
                    self.active_model = Some(item.value.clone());
                    self.system(format!("Modelo activo: {}", item.value));
                } else {
                    self.start_model_download(item.value);
                }
            }
            PickerKind::Size => {
                if let Some(s) = DocSize::from_id(&item.value) {
                    self.size = s;
                    self.system(format!("Tamaño de documento: {} — {}", s.label(), s.description()));
                }
            }
            PickerKind::Style => {
                self.style = if item.value == "auto" { None } else { Some(item.value) };
                self.system(format!("Estilo de escritura: {}", self.style_label()));
            }
        }
    }

    fn start_model_download(&mut self, model_id: String) {
        let ollama_url =
            std::env::var("OLLAMA_URL").unwrap_or_else(|_| "http://127.0.0.1:11434".to_string());
        match self.downloads.start_download(
            &model_id,
            "auto",
            &self.ctx.paths.models_dir,
            &ollama_url,
            |_| {},
        ) {
            Ok(initial) => {
                self.dl_active_model = Some(model_id.clone());
                self.overlay = Overlay::Download { status: initial };
                let mgr = self.downloads.clone();
                let tx = self.tx.clone();
                let llm = Arc::clone(&self.ctx.llm);
                thread::spawn(move || loop {
                    if let Some(st) = mgr.get_status(&model_id) {
                        match st.state {
                            DownloadState::Completed => {
                                llm.invalidate_cache();
                                let detail = st
                                    .target_path
                                    .as_ref()
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_else(|| model_id.clone());
                                let _ = tx.send(AppMsg::DlDone {
                                    model_id,
                                    result: Ok(detail),
                                });
                                break;
                            }
                            DownloadState::Failed => {
                                let _ = tx.send(AppMsg::DlDone {
                                    model_id,
                                    result: Err(st
                                        .error
                                        .unwrap_or_else(|| "error desconocido".to_string())),
                                });
                                break;
                            }
                            DownloadState::Cancelled => {
                                break;
                            }
                            DownloadState::Queued | DownloadState::Downloading => {
                                let _ = tx.send(AppMsg::DlProgress(st));
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(120));
                });
            }
            Err(err) => {
                self.error(format!("No se pudo iniciar la descarga de {model_id}: {err}"));
            }
        }
    }

    // ---- commands ----

    fn submit(&mut self) {
        let text = self.input.trim().to_string();
        self.set_input(String::new());
        self.hist_idx = None;
        if text.is_empty() {
            return;
        }
        self.history.push(text.clone());
        if text.starts_with('/') {
            self.run_command(&text);
        } else {
            self.start_chat(text);
        }
    }

    fn model_items(&self, show_catalog: bool) -> (Vec<PickerItem>, usize) {
        let local = self.ctx.llm.list_models(false);
        let mut items: Vec<PickerItem> = if show_catalog {
            let mut list: Vec<PickerItem> = load_models_catalog()
                .models
                .iter()
                .filter(|m| !local.iter().any(|inst| inst.eq_ignore_ascii_case(&m.id)))
                .map(|m| PickerItem {
                    value: m.id.clone(),
                    label: m.id.clone(),
                    detail: format!(
                        "↓ {} · {}",
                        m.gguf_quant.as_deref().unwrap_or("auto"),
                        m.size_label
                    ),
                })
                .collect();
            list.push(PickerItem {
                value: "__installed_only__".to_string(),
                label: "← Volver a modelos descargados".to_string(),
                detail: format!("{} instalados", local.len()),
            });
            list
        } else {
            let mut list: Vec<PickerItem> = local
                .iter()
                .map(|m| PickerItem {
                    value: m.clone(),
                    label: m.clone(),
                    detail: "● descargado".to_string(),
                })
                .collect();
            list.push(PickerItem {
                value: "__download_catalog__".to_string(),
                label: "↓ Descargar otro modelo del catálogo…".to_string(),
                detail: "Tab".to_string(),
            });
            list
        };
        if items.is_empty() {
            items.push(PickerItem {
                value: "__download_catalog__".to_string(),
                label: "↓ Descargar otro modelo del catálogo…".to_string(),
                detail: "Tab".to_string(),
            });
        }
        let sel = self
            .active_model
            .as_ref()
            .and_then(|a| items.iter().position(|i| &i.value == a))
            .unwrap_or(0);
        (items, sel)
    }

    fn open_model_picker(&mut self, show_catalog: bool) {
        let (items, selected) = self.model_items(show_catalog);
        let title = if show_catalog {
            " Descargar modelo (catálogo) ".to_string()
        } else {
            " Modelos descargados ".to_string()
        };
        self.overlay = Overlay::Picker {
            kind: PickerKind::Model,
            title,
            items,
            selected,
            catalog_view: show_catalog,
        };
    }

    fn open_picker(&mut self, kind: PickerKind) {
        if kind == PickerKind::Model {
            self.open_model_picker(false);
            return;
        }
        let (title, items, selected) = match kind {
            PickerKind::Model => unreachable!(),
            PickerKind::Size => {
                let items: Vec<PickerItem> = DocSize::ALL
                    .iter()
                    .map(|s| PickerItem {
                        value: s.id().to_string(),
                        label: s.label().to_string(),
                        detail: s.description().to_string(),
                    })
                    .collect();
                let sel = DocSize::ALL.iter().position(|s| *s == self.size).unwrap_or(1);
                (" Tamaño del documento ".to_string(), items, sel)
            }
            PickerKind::Style => {
                let mut items = vec![PickerItem {
                    value: "auto".to_string(),
                    label: "Automático".to_string(),
                    detail: "Detecta el estilo según el tema y la plantilla".to_string(),
                }];
                for g in load_style_guides() {
                    items.push(PickerItem {
                        value: g.id.clone(),
                        label: g.label.clone(),
                        detail: format!("{} · {}", g.format.to_uppercase(), g.tone),
                    });
                }
                let sel = self
                    .style
                    .as_ref()
                    .and_then(|s| items.iter().position(|i| &i.value == s))
                    .unwrap_or(0);
                (" Estilo de escritura ".to_string(), items, sel)
            }
        };
        self.overlay = Overlay::Picker {
            kind,
            title,
            items,
            selected,
            catalog_view: false,
        };
    }

    fn run_command(&mut self, text: &str) {
        let mut parts = text.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("");
        let arg = parts.next().unwrap_or("").trim().to_string();
        match cmd {
            "/exit" | "/quit" => self.quit = true,
            "/help" => self.overlay = Overlay::Help,
            "/clear" => {
                self.entries.clear();
                self.scroll = 0;
            }
            "/usage" => {
                self.mem = memory_snapshot();
                self.mem_at = Instant::now();
                self.overlay = Overlay::Usage;
            }
            "/model" => {
                if arg.is_empty() {
                    self.open_model_picker(false);
                } else if matches!(arg.as_str(), "all" | "catalog" | "download") {
                    self.open_model_picker(true);
                } else {
                    self.apply_pick(
                        PickerKind::Model,
                        PickerItem { value: arg.clone(), label: arg, detail: String::new() },
                    );
                }
            }
            "/size" => {
                if let Some(s) = DocSize::from_id(&arg) {
                    self.apply_pick(
                        PickerKind::Size,
                        PickerItem { value: s.id().into(), label: s.label().into(), detail: String::new() },
                    );
                } else {
                    self.open_picker(PickerKind::Size);
                }
            }
            "/style" => {
                if !arg.is_empty() && (arg == "auto" || load_style_guides().iter().any(|g| g.id == arg)) {
                    self.apply_pick(
                        PickerKind::Style,
                        PickerItem { value: arg.clone(), label: arg, detail: String::new() },
                    );
                } else {
                    self.open_picker(PickerKind::Style);
                }
            }
            "/rag" => {
                if arg.is_empty() {
                    self.system("Uso: /rag <consulta>");
                } else {
                    let hits = load_base_rag().retrieve_bm25(&arg, 8);
                    if hits.is_empty() {
                        self.system(format!("RAG: sin coincidencias para «{arg}» (NO_DATA)."));
                    } else {
                        self.overlay = Overlay::Rag { query: arg, hits, selected: 0 };
                    }
                }
            }
            "/archive" => {
                let entries = self.list_archive();
                if entries.is_empty() {
                    let dir = self.ctx.paths.output_dir.display().to_string();
                    self.system(format!("No hay documentos generados todavía en {dir}"));
                } else {
                    self.overlay = Overlay::Archive { entries, selected: 0 };
                }
            }
            "/doc" => self.start_doc(&arg),
            other => self.error(format!("Comando desconocido: {other}. Escribe /help.")),
        }
    }

    fn list_archive(&self) -> Vec<ArchiveEntry> {
        let mut out = Vec::new();
        if let Ok(rd) = fs::read_dir(&self.ctx.paths.output_dir) {
            for e in rd.flatten() {
                let path = e.path();
                let ext = path
                    .extension()
                    .and_then(|x| x.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !matches!(ext.as_str(), "docx" | "pptx" | "xlsx" | "md" | "json" | "txt" | "pdf") {
                    continue;
                }
                if let Ok(meta) = e.metadata() {
                    if meta.is_file() {
                        out.push(ArchiveEntry {
                            name: e.file_name().to_string_lossy().to_string(),
                            path,
                            size: meta.len(),
                            modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        });
                    }
                }
            }
        }
        out.sort_by(|a, b| b.modified.cmp(&a.modified));
        out.truncate(200);
        out
    }

    fn start_chat(&mut self, prompt: String) {
        if self.busy() {
            self.system("Espera a que termine la tarea actual (Esc para cancelar).");
            return;
        }
        self.entries.push(ChatEntry {
            role: Role::User,
            text: prompt.clone(),
            activity: None,
        });
        let model_label = self
            .active_model
            .clone()
            .unwrap_or_else(|| "auto".to_string());
        self.push_activity(
            "Run",
            "LLM Stream",
            format!("invocando {model_label}…"),
            format!("modelo={model_label}\nprompt_chars={}", prompt.chars().count()),
            ActivityStatus::Running,
        );
        self.entries.push(ChatEntry {
            role: Role::Assistant,
            text: String::new(),
            activity: None,
        });
        self.scroll = 0;
        self.streaming = true;
        self.cancel.store(false, Ordering::Release);

        let llm = Arc::clone(&self.ctx.llm);
        let llama_server = self.ctx.llama_server.clone();
        let exec_dir = self.ctx.paths.exec_dir.clone();
        let tx = self.tx.clone();
        let cancel = Arc::clone(&self.cancel);
        let model = self.active_model.clone();
        thread::spawn(move || {
            if is_cpu_only_build(&exec_dir) {
                if let Some(ref mgr_arc) = llama_server {
                    if let Ok(mut mgr) = mgr_arc.lock() {
                        if let Ok(Some(swapped)) = mgr.hot_swap_for_role(ModelRole::Chat, &exec_dir)
                        {
                            llm.invalidate_cache();
                            let _ = tx.send(AppMsg::Activity {
                                verb: "Run",
                                label: "Hot-Swap".to_string(),
                                summary: format!("chat → {swapped}"),
                                detail: "perfil=cpu-only\nrol=Chat (LFM3-1.7B)".to_string(),
                                status: ActivityStatus::Done,
                            });
                        }
                    }
                }
            }
            let rag_start = Instant::now();
            let base = load_base_rag();
            let fused = retrieve_fused_context(None, base, &prompt, 1600, None);
            let rag_ms = rag_start.elapsed().as_millis();
            let total_sources = fused.user_sources.len()
                + fused.wiki_sources.len()
                + fused.muda_rag_sources.len();
            let _ = tx.send(AppMsg::Activity {
                verb: "Explored",
                label: "RAG BM25".to_string(),
                summary: format!(
                    "{} docs · {total_sources} fuentes ({rag_ms} ms)",
                    base.docs.len()
                ),
                detail: format!(
                    "muda_sources={:?}\nwiki_sources={:?}\ncontext_chars={}",
                    fused.muda_rag_sources,
                    fused.wiki_sources,
                    fused.context_block.chars().count()
                ),
                status: ActivityStatus::Done,
            });
            let mut opts = GenerateOptions::default();
            opts.model = model;
            if !fused.context_block.is_empty() {
                opts.system_prompt = Some(format!(
                    "Responde usando el siguiente contexto RAG cuando sea relevante. Si no hay datos suficientes, dilo con claridad.\n\n{}",
                    fused.context_block
                ));
            }
            let tx_chunk = tx.clone();
            match llm.generate_stream(&prompt, &opts, Some(&cancel), |c| {
                let _ = tx_chunk.send(AppMsg::Chunk(c.to_string()));
            }) {
                Ok(_) => {
                    let _ = tx.send(AppMsg::Done);
                }
                Err(e) => {
                    let _ = tx.send(AppMsg::Error(e.to_string()));
                }
            }
        });
    }

    fn start_doc(&mut self, arg: &str) {
        if self.busy() {
            self.system("Espera a que termine la tarea actual (Esc para cancelar).");
            return;
        }
        let mut it = arg.splitn(2, char::is_whitespace);
        let fmt = it.next().unwrap_or("").to_string();
        let topic = it.next().unwrap_or("").trim().to_string();
        if fmt.is_empty() || topic.is_empty() {
            self.system("Uso: /doc <word|pptx|excel> <tema>");
            return;
        }
        self.system(format!(
            "Generando {fmt} · tamaño {} · estilo {} …",
            self.size.label(),
            self.style_label()
        ));
        self.doc_status = Some((0, "Iniciando…".to_string()));
        self.cancel.store(false, Ordering::Release);

        let paths = self.ctx.paths.clone();
        let llm = Arc::clone(&self.ctx.llm);
        let office = Arc::clone(&self.ctx.office);
        let llama_server = self.ctx.llama_server.clone();
        let tx = self.tx.clone();
        let cancel = Arc::clone(&self.cancel);
        let model = self.active_model.clone();
        let size = self.size;
        let style = self.style.clone();
        thread::spawn(move || {
            if let Some(ref mgr_arc) = llama_server {
                if is_cpu_only_build(&paths.exec_dir) {
                    if let Ok(mut mgr) = mgr_arc.lock() {
                        if let Ok(Some(swapped)) =
                            mgr.hot_swap_for_role(ModelRole::Document, &paths.exec_dir)
                        {
                            llm.invalidate_cache();
                            let _ = tx.send(AppMsg::Activity {
                                verb: "Run",
                                label: "Hot-Swap".to_string(),
                                summary: format!("docs → {swapped}"),
                                detail: "perfil=cpu-only\nrol=Document (gemma-3-270m-muda)"
                                    .to_string(),
                                status: ActivityStatus::Done,
                            });
                        }
                    }
                }
            }
            let tx_p = tx.clone();
            let res = build_document(
                &paths,
                &llm,
                &office,
                &fmt,
                &topic,
                model,
                size,
                style.as_deref(),
                None,
                Some(&cancel),
                move |p, m| {
                    let _ = tx_p.send(AppMsg::DocProgress(p, m.to_string()));
                },
            );
            let _ = tx.send(AppMsg::DocDone(res));
        });
    }

    fn on_msg(&mut self, msg: AppMsg) {
        match msg {
            AppMsg::Chunk(c) => {
                if let Some(last) = self.entries.last_mut() {
                    if last.role == Role::Assistant {
                        last.text.push_str(&c);
                    }
                }
            }
            AppMsg::Done => {
                self.streaming = false;
                self.finish_running_activities(ActivityStatus::Done);
                if let Some(last) = self.entries.last_mut() {
                    if last.role == Role::Assistant && last.text.trim().is_empty() {
                        last.text = "(sin respuesta)".to_string();
                    }
                }
            }
            AppMsg::Error(e) => {
                self.streaming = false;
                self.finish_running_activities(ActivityStatus::Failed);
                if matches!(self.entries.last(), Some(l) if l.role == Role::Assistant && l.text.is_empty()) {
                    self.entries.pop();
                }
                self.error(format!("Error LLM: {e}"));
            }
            AppMsg::Activity {
                verb,
                label,
                summary,
                detail,
                status,
            } => {
                self.push_activity(verb, label, summary, detail, status);
            }
            AppMsg::DocProgress(p, m) => {
                self.doc_status = Some((p, m.clone()));
                let (verb, label) = classify_doc_progress(&m);
                self.push_activity(
                    verb,
                    label,
                    format!("[{p}%] {m}"),
                    format!(
                        "etapa={p}%\nmensaje={m}\nmodelo={}\ntamaño={} · estilo={}",
                        self.active_model.as_deref().unwrap_or("auto"),
                        self.size.label(),
                        self.style_label()
                    ),
                    ActivityStatus::Running,
                );
            }
            AppMsg::DocDone(res) => {
                self.doc_status = None;
                match res {
                    Ok(doc) => {
                        self.finish_running_activities(ActivityStatus::Done);
                        let rag = doc.rag_sources.len();
                        self.push_activity(
                            "Save",
                            doc.format.to_uppercase(),
                            format!("{} ({rag} fuentes RAG)", doc.path.display()),
                            format!(
                                "ruta={}\nformato={}\nfuentes_rag={:?}",
                                doc.path.display(),
                                doc.format,
                                doc.rag_sources
                            ),
                            ActivityStatus::Done,
                        );
                    }
                    Err(e) => {
                        self.finish_running_activities(ActivityStatus::Failed);
                        self.error(e);
                    }
                }
            }
            AppMsg::DlProgress(status) => {
                if self.dl_active_model.as_deref() == Some(status.model_id.as_str()) {
                    self.overlay = Overlay::Download { status };
                }
            }
            AppMsg::DlDone { model_id, result } => {
                if self.dl_active_model.as_deref() == Some(model_id.as_str()) {
                    self.dl_active_model = None;
                    if matches!(self.overlay, Overlay::Download { .. }) {
                        self.overlay = Overlay::None;
                    }
                }
                match result {
                    Ok(detail) => {
                        self.active_model = Some(model_id.clone());
                        self.system(format!("✔ Modelo descargado y activo: {model_id} ({detail})"));
                    }
                    Err(err) => self.error(format!("Error descargando {model_id}: {err}")),
                }
            }
        }
    }

    fn tick_memory(&mut self) {
        if self.mem_at.elapsed() >= Duration::from_secs(1) {
            self.mem = memory_snapshot();
            self.mem_at = Instant::now();
        }
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> io::Result<()> {
        loop {
            terminal.draw(|f| ui(f, &*self))?;
            if event::poll(Duration::from_millis(80))? {
                if let Event::Key(k) = event::read()? {
                    if k.kind == KeyEventKind::Press {
                        self.on_key(k);
                    }
                }
            } else {
                self.spinner = self.spinner.wrapping_add(1);
            }
            while let Ok(m) = self.rx.try_recv() {
                self.on_msg(m);
            }
            self.tick_memory();
            if self.quit {
                return Ok(());
            }
        }
    }
}

/// Runs the interactive TUI until the user exits.
pub fn run_tui(ctx: TuiContext) -> ExitCode {
    let mut app = App::new(ctx);
    let mut terminal = ratatui::init();
    let res = app.run(&mut terminal);
    ratatui::restore();
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error en la TUI: {e}");
            ExitCode::FAILURE
        }
    }
}

// ───────────────────────────── view ─────────────────────────────

fn ui(f: &mut Frame, app: &App) {
    let area = f.area();
    let compact = area.height < 18;
    let header_h = if compact { 3 } else { 7 };
    let rows = Layout::vertical([
        Constraint::Length(header_h),
        Constraint::Min(3),
        Constraint::Length(3),
        Constraint::Length(1),
    ])
    .split(area);

    draw_header(f, app, rows[0], compact);
    draw_chat(f, app, rows[1]);
    draw_input(f, app, rows[2]);
    draw_footer(f, app, rows[3]);
    draw_suggestions(f, app, rows[2]);

    match &app.overlay {
        Overlay::None => {}
        Overlay::Picker {
            kind,
            title,
            items,
            selected,
            catalog_view,
        } => draw_picker(f, app, area, *kind, title, items, *selected, *catalog_view),
        Overlay::Download { status } => draw_download(f, app, area, status),
        Overlay::Rag { query, hits, selected } => draw_rag(f, area, query, hits, *selected),
        Overlay::Archive { entries, selected } => draw_archive(f, area, entries, *selected),
        Overlay::Usage => draw_usage(f, app, area),
        Overlay::Help => draw_help(f, area),
    }
}

fn info_rows(app: &App, width: usize) -> Vec<Line<'static>> {
    let model = match &app.active_model {
        Some(m) => truncate_right(m, width),
        None => truncate_right(
            &format!("sin modelo · recomendado: {RECOMMENDED_MODEL_ID} ({RECOMMENDED_MODEL_QUANT})"),
            width,
        ),
    };
    let out_dir = truncate_left(&app.ctx.paths.output_dir.display().to_string(), width);
    let profile = format!("{} · {}", app.size.label(), app.style_label());
    let rag = format!(
        "{} docs · {} Muda-RAG-ES",
        load_base_rag().docs.len(),
        load_muda_rag().docs.len()
    );
    let label = |s: &str| Span::styled(format!("{s:<8}"), Style::default().fg(MUTED));
    let val = |s: String| Span::styled(s, Style::default().fg(TEXT));
    vec![
        Line::from(vec![
            Span::styled("Kofu AI ", Style::default().fg(CYAN).add_modifier(Modifier::BOLD)),
            Span::styled(
                format!("v{} · Neural Office", env!("CARGO_PKG_VERSION")),
                Style::default().fg(MUTED),
            ),
        ]),
        Line::from(vec![label("Modelo"), val(model)]),
        Line::from(vec![label("Salida"), val(out_dir)]),
        Line::from(vec![label("Perfil"), val(truncate_right(&profile, width))]),
        Line::from(vec![label("RAG"), val(truncate_right(&rag, width))]),
    ]
}

fn draw_header(f: &mut Frame, app: &App, area: Rect, compact: bool) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(INDIGO))
        .title(Span::styled(" KOFU ", Style::default().fg(CYAN).add_modifier(Modifier::BOLD)));
    if compact {
        let model = app.active_model.clone().unwrap_or_else(|| "sin modelo".into());
        let line = Line::from(vec![
            Span::styled("KOFU ", Style::default().fg(CYAN).add_modifier(Modifier::BOLD)),
            Span::styled(
                truncate_right(&model, area.width.saturating_sub(12) as usize),
                Style::default().fg(TEXT),
            ),
        ]);
        f.render_widget(Paragraph::new(line).block(block), area);
        return;
    }
    let art_w = LOGO[0].chars().count() + 2 + WORDMARK[0].chars().count() + 3;
    let info_w = (area.width as usize).saturating_sub(art_w + 2 + 8);
    let info = info_rows(app, info_w);
    let wm_w = WORDMARK[0].chars().count().max(1) as f32;
    let mut lines: Vec<Line> = Vec::new();
    for row in 0..5 {
        let mut spans: Vec<Span> = Vec::new();
        for ch in LOGO[row].chars() {
            let style = match ch {
                '█' => Style::default().fg(TEXT),
                ' ' => Style::default(),
                _ => Style::default().fg(CYAN),
            };
            spans.push(Span::styled(ch.to_string(), style));
        }
        spans.push(Span::raw("  "));
        for (i, ch) in WORDMARK[row].chars().enumerate() {
            let style = if ch == ' ' {
                Style::default()
            } else {
                Style::default().fg(gradient(i as f32 / wm_w)).add_modifier(Modifier::BOLD)
            };
            spans.push(Span::styled(ch.to_string(), style));
        }
        spans.push(Span::raw("   "));
        if let Some(extra) = info.get(row) {
            spans.extend(extra.spans.clone());
        }
        lines.push(Line::from(spans));
    }
    f.render_widget(Paragraph::new(lines).block(block), area);
}

fn classify_doc_progress(msg: &str) -> (&'static str, &'static str) {
    let low = msg.to_ascii_lowercase();
    if low.contains("rag") && low.contains("consultando") {
        ("Explored", "RAG Tool")
    } else if low.contains("fuentes rag") || low.contains("analizando tema") {
        ("Explored", "RAG & Style")
    } else if low.contains("muda-rag") {
        ("Run", "Muda-RAG")
    } else if low.contains("arquitectura") || low.contains("planificando") || low.contains("esquema") {
        ("Run", "JSON Architect")
    } else if low.contains("mapeando") || low.contains("escribiendo") || low.contains("guardando") {
        ("Save", "Office Builder")
    } else if low.contains("sección") || low.contains("seccion") || low.contains("redactando") || low.contains("diapositiva") {
        ("Write", "Section")
    } else {
        ("Run", "Pipeline")
    }
}

fn fmt_elapsed(ms: u64) -> String {
    if ms >= 1000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        format!("{ms}ms")
    }
}

fn draw_chat(f: &mut Frame, app: &App, area: Rect) {
    let block = Block::default()
        .borders(Borders::LEFT | Borders::RIGHT)
        .border_style(Style::default().fg(Color::Rgb(39, 39, 42)));
    let inner = block.inner(area);
    let width = inner.width.saturating_sub(3) as usize;
    let mut lines: Vec<Line> = Vec::new();
    let last_idx = app.entries.len().saturating_sub(1);
    for (idx, e) in app.entries.iter().enumerate() {
        if e.role == Role::Activity {
            if let Some(ref act) = e.activity {
                let (icon, icon_color) = match act.status {
                    ActivityStatus::Running => (SPINNER[app.spinner % SPINNER.len()], WARN),
                    ActivityStatus::Done => ("✓", OK),
                    ActivityStatus::Failed => ("✗", DANGER),
                };
                let verb_color = match act.verb {
                    "Explored" | "Read" => CYAN,
                    "Run" => VIOLET,
                    "Write" => INDIGO,
                    "Save" => OK,
                    _ => WARN,
                };
                let elapsed = match act.elapsed_ms {
                    Some(ms) if ms > 0 => format!("  {}", fmt_elapsed(ms)),
                    None => format!("  {}", fmt_elapsed(act.started_at.elapsed().as_millis() as u64)),
                    _ => String::new(),
                };
                let summary_max = width.saturating_sub(act.verb.len() + act.label.len() + elapsed.len() + 8);
                lines.push(Line::from(vec![
                    Span::styled(format!("{icon} "), Style::default().fg(icon_color)),
                    Span::styled(
                        format!("{}: ", act.verb),
                        Style::default().fg(verb_color).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(act.label.clone(), Style::default().fg(TEXT)),
                    Span::styled(
                        format!(" · {}", truncate_right(&e.text, summary_max.max(8))),
                        Style::default().fg(MUTED),
                    ),
                    Span::styled(elapsed, Style::default().fg(Color::Rgb(100, 116, 139))),
                ]));
                if app.verbose && !act.detail.trim().is_empty() {
                    let detail_lines: Vec<&str> = act.detail.lines().collect();
                    for (di, dl) in detail_lines.iter().enumerate() {
                        let branch = if di + 1 == detail_lines.len() { "  └─ " } else { "  ├─ " };
                        for (wi, wl) in wrap_text(dl, width.saturating_sub(6)).into_iter().enumerate() {
                            let pref = if wi == 0 { branch } else { "     " };
                            lines.push(Line::from(vec![
                                Span::styled(pref, Style::default().fg(Color::Rgb(63, 63, 70))),
                                Span::styled(wl, Style::default().fg(Color::Rgb(161, 161, 170))),
                            ]));
                        }
                    }
                }
                if app.verbose {
                    lines.push(Line::default());
                }
                continue;
            }
        }
        let (marker, color) = match e.role {
            Role::User => ("❯ ", CYAN),
            Role::Assistant => ("◆ ", VIOLET),
            Role::System => ("· ", WARN),
            Role::Error => ("✗ ", DANGER),
            Role::Activity => ("● ", INDIGO),
        };
        let body_color = match e.role {
            Role::System => MUTED,
            Role::Error => DANGER,
            _ => TEXT,
        };
        let mut wrapped = wrap_text(&e.text, width);
        if app.streaming && idx == last_idx && e.role == Role::Assistant {
            if let Some(l) = wrapped.last_mut() {
                l.push_str(&format!(" {}", SPINNER[app.spinner % SPINNER.len()]));
            }
        }
        for (i, l) in wrapped.into_iter().enumerate() {
            let prefix = if i == 0 {
                Span::styled(marker, Style::default().fg(color).add_modifier(Modifier::BOLD))
            } else {
                Span::raw("  ")
            };
            lines.push(Line::from(vec![prefix, Span::styled(l, Style::default().fg(body_color))]));
        }
        lines.push(Line::default());
    }
    let h = inner.height as usize;
    let total = lines.len();
    let max_scroll = total.saturating_sub(h);
    let scroll = app.scroll.min(max_scroll);
    let end = total - scroll;
    let start = end.saturating_sub(h);
    let slice: Vec<Line> = lines[start..end].to_vec();
    f.render_widget(Paragraph::new(slice).block(block), area);
}

fn draw_input(f: &mut Frame, app: &App, area: Rect) {
    let busy = app.busy();
    let border = if busy { WARN } else { CYAN };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border))
        .title(Span::styled(
            if busy { " procesando… " } else { " ❯ " },
            Style::default().fg(border),
        ));
    let inner = block.inner(area);
    let width = inner.width.saturating_sub(1) as usize;
    let chars: Vec<char> = app.input.chars().collect();
    let mut start = 0usize;
    while chars[start..app.cursor.min(chars.len())]
        .iter()
        .map(|c| UnicodeWidthChar::width(*c).unwrap_or(0))
        .sum::<usize>()
        >= width
        && start < app.cursor
    {
        start += 1;
    }
    let visible: String = chars[start..].iter().collect();
    f.render_widget(
        Paragraph::new(Span::styled(visible, Style::default().fg(TEXT))).block(block),
        area,
    );
    if matches!(app.overlay, Overlay::None) {
        let cx: usize = chars[start..app.cursor.min(chars.len())]
            .iter()
            .map(|c| UnicodeWidthChar::width(*c).unwrap_or(0))
            .sum();
        f.set_cursor_position((inner.x + cx as u16, inner.y));
    }
}

fn draw_suggestions(f: &mut Frame, app: &App, input_area: Rect) {
    if !matches!(app.overlay, Overlay::None) {
        return;
    }
    let sugg = app.suggestions();
    if sugg.is_empty() {
        return;
    }
    let h = (sugg.len() as u16 + 2).min(input_area.y);
    if h < 3 {
        return;
    }
    let rect = Rect {
        x: input_area.x + 1,
        y: input_area.y - h,
        width: input_area.width.saturating_sub(2).min(78),
        height: h,
    };
    let items: Vec<ListItem> = sugg
        .iter()
        .map(|(c, d, _)| {
            ListItem::new(Line::from(vec![
                Span::styled(format!("{c:<10}"), Style::default().fg(CYAN).add_modifier(Modifier::BOLD)),
                Span::styled(d.to_string(), Style::default().fg(MUTED)),
            ]))
        })
        .collect();
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(INDIGO)),
        )
        .highlight_style(Style::default().bg(Color::Rgb(39, 39, 52)).add_modifier(Modifier::BOLD))
        .highlight_symbol("▸ ");
    let mut st = ListState::default().with_selected(Some(app.popup_sel.min(sugg.len() - 1)));
    f.render_widget(Clear, rect);
    f.render_stateful_widget(list, rect, &mut st);
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let tok = token_usage();
    let left = if let Some((pct, msg)) = &app.doc_status {
        Line::from(vec![
            Span::styled(
                format!("{} ", SPINNER[app.spinner % SPINNER.len()]),
                Style::default().fg(WARN),
            ),
            Span::styled(format!("{pct}% {msg}"), Style::default().fg(WARN)),
            Span::styled("  (Esc cancela)", Style::default().fg(MUTED)),
        ])
    } else if app.streaming {
        Line::from(vec![
            Span::styled(
                format!("{} ", SPINNER[app.spinner % SPINNER.len()]),
                Style::default().fg(VIOLET),
            ),
            Span::styled("Generando…  (Esc cancela)", Style::default().fg(VIOLET)),
        ])
    } else {
        let verbose_hint = if app.verbose {
            "Ctrl+O contraer"
        } else {
            "Ctrl+O expandir"
        };
        Line::from(Span::styled(
            format!("/ comandos · ↑↓ navegar · Tab completar · {verbose_hint} · Ctrl+C salir"),
            Style::default().fg(MUTED),
        ))
    };
    let right = format!(
        "RAM {:.0} MB · tok {} ",
        app.mem.process_rss_mb + app.mem.llama_server_rss_mb.unwrap_or(0.0),
        tok.total_tokens
    );
    let rw = right.chars().count() as u16;
    let cols = Layout::horizontal([Constraint::Min(1), Constraint::Length(rw)]).split(area);
    f.render_widget(Paragraph::new(left), cols[0]);
    f.render_widget(
        Paragraph::new(Span::styled(right, Style::default().fg(OK))),
        cols[1],
    );
}

fn popup_block(title: &str, hint: &str) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(CYAN))
        .title(Span::styled(title.to_string(), Style::default().fg(CYAN).add_modifier(Modifier::BOLD)))
        .title_bottom(Line::from(Span::styled(format!(" {hint} "), Style::default().fg(MUTED))))
}

fn draw_picker(
    f: &mut Frame,
    app: &App,
    area: Rect,
    kind: PickerKind,
    title: &str,
    items: &[PickerItem],
    selected: usize,
    catalog_view: bool,
) {
    let rect = centered(area, 92, (items.len() as u16 + 2).clamp(6, area.height.saturating_sub(4).max(6)));
    let current: Option<String> = match kind {
        PickerKind::Model => app.active_model.clone(),
        PickerKind::Size => Some(app.size.id().to_string()),
        PickerKind::Style => Some(app.style.clone().unwrap_or_else(|| "auto".into())),
    };
    let w = rect.width.saturating_sub(6) as usize;
    let label_w = (w * 55 / 100).max(10);
    let list_items: Vec<ListItem> = items
        .iter()
        .map(|i| {
            let mark = if current.as_deref() == Some(i.value.as_str()) { "●" } else { " " };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{mark} "), Style::default().fg(OK)),
                Span::styled(
                    format!("{:<label_w$}", truncate_right(&i.label, label_w)),
                    Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_right(&i.detail, w.saturating_sub(label_w + 2)),
                    Style::default().fg(MUTED),
                ),
            ]))
        })
        .collect();
    let hint = if kind == PickerKind::Model {
        if catalog_view {
            "↑↓ navegar · Enter descargar · Tab instalados · Esc cerrar"
        } else {
            "↑↓ navegar · Enter elegir · Tab catálogo · Esc cerrar"
        }
    } else {
        "↑↓ navegar · Enter elegir · Esc cerrar"
    };
    let list = List::new(list_items)
        .block(popup_block(title, hint))
        .highlight_style(Style::default().bg(Color::Rgb(39, 39, 52)))
        .highlight_symbol("▸ ");
    let mut st = ListState::default().with_selected(Some(selected));
    f.render_widget(Clear, rect);
    f.render_stateful_widget(list, rect, &mut st);
}

fn draw_download(f: &mut Frame, app: &App, area: Rect, st: &DownloadStatus) {
    let rect = centered(area, 78, 9);
    f.render_widget(Clear, rect);
    let block = popup_block(" Descargando modelo ", "Esc cancelar");
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .margin(1)
    .split(inner);

    let pct = st.progress_pct.clamp(0.0, 100.0);
    let bytes_text = match st.total_bytes {
        Some(total) if total > 0 => format!("{} / {}", fmt_bytes(st.downloaded_bytes), fmt_bytes(total)),
        _ => fmt_bytes(st.downloaded_bytes),
    };
    let spinner = SPINNER[app.spinner % SPINNER.len()];
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(format!("{spinner} "), Style::default().fg(CYAN)),
            Span::styled(st.model_id.clone(), Style::default().fg(TEXT).add_modifier(Modifier::BOLD)),
        ])),
        rows[0],
    );
    f.render_widget(
        gauge(format!("{pct:.1}%"), (pct / 100.0) as f64, CYAN),
        rows[2],
    );
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(bytes_text, Style::default().fg(MUTED)),
            Span::styled(
                st.filename
                    .as_deref()
                    .map(|n| format!("  ·  {n}"))
                    .unwrap_or_default(),
                Style::default().fg(INDIGO),
            ),
        ])),
        rows[3],
    );
}

fn draw_rag(f: &mut Frame, area: Rect, query: &str, hits: &[RagHit], selected: usize) {
    let rect = centered(area, 100, area.height.saturating_sub(4).max(10));
    f.render_widget(Clear, rect);
    let block = popup_block(
        &format!(" RAG · «{}» ", truncate_right(query, 40)),
        "↑↓ navegar · Enter insertar en el chat · Esc cerrar",
    );
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let parts = Layout::vertical([Constraint::Percentage(40), Constraint::Percentage(60)]).split(inner);
    let w = parts[0].width.saturating_sub(4) as usize;
    let items: Vec<ListItem> = hits
        .iter()
        .map(|h| {
            ListItem::new(Line::from(vec![
                Span::styled(format!("{:>5.2} ", h.score), Style::default().fg(OK)),
                Span::styled(truncate_right(&h.citation, w.saturating_sub(7)), Style::default().fg(TEXT)),
            ]))
        })
        .collect();
    let list = List::new(items)
        .highlight_style(Style::default().bg(Color::Rgb(39, 39, 52)))
        .highlight_symbol("▸ ");
    let mut st = ListState::default().with_selected(Some(selected));
    f.render_stateful_widget(list, parts[0], &mut st);
    if let Some(h) = hits.get(selected) {
        let preview = Paragraph::new(h.text.clone())
            .style(Style::default().fg(MUTED))
            .wrap(Wrap { trim: true })
            .block(
                Block::default()
                    .borders(Borders::TOP)
                    .border_style(Style::default().fg(Color::Rgb(39, 39, 42)))
                    .title(Span::styled(" vista previa ", Style::default().fg(INDIGO))),
            );
        f.render_widget(preview, parts[1]);
    }
}

fn draw_archive(f: &mut Frame, area: Rect, entries: &[ArchiveEntry], selected: usize) {
    let rect = centered(area, 96, (entries.len() as u16 + 2).clamp(6, area.height.saturating_sub(4).max(6)));
    let w = rect.width.saturating_sub(6) as usize;
    let name_w = w.saturating_sub(26).max(10);
    let items: Vec<ListItem> = entries
        .iter()
        .map(|e| {
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{:<name_w$}", truncate_right(&e.name, name_w)),
                    Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" {:>9}", fmt_bytes(e.size)), Style::default().fg(OK)),
                Span::styled(format!("  {}", fmt_age(e.modified)), Style::default().fg(MUTED)),
            ]))
        })
        .collect();
    let list = List::new(items)
        .block(popup_block(
            " Archivos generados ",
            "↑↓ navegar · Enter mostrar ruta · o abrir · Esc cerrar",
        ))
        .highlight_style(Style::default().bg(Color::Rgb(39, 39, 52)))
        .highlight_symbol("▸ ");
    let mut st = ListState::default().with_selected(Some(selected));
    f.render_widget(Clear, rect);
    f.render_stateful_widget(list, rect, &mut st);
}

fn ratio(a: f64, b: f64) -> f64 {
    if b <= 0.0 {
        0.0
    } else {
        (a / b).clamp(0.0, 1.0)
    }
}

fn gauge(label: String, r: f64, color: Color) -> Gauge<'static> {
    Gauge::default()
        .gauge_style(Style::default().fg(color).bg(Color::Rgb(30, 30, 38)))
        .ratio(r)
        .label(Span::styled(label, Style::default().fg(TEXT)))
}

fn draw_usage(f: &mut Frame, app: &App, area: Rect) {
    let rect = centered(area, 76, 17);
    f.render_widget(Clear, rect);
    let block = popup_block(" Uso de recursos ", "Esc cerrar");
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let m = &app.mem;
    let tok = token_usage();
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .margin(1)
    .split(inner);
    let title = |s: &str| Paragraph::new(Span::styled(s.to_string(), Style::default().fg(INDIGO).add_modifier(Modifier::BOLD)));
    f.render_widget(title("Memoria"), rows[0]);
    f.render_widget(
        gauge(
            format!("Kofu (proceso)  {:.0} MB", m.process_rss_mb),
            ratio(m.process_rss_mb, m.system_total_mb),
            CYAN,
        ),
        rows[1],
    );
    let llama = m.llama_server_rss_mb;
    f.render_widget(
        gauge(
            match llama {
                Some(v) => format!("llama-server    {v:.0} MB"),
                None => "llama-server    no activo".to_string(),
            },
            ratio(llama.unwrap_or(0.0), m.system_total_mb),
            VIOLET,
        ),
        rows[2],
    );
    f.render_widget(
        gauge(
            format!("Sistema         {:.0} / {:.0} MB", m.system_used_mb, m.system_total_mb),
            ratio(m.system_used_mb, m.system_total_mb),
            WARN,
        ),
        rows[3],
    );
    f.render_widget(title("Tokens de la sesión (estimados)"), rows[5]);
    let kv = |k: &str, v: String| {
        Line::from(vec![
            Span::styled(format!("{k:<14}"), Style::default().fg(MUTED)),
            Span::styled(v, Style::default().fg(TEXT)),
        ])
    };
    f.render_widget(
        Paragraph::new(vec![
            kv("Prompt", tok.prompt_tokens.to_string()),
            kv("Respuesta", tok.completion_tokens.to_string()),
            kv("Total", tok.total_tokens.to_string()),
            kv("Turnos", tok.turns.to_string()),
            kv("Velocidad", format!("{:.1} tok/s", tok.last_tps)),
        ]),
        rows[8],
    );
}

fn draw_help(f: &mut Frame, area: Rect) {
    let rect = centered(area, 84, (COMMANDS.len() as u16 + 10).min(area.height));
    f.render_widget(Clear, rect);
    let mut lines: Vec<Line> = COMMANDS
        .iter()
        .map(|(c, d, _)| {
            Line::from(vec![
                Span::styled(format!("{c:<10}"), Style::default().fg(CYAN).add_modifier(Modifier::BOLD)),
                Span::styled(d.to_string(), Style::default().fg(TEXT)),
            ])
        })
        .collect();
    lines.push(Line::default());
    for (k, d) in [
        ("↑ ↓", "navegar listas y el historial"),
        ("Enter / Esc", "elegir / cerrar"),
        ("Tab", "autocompletar comando"),
        ("PgUp / PgDn", "desplazar la conversación"),
        ("Ctrl+O", "expandir/contraer detalle de acciones"),
        ("Ctrl+C", "cancelar tarea · salir"),
    ] {
        lines.push(Line::from(vec![
            Span::styled(format!("{k:<12}"), Style::default().fg(VIOLET)),
            Span::styled(d.to_string(), Style::default().fg(MUTED)),
        ]));
    }
    f.render_widget(
        Paragraph::new(lines).block(popup_block(" Ayuda ", "Esc cerrar")),
        rect,
    );
}

// ───────────────────────────── tests ─────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_options::style_template_hint;
    use crate::llm_client::LlmConfig;

    fn test_app() -> App {
        let paths = KofuPaths::resolve();
        App::new(TuiContext {
            office: Arc::new(OfficeBridge::from_paths(&paths)),
            llama_server: None,
            paths,
            llm: Arc::new(LlmClient::new(LlmConfig::default())),
            initial_model: Some("test-model".into()),
            initial_size: DocSize::Standard,
            initial_style: None,
        })
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn type_str(app: &mut App, s: &str) {
        for c in s.chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
    }

    #[test]
    fn test_wrap_text_words_newlines_and_wide_chars() {
        assert_eq!(wrap_text("hola mundo cruel", 10), vec!["hola mundo", "cruel"]);
        assert_eq!(wrap_text("a\nb", 10), vec!["a", "b"]);
        assert_eq!(wrap_text("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert!(wrap_text("日本語日本語", 6).iter().all(|l| UnicodeWidthStr::width(l.as_str()) <= 6));
    }

    #[test]
    fn test_slash_suggestions_tab_completion_and_enter() {
        let mut app = test_app();
        type_str(&mut app, "/m");
        assert_eq!(app.suggestions().len(), 1);
        app.on_key(key(KeyCode::Tab));
        assert_eq!(app.input, "/model");
        app.set_input(String::new());
        type_str(&mut app, "/r");
        app.on_key(key(KeyCode::Tab));
        assert_eq!(app.input, "/rag ", "comandos con argumentos añaden un espacio");
        app.set_input(String::new());
        type_str(&mut app, "/");
        assert_eq!(app.suggestions().len(), COMMANDS.len());
    }

    #[test]
    fn test_size_picker_arrow_navigation_and_enter() {
        let mut app = test_app();
        type_str(&mut app, "/size");
        app.on_key(key(KeyCode::Enter));
        assert!(matches!(app.overlay, Overlay::Picker { kind: PickerKind::Size, selected: 1, .. }));
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Enter));
        assert!(matches!(app.overlay, Overlay::None));
        assert_eq!(app.size, DocSize::Exhaustive);
    }

    #[test]
    fn test_size_picker_wraps_and_escape_keeps_value() {
        let mut app = test_app();
        app.run_command("/size");
        app.on_key(key(KeyCode::Up));
        app.on_key(key(KeyCode::Up));
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.size, DocSize::Standard);
        app.run_command("/size");
        app.on_key(key(KeyCode::Home));
        app.on_key(key(KeyCode::Up));
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.size, DocSize::Exhaustive, "↑ desde el primero salta al último");
    }

    #[test]
    fn test_style_picker_selects_style_and_auto() {
        let mut app = test_app();
        app.run_command("/style");
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Enter));
        let first = load_style_guides()[0].id.clone();
        assert_eq!(app.style.as_deref(), Some(first.as_str()));
        app.run_command("/style auto");
        assert!(app.style.is_none());
        app.run_command("/style legal");
        assert_eq!(app.style.as_deref(), Some("legal"));
        assert_eq!(style_template_hint("legal"), "style:legal");
    }

    #[test]
    fn test_model_picker_shows_installed_only_and_tab_switches_to_catalog() {
        let mut app = test_app();
        app.run_command("/model");
        match &app.overlay {
            Overlay::Picker {
                kind: PickerKind::Model,
                items,
                catalog_view,
                ..
            } => {
                assert!(!catalog_view);
                assert!(items.iter().any(|i| i.value == "__download_catalog__"));
            }
            _ => panic!("expected model picker"),
        }
        app.on_key(key(KeyCode::Tab));
        assert!(matches!(
            app.overlay,
            Overlay::Picker {
                kind: PickerKind::Model,
                catalog_view: true,
                ..
            }
        ));
        app.on_key(key(KeyCode::Esc));
        app.run_command("/nope");
        assert!(matches!(app.entries.last(), Some(e) if e.role == Role::Error));
    }

    #[test]
    fn test_overlays_open_and_close() {
        let mut app = test_app();
        app.run_command("/usage");
        assert!(matches!(app.overlay, Overlay::Usage));
        app.on_key(key(KeyCode::Esc));
        assert!(matches!(app.overlay, Overlay::None));
        app.run_command("/help");
        assert!(matches!(app.overlay, Overlay::Help));
        app.on_key(key(KeyCode::Enter));
        app.run_command("/rag postgresql");
        assert!(matches!(app.overlay, Overlay::Rag { .. }));
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Enter));
        assert!(matches!(app.overlay, Overlay::None));
        assert!(matches!(app.entries.last(), Some(e) if e.text.starts_with("RAG")));
    }

    #[test]
    fn test_exit_and_ctrl_c() {
        let mut app = test_app();
        app.run_command("/exit");
        assert!(app.quit);
        let mut app = test_app();
        app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(app.quit);
    }

    #[test]
    fn test_render_smoke_all_views() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        let mut app = test_app();
        let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
        term.draw(|f| ui(f, &app)).unwrap();
        let buf = term.backend().buffer().clone();
        let text: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(text.contains("Modelo") && text.contains("Salida") && text.contains("test-model"));
        for cmd in ["/usage", "/help", "/size", "/style", "/model"] {
            app.run_command(cmd);
            term.draw(|f| ui(f, &app)).unwrap();
            app.overlay = Overlay::None;
        }
        let mut small = Terminal::new(TestBackend::new(40, 10)).unwrap();
        small.draw(|f| ui(f, &app)).unwrap();
    }

    #[test]
    fn test_ctrl_o_toggles_verbose_activity_details() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        let mut app = test_app();
        app.push_activity(
            "Run",
            "JSON Architect",
            "esquema 6 secciones",
            "modelo=gemma-3-270m-muda-rag\ntokens_previstos=600",
            ActivityStatus::Done,
        );
        assert!(!app.verbose);
        let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
        term.draw(|f| ui(f, &app)).unwrap();
        let compact: String = term.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(compact.contains("Run: JSON Architect"));
        assert!(!compact.contains("tokens_previstos=600"));

        app.on_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        assert!(app.verbose);
        term.draw(|f| ui(f, &app)).unwrap();
        let expanded: String = term.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(expanded.contains("tokens_previstos=600"));
        assert!(expanded.contains("Ctrl+O contraer"));
    }
}
