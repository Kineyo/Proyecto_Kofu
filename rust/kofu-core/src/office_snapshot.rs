//! Unified Office document snapshot types and targeted element patching.
//!
//! Represents `.docx`, `.pptx`, and `.xlsx` documents with stable element IDs
//! (`block_0`, `slide_0`, `sheet_0`, etc.) for inspection, UI editing, and
//! single-element LLM patching without regenerating unrelated content.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use crate::excel_engine::{is_excel_formula, normalize_formula, parse_a1_ref};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum OfficeSnapshotError {
    #[error("target element '{target_id}' not found in snapshot")]
    TargetNotFound { target_id: String },
    #[error("patch must be a JSON object: {0}")]
    InvalidPatch(String),
    #[error("failed to apply patch to target element: {0}")]
    DeserializePatch(#[from] serde_json::Error),
}

/// Unified snapshot across Word (`.docx`), PowerPoint (`.pptx`), and Excel (`.xlsx`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "format", rename_all = "lowercase")]
pub enum OfficeSnapshot {
    Docx(DocxSnapshot),
    Pptx(PptxSnapshot),
    Xlsx(XlsxSnapshot),
}

impl OfficeSnapshot {
    /// Returns `"docx"`, `"pptx"`, or `"xlsx"`.
    pub fn format_name(&self) -> &'static str {
        match self {
            OfficeSnapshot::Docx(_) => "docx",
            OfficeSnapshot::Pptx(_) => "pptx",
            OfficeSnapshot::Xlsx(_) => "xlsx",
        }
    }

    /// Returns the document title.
    pub fn title(&self) -> &str {
        match self {
            OfficeSnapshot::Docx(d) => &d.title,
            OfficeSnapshot::Pptx(p) => &p.title,
            OfficeSnapshot::Xlsx(x) => &x.title,
        }
    }

    /// Assigns deterministic `block_<i>`, `slide_<i>`, or `sheet_<i>` IDs where missing.
    pub fn ensure_ids(&mut self) {
        match self {
            OfficeSnapshot::Docx(doc) => {
                for (i, block) in doc.blocks.iter_mut().enumerate() {
                    if block.id.trim().is_empty() {
                        block.id = format!("block_{i}");
                    }
                }
            }
            OfficeSnapshot::Pptx(ppt) => {
                for (i, slide) in ppt.slides.iter_mut().enumerate() {
                    if slide.id.trim().is_empty() {
                        slide.id = format!("slide_{i}");
                    }
                    if slide.index == 0 && i > 0 {
                        slide.index = i;
                    }
                }
            }
            OfficeSnapshot::Xlsx(xls) => {
                for (i, sheet) in xls.sheets.iter_mut().enumerate() {
                    if sheet.id.trim().is_empty() {
                        sheet.id = format!("sheet_{i}");
                    }
                }
            }
        }
    }
}

fn default_docx_style() -> String {
    "professional".to_string()
}

fn default_pptx_theme() -> String {
    "professional".to_string()
}

/// Snapshot of a Word (`.docx`) document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocxSnapshot {
    #[serde(default)]
    pub title: String,
    #[serde(default = "default_docx_style")]
    pub style: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_path: Option<String>,
    #[serde(default)]
    pub blocks: Vec<DocxBlock>,
}

/// Supported Word block kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocxBlockKind {
    #[serde(alias = "documenttitle")]
    DocumentTitle,
    #[serde(alias = "documentsubtitle")]
    DocumentSubtitle,
    Heading,
    Paragraph,
    #[serde(alias = "bullet_list")]
    Bullets,
    #[serde(alias = "numberedlist", alias = "ordered_list")]
    NumberedList,
    Code,
    Quote,
    Table,
    Image,
}

/// A single addressable block inside a [`DocxSnapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocxBlock {
    #[serde(default)]
    pub id: String,
    #[serde(alias = "type")]
    pub kind: DocxBlockKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<Vec<String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
}

/// Snapshot of a PowerPoint (`.pptx`) presentation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PptxSnapshot {
    #[serde(default)]
    pub title: String,
    #[serde(default = "default_pptx_theme")]
    pub theme: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_path: Option<String>,
    #[serde(default)]
    pub slides: Vec<PptxSlide>,
}

/// A single addressable slide inside a [`PptxSnapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PptxSlide {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<Value>,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_position: Option<String>,
}

