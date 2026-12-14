//! Pure-Rust file ingestion, magic-number validation, ZIP-bomb protection, and text extraction.

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use calamine::{open_workbook_auto_from_rs, Data, Reader};
use lopdf::Document as PdfDocument;
use quick_xml::events::Event;
use quick_xml::Reader as XmlReader;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zip::ZipArchive;

use crate::text::sanitize_filename;

/// Maximum accepted raw upload size (50 MB).
pub const MAX_INGEST_BYTES: usize = 50 * 1024 * 1024;
/// Maximum number of entries allowed in an OOXML ZIP archive.
pub const MAX_ZIP_ENTRIES: usize = 1000;
/// Maximum total decompressed bytes allowed across an OOXML ZIP archive (50 MB).
pub const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 50 * 1024 * 1024;

const TEXT_EXTENSIONS: &[&str] = &[
    "txt", "md", "csv", "tsv", "json", "xml", "html", "htm", "yaml", "yml", "rtf", "log", "ini",
    "toml", "rs", "py", "js", "ts", "css", "sql", "sh", "c", "cpp", "h", "java", "go",
];

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "bmp", "tiff", "webp"];

#[derive(Debug, Error)]
pub enum FileIngestError {
    #[error("file exceeds maximum allowed size of 50 MB ({size} bytes)")]
    TooLarge { size: usize },
    #[error("unsupported file extension: '{0}'")]
    UnsupportedExtension(String),
    #[error("file '{filename}' rejected: magic bytes do not match extension '.{ext}'")]
    InvalidMagicBytes { filename: String, ext: String },
    #[error("unsafe or zip-bomb archive detected: {0}")]
    UnsafeArchive(String),
    #[error("failed to extract content from '{filename}': {message}")]
    ExtractionFailed { filename: String, message: String },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Result of ingesting and extracting text from an uploaded/attached file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestedFile {
    pub filename: String,
    pub file_type: String,
    pub saved_path: PathBuf,
    pub size_bytes: usize,
    pub text_content: String,
}

/// Validates, safely stores inside `archivos_dir`, and extracts text content from `bytes`.
pub fn ingest_bytes(
    filename: &str,
    bytes: &[u8],
    archivos_dir: &Path,
) -> Result<IngestedFile, FileIngestError> {
    if bytes.len() > MAX_INGEST_BYTES {
        return Err(FileIngestError::TooLarge { size: bytes.len() });
    }

    let safe_name = sanitize_filename(filename);
    let ext = Path::new(&safe_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    if !is_supported_extension(&ext) {
        return Err(FileIngestError::UnsupportedExtension(if ext.is_empty() {
            "<none>".to_string()
        } else {
            ext
        }));
    }

    verify_magic_and_structure(&safe_name, &ext, bytes)?;

    let text_content = match ext.as_str() {
        "pdf" => extract_pdf_text(&safe_name, bytes)?,
        "docx" => extract_docx_text(&safe_name, bytes)?,
        "pptx" => extract_pptx_text(&safe_name, bytes)?,
        "xlsx" | "xls" => extract_excel_text(&safe_name, bytes)?,
        e if IMAGE_EXTENSIONS.contains(&e) => {
            format!("[Imagen adjunta: {safe_name} ({e}, {} bytes)]", bytes.len())
        }
        _ => decode_text_bytes(bytes),
    };

    fs::create_dir_all(archivos_dir)?;
    let canon_dir = fs::canonicalize(archivos_dir)?;
    let dest_path = canon_dir.join(&safe_name);
    if dest_path.parent() != Some(canon_dir.as_path()) {
        return Err(FileIngestError::UnsafeArchive(
            "resolved destination escapes archivos_dir".to_string(),
        ));
    }
    fs::write(&dest_path, bytes)?;

    Ok(IngestedFile {
        filename: safe_name,
        file_type: ext,
        saved_path: dest_path,
        size_bytes: bytes.len(),
        text_content,
    })
}

pub fn is_supported_extension(ext: &str) -> bool {
    let low = ext.trim_start_matches('.').to_ascii_lowercase();
    matches!(low.as_str(), "pdf" | "docx" | "pptx" | "xlsx" | "xls")
        || IMAGE_EXTENSIONS.contains(&low.as_str())
        || TEXT_EXTENSIONS.contains(&low.as_str())
}

fn verify_magic_and_structure(
    filename: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<(), FileIngestError> {
    let invalid = || FileIngestError::InvalidMagicBytes {
        filename: filename.to_string(),
        ext: ext.to_string(),
    };

    match ext {
        "pdf" => {
            if !bytes.starts_with(b"%PDF") {
                return Err(invalid());
            }
        }
        "docx" | "pptx" | "xlsx" => {
            if !bytes.starts_with(b"PK\x03\x04") {
                return Err(invalid());
            }
            let required = match ext {
                "docx" => "word/document.xml",
                "pptx" => "ppt/presentation.xml",
                "xlsx" => "xl/workbook.xml",
                _ => unreachable!(),
            };
            validate_ooxml_zip(filename, ext, bytes, required)?;
        }
        "xls" => {
            const OLE2_MAGIC: &[u8] = &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
            if !bytes.starts_with(OLE2_MAGIC) {
                return Err(invalid());
            }
        }
        "png" => {
            if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                return Err(invalid());
            }
        }
        "jpg" | "jpeg" => {
            if !bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
                return Err(invalid());
            }
        }
        "gif" => {
            if !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
                return Err(invalid());
            }
        }
        "bmp" => {
            if !bytes.starts_with(b"BM") {
                return Err(invalid());
            }
        }
        "tiff" => {
            if !(bytes.starts_with(b"II*\x00") || bytes.starts_with(b"MM\x00*")) {
                return Err(invalid());
            }
        }
        "webp" => {
            if !(bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP") {
                return Err(invalid());
            }
        }
        _ => {
            if bytes.contains(&0) {
                return Err(invalid());
            }
        }
    }