/// Snapshot of an Excel (`.xlsx`) workbook.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct XlsxSnapshot {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub sheets: Vec<XlsxSheet>,
}

/// A single addressable worksheet inside an [`XlsxSnapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct XlsxSheet {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub headers: Vec<String>,
    #[serde(default)]
    pub rows: Vec<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formulas: Option<BTreeMap<String, String>>,
}

/// Applies a partial JSON object patch ONLY to the element matching `target_id`.
///
/// Other blocks/slides/sheets and top-level metadata remain completely untouched.
pub fn apply_target_patch(
    snapshot: &mut OfficeSnapshot,
    target_id: &str,
    patch: Value,
) -> Result<(), OfficeSnapshotError> {
    let patch_obj = patch.as_object().ok_or_else(|| {
        OfficeSnapshotError::InvalidPatch(format!("expected JSON object, got {patch}"))
    })?;

    match snapshot {
        OfficeSnapshot::Docx(doc) => {
            let block = doc
                .blocks
                .iter_mut()
                .find(|b| b.id == target_id)
                .ok_or_else(|| OfficeSnapshotError::TargetNotFound {
                    target_id: target_id.to_string(),
                })?;
            merge_patch_element(block, patch_obj)?;
            block.id = target_id.to_string();
        }
        OfficeSnapshot::Pptx(ppt) => {
            let slide = ppt
                .slides
                .iter_mut()
                .find(|s| s.id == target_id)
                .ok_or_else(|| OfficeSnapshotError::TargetNotFound {
                    target_id: target_id.to_string(),
                })?;
            merge_patch_element(slide, patch_obj)?;
            slide.id = target_id.to_string();
        }
        OfficeSnapshot::Xlsx(xls) => {
            let sheet = xls
                .sheets
                .iter_mut()
                .find(|s| s.id == target_id)
                .ok_or_else(|| OfficeSnapshotError::TargetNotFound {
                    target_id: target_id.to_string(),
                })?;
            merge_patch_element(sheet, patch_obj)?;
            sheet.id = target_id.to_string();

            if let Some(ref mut formulas) = sheet.formulas {
                for cell_ref in formulas.keys() {
                    parse_a1_ref(cell_ref).map_err(|e| {
                        OfficeSnapshotError::InvalidPatch(format!(
                            "invalid cell reference '{cell_ref}' in formulas: {e}"
                        ))
                    })?;
                }

                let start_row: u32 = if sheet.headers.is_empty() { 0 } else { 1 };
                let rows_patched = patch_obj.contains_key("rows");
                let formulas_patched = patch_obj.contains_key("formulas");

                formulas.retain(|cell_ref, formula_val| {
                    let Ok((row, col)) = parse_a1_ref(cell_ref) else {
                        return false;
                    };
                    if row < start_row {
                        return true;
                    }
                    let Some(cell) = sheet
                        .rows
                        .get((row - start_row) as usize)
                        .and_then(|r| r.get(col as usize))
                    else {
                        return true;
                    };

                    match cell {
                        Value::Null => true,
                        Value::String(s) if s.trim().is_empty() => true,
                        Value::String(s) if is_excel_formula(s) => {
                            if rows_patched && !formulas_patched {
                                *formula_val = normalize_formula(s);
                            }
                            true
                        }
                        // Static number, bool, or non-formula text overwrites stale formula.
                        _ => false,
                    }
                });

                if formulas.is_empty() {
                    sheet.formulas = None;
                }
            }
        }
    }

    Ok(())
}

fn merge_patch_element<T: Serialize + DeserializeOwned>(
    element: &mut T,
    patch_obj: &serde_json::Map<String, Value>,
) -> Result<(), OfficeSnapshotError> {
    let mut base = match serde_json::to_value(&*element)? {
        Value::Object(map) => map,
        other => {
            return Err(OfficeSnapshotError::InvalidPatch(format!(
                "target element did not serialize to an object: {other}"
            )))
        }
    };

    for (key, value) in patch_obj {
        if key == "id" {
            continue;
        }
        if value.is_null() {
            base.remove(key);
        } else {
            base.insert(key.clone(), value.clone());
        }
    }

    let updated: T = serde_json::from_value(Value::Object(base))?;
    *element = updated;
    Ok(())
}