    Ok(())
}

fn validate_ooxml_zip(
    filename: &str,
    ext: &str,
    bytes: &[u8],
    required_entry: &str,
) -> Result<(), FileIngestError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| {
        FileIngestError::InvalidMagicBytes {
            filename: filename.to_string(),
            ext: ext.to_string(),
        }
    })?;

    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(FileIngestError::UnsafeArchive(format!(
            "ZIP contains {} entries (max {})",
            archive.len(),
            MAX_ZIP_ENTRIES
        )));
    }

    let mut total_uncompressed: u64 = 0;
    let mut found_required = false;

    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| FileIngestError::UnsafeArchive(e.to_string()))?;
        let name = entry.name().to_string();
        if name.starts_with('/') || name.starts_with('\\') || name.contains("..") {
            return Err(FileIngestError::UnsafeArchive(format!(
                "unsafe ZIP entry path '{name}'"
            )));
        }
        if name == required_entry {
            found_required = true;
        }
        let declared_size = entry.size();
        if total_uncompressed.saturating_add(declared_size) > MAX_ZIP_UNCOMPRESSED_BYTES {
            return Err(FileIngestError::UnsafeArchive(
                "ZIP uncompressed size exceeds 50 MB limit".to_string(),
            ));
        }
        let remaining = MAX_ZIP_UNCOMPRESSED_BYTES - total_uncompressed;
        let mut limited = entry.take(remaining + 1);
        let mut actual_read: u64 = 0;
        let mut sink = [0u8; 8192];
        loop {
            let n = limited
                .read(&mut sink)
                .map_err(|e| FileIngestError::UnsafeArchive(e.to_string()))?;
            if n == 0 {
                break;
            }
            actual_read += n as u64;
            if actual_read > remaining {
                return Err(FileIngestError::UnsafeArchive(
                    "ZIP decompressed payload exceeds 50 MB limit".to_string(),
                ));
            }
        }
        total_uncompressed += actual_read;
    }

    if !found_required {
        return Err(FileIngestError::InvalidMagicBytes {
            filename: filename.to_string(),
            ext: ext.to_string(),
        });
    }

    Ok(())
}

fn read_zip_entry_string(archive: &mut ZipArchive<Cursor<&[u8]>>, name: &str) -> Option<String> {
    let entry = archive.by_name(name).ok()?;
    let mut limited = entry.take(MAX_ZIP_UNCOMPRESSED_BYTES + 1);
    let mut buf = Vec::new();
    limited.read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > MAX_ZIP_UNCOMPRESSED_BYTES {
        return None;
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn extract_docx_text(filename: &str, bytes: &[u8]) -> Result<String, FileIngestError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|e| {
        FileIngestError::ExtractionFailed {
            filename: filename.to_string(),
            message: e.to_string(),
        }
    })?;

    let mut xml_parts = Vec::new();
    let mut hf_names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            let entry = archive.by_index(i).ok()?;
            let n = entry.name().to_string();
            if (n.starts_with("word/header") || n.starts_with("word/footer")) && n.ends_with(".xml")
            {
                Some(n)
            } else {
                None
            }
        })
        .collect();
    hf_names.sort();

    for name in hf_names {
        if let Some(xml) = read_zip_entry_string(&mut archive, &name) {
            let txt = parse_wordprocessing_xml(&xml);
            if !txt.is_empty() {
                xml_parts.push(txt);
            }
        }
    }

    let doc_xml = read_zip_entry_string(&mut archive, "word/document.xml").ok_or_else(|| {
        FileIngestError::ExtractionFailed {
            filename: filename.to_string(),
            message: "missing word/document.xml".to_string(),
        }
    })?;
    let body_txt = parse_wordprocessing_xml(&doc_xml);
    if !body_txt.is_empty() {
        xml_parts.push(body_txt);
    }

    Ok(xml_parts.join("\n\n"))
}

fn parse_wordprocessing_xml(xml: &str) -> String {
    let mut reader = XmlReader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut blocks: Vec<String> = Vec::new();
    let mut current_para = String::new();
    let mut in_text = false;
    let mut in_table = false;
    let mut table_row_cells: Vec<String> = Vec::new();
    let mut current_cell = String::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => match local_name(e.name().as_ref()) {
                b"tbl" => in_table = true,
                b"tr" => {
                    if in_table {
                        table_row_cells.clear();
                    }
                }
                b"tc" => {
                    if in_table {
                        current_cell.clear();
                    }
                }
                b"p" => current_para.clear(),
                b"t" => in_text = true,
                b"tab" => {
                    if in_text {
                        current_para.push('\t');
                    }
                }
                b"br" => current_para.push('\n'),
                _ => {}
            },
            Ok(Event::Empty(ref e)) => match local_name(e.name().as_ref()) {
                b"tab" => current_para.push('\t'),
                b"br" => current_para.push('\n'),
                _ => {}
            },
            Ok(Event::Text(e)) => {
                if in_text {
                    if let Ok(t) = e.unescape() {
                        current_para.push_str(&t);
                    }
                }
            }
            Ok(Event::End(ref e)) => match local_name(e.name().as_ref()) {
                b"t" => in_text = false,
                b"p" => {
                    let trimmed = current_para.trim();
                    if !trimmed.is_empty() {
                        if in_table {
                            if !current_cell.is_empty() {
                                current_cell.push(' ');
                            }
                            current_cell.push_str(trimmed);
                        } else {
                            blocks.push(trimmed.to_string());
                        }
                    }
                    current_para.clear();
                }
                b"tc" => {
                    if in_table {
                        let cell_t = current_cell.trim().to_string();
                        if !cell_t.is_empty() {
                            table_row_cells.push(cell_t);
                        }
                        current_cell.clear();
                    }
                }
                b"tr" => {
                    if in_table && !table_row_cells.is_empty() {
                        blocks.push(table_row_cells.join(" | "));
                        table_row_cells.clear();
                    }
                }
                b"tbl" => in_table = false,
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    blocks.join("\n\n")
}

fn extract_pptx_text(filename: &str, bytes: &[u8]) -> Result<String, FileIngestError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|e| {
        FileIngestError::ExtractionFailed {
            filename: filename.to_string(),
            message: e.to_string(),
        }
    })?;

    let mut slide_entries: Vec<(u32, String)> = (0..archive.len())
        .filter_map(|i| {
            let entry = archive.by_index(i).ok()?;
            let name = entry.name().to_string();
            let num_str = name
                .strip_prefix("ppt/slides/slide")?
                .strip_suffix(".xml")?;
            let num = num_str.parse::<u32>().ok()?;
            Some((num, name))
        })
        .collect();
    slide_entries.sort_by_key(|(num, _)| *num);

    let mut slides_out = Vec::new();
    for (num, name) in slide_entries {
        let Some(xml) = read_zip_entry_string(&mut archive, &name) else {
            continue;
        };
        let mut lines = parse_drawing_xml(&xml);

        let notes_name = format!("ppt/notesSlides/notesSlide{num}.xml");
        if let Some(notes_xml) = read_zip_entry_string(&mut archive, &notes_name) {
            let notes_lines = parse_drawing_xml(&notes_xml);
            let notes_joined = notes_lines.join(" ");
            if !notes_joined.trim().is_empty() {
                lines.push(format!("[Notas del orador]: {}", notes_joined.trim()));
            }
        }

        if !lines.is_empty() {
            slides_out.push(format!("--- Diapositiva {num} ---\n{}", lines.join("\n")));
        }
    }

    Ok(slides_out.join("\n\n"))
}

fn parse_drawing_xml(xml: &str) -> Vec<String> {
    let mut reader = XmlReader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut lines: Vec<String> = Vec::new();
    let mut current_para = String::new();
    let mut in_text = false;
    let mut in_table = false;
    let mut row_cells: Vec<String> = Vec::new();
    let mut current_cell = String::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => match local_name(e.name().as_ref()) {
                b"tbl" => in_table = true,
                b"tr" => {
                    if in_table {
                        row_cells.clear();
                    }
                }
                b"tc" => {
                    if in_table {
                        current_cell.clear();
                    }
                }
                b"p" => current_para.clear(),
                b"t" => in_text = true,
                b"br" => current_para.push('\n'),
                _ => {}
            },
            Ok(Event::Empty(ref e)) => {
                if local_name(e.name().as_ref()) == b"br" {
                    current_para.push('\n');
                }
            }
            Ok(Event::Text(e)) => {
                if in_text {
                    if let Ok(t) = e.unescape() {
                        current_para.push_str(&t);
                    }
                }
            }
            Ok(Event::End(ref e)) => match local_name(e.name().as_ref()) {
                b"t" => in_text = false,
                b"p" => {
                    let trimmed = current_para.trim();
                    if !trimmed.is_empty() {
                        if in_table {
                            if !current_cell.is_empty() {
                                current_cell.push(' ');
                            }
                            current_cell.push_str(trimmed);
                        } else {
                            lines.push(trimmed.to_string());
                        }
                    }
                    current_para.clear();
                }
                b"tc" => {
                    if in_table {
                        let cell_t = current_cell.trim().to_string();
                        if !cell_t.is_empty() {
                            row_cells.push(cell_t);
                        }
                        current_cell.clear();
                    }
                }
                b"tr" => {
                    if in_table && !row_cells.is_empty() {
                        lines.push(row_cells.join(" | "));
                        row_cells.clear();
                    }
                }
                b"tbl" => in_table = false,
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    lines
}

fn extract_excel_text(filename: &str, bytes: &[u8]) -> Result<String, FileIngestError> {
    let mut workbook = open_workbook_auto_from_rs(Cursor::new(bytes)).map_err(|e| {
        FileIngestError::ExtractionFailed {
            filename: filename.to_string(),
            message: e.to_string(),
        }
    })?;

    let sheet_names = workbook.sheet_names();
    let mut lines: Vec<String> = Vec::new();
    for name in sheet_names {
        let Ok(range) = workbook.worksheet_range(&name) else {
            continue;
        };
        lines.push(format!("--- Hoja: {name} ---"));
        for row in range.rows() {
            let cells: Vec<String> = row
                .iter()
                .filter_map(|cell| match cell {
                    Data::Empty => None,
                    Data::String(s) if s.trim().is_empty() => None,
                    other => Some(other.to_string()),
                })
                .collect();
            if !cells.is_empty() {
                lines.push(cells.join(" | "));
            }
        }
    }

    Ok(lines.join("\n"))
}

fn extract_pdf_text(filename: &str, bytes: &[u8]) -> Result<String, FileIngestError> {
    let doc = PdfDocument::load_mem(bytes).map_err(|e| FileIngestError::ExtractionFailed {
        filename: filename.to_string(),
        message: e.to_string(),
    })?;

    let mut page_nums: Vec<u32> = doc.get_pages().keys().copied().collect();
    page_nums.sort_unstable();

    let mut pages_text = Vec::new();
    for page_num in page_nums {
        if let Ok(text) = doc.extract_text(&[page_num]) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                pages_text.push(trimmed.to_string());
            }
        }
    }

    Ok(pages_text.join("\n\n"))
}

fn decode_text_bytes(bytes: &[u8]) -> String {
    let raw = String::from_utf8_lossy(bytes);
    raw.strip_prefix('\u{FEFF}').unwrap_or(&raw).to_string()
}

fn local_name(raw: &[u8]) -> &[u8] {
    match raw.iter().position(|&b| b == b':') {
        Some(idx) => &raw[idx + 1..],
        None => raw,
    }
}
