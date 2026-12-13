//! Native Rust Excel (`.xlsx`) read/write engine powered by `rust_xlsxwriter` and `calamine`.
//!
//! Zero Python dependency for spreadsheet generation and inspection.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use calamine::{open_workbook, Data, Range, Reader, Xlsx};
use rust_xlsxwriter::{Color, Format, FormatAlign, FormatBorder, Formula, Workbook};
use serde_json::{json, Value};
use thiserror::Error;

use crate::office_snapshot::{XlsxSheet, XlsxSnapshot};

#[derive(Debug, Error)]
pub enum ExcelEngineError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("xlsx writer error: {0}")]
    Write(#[from] rust_xlsxwriter::XlsxError),
    #[error("xlsx reader error: {0}")]
    Read(#[from] calamine::XlsxError),
    #[error("invalid A1 cell reference '{0}'")]
    InvalidCellRef(String),
    #[error("workbook has no sheets")]
    EmptyWorkbook,
}

/// Generates an `.xlsx` workbook from an [`XlsxSnapshot`] using `rust_xlsxwriter`.
///
/// Applies styled header rows, writes typed values and `=` formulas, auto-fits
/// column widths, and supports multiple worksheets.
pub fn write_xlsx(output_path: &Path, snapshot: &XlsxSnapshot) -> Result<PathBuf, ExcelEngineError> {
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let mut workbook = Workbook::new();

    let header_format = Format::new()
        .set_bold()
        .set_font_color(Color::White)
        .set_background_color(Color::RGB(0x1E3A5F))
        .set_align(FormatAlign::Center)
        .set_border(FormatBorder::Thin);

    let cell_format = Format::new().set_border(FormatBorder::Thin);

    let sheets: Vec<XlsxSheet> = if snapshot.sheets.is_empty() {
        vec![XlsxSheet {
            id: "sheet_0".to_string(),
            name: if snapshot.title.trim().is_empty() {
                "Hoja1".to_string()
            } else {
                snapshot.title.clone()
            },
            headers: Vec::new(),
            rows: Vec::new(),
            formulas: None,
        }]
    } else {
        snapshot.sheets.clone()
    };

    let mut used_names: HashSet<String> = HashSet::new();

    for (idx, sheet) in sheets.iter().enumerate() {
        let worksheet = workbook.add_worksheet();
        let sheet_name = unique_sheet_name(&sheet.name, idx, &mut used_names);
        worksheet.set_name(&sheet_name)?;

        let has_headers = !sheet.headers.is_empty();
        if has_headers {
            for (col_idx, header) in sheet.headers.iter().enumerate() {
                worksheet.write_string_with_format(0, col_idx as u16, header, &header_format)?;
            }
        }

        let start_row: u32 = if has_headers { 1 } else { 0 };
        for (r_idx, row) in sheet.rows.iter().enumerate() {
            let excel_row = start_row + r_idx as u32;
            for (c_idx, cell) in row.iter().enumerate() {
                let excel_col = c_idx as u16;
                write_json_cell(worksheet, excel_row, excel_col, cell, &cell_format)?;
            }
        }

        if let Some(formulas) = &sheet.formulas {
            for (cell_ref, formula_raw) in formulas {
                let (row, col) = parse_a1_ref(cell_ref)?;
                let formula = normalize_formula(formula_raw);
                worksheet.write_formula_with_format(row, col, Formula::new(formula), &cell_format)?;
            }
        }

        worksheet.autofit();
    }

    workbook.save(output_path)?;
    Ok(output_path.to_path_buf())
}

/// Reads an `.xlsx` workbook into an [`XlsxSnapshot`] using `calamine`.
pub fn read_xlsx(path: &Path) -> Result<XlsxSnapshot, ExcelEngineError> {
    let mut workbook: Xlsx<_> = open_workbook(path)?;
    let sheet_names = workbook.sheet_names();

    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Workbook")
        .to_string();

    let mut sheets = Vec::with_capacity(sheet_names.len());
    for (idx, name) in sheet_names.into_iter().enumerate() {
        let range = workbook.worksheet_range(&name)?;
        let formula_range = workbook.worksheet_formula(&name).ok();
        let sheet = parse_worksheet(idx, &name, &range, formula_range.as_ref());
        sheets.push(sheet);
    }

    Ok(XlsxSnapshot { title, sheets })
}

fn parse_worksheet(
    idx: usize,
    name: &str,
    range: &Range<Data>,
    formula_range: Option<&Range<String>>,
) -> XlsxSheet {
    let mut formulas_map: BTreeMap<String, String> = BTreeMap::new();
    if let Some(fr) = formula_range {
        let (f_start_row, f_start_col) = fr.start().unwrap_or((0, 0));
        for (rel_r, rel_c, formula_str) in fr.used_cells() {
            let trimmed = formula_str.trim();
            if !trimmed.is_empty() {
                let abs_r = f_start_row + rel_r as u32;
                let abs_c = f_start_col + rel_c as u32;
                let a1 = format_a1_ref(abs_r, abs_c as u16);
                formulas_map.insert(a1, normalize_formula(trimmed));
            }
        }
    }

    if range.is_empty() {
        return XlsxSheet {
            id: format!("sheet_{idx}"),
            name: name.to_string(),
            headers: Vec::new(),
            rows: Vec::new(),
            formulas: if formulas_map.is_empty() {
                None
            } else {
                Some(formulas_map)
            },
        };
    }

    let (start_row, start_col) = range.start().unwrap_or((0, 0));
    let (end_row, end_col) = range.end().unwrap_or((0, 0));
    let width = (end_col - start_col + 1) as usize;

    let mut all_rows: Vec<Vec<Value>> = Vec::new();
    for r in start_row..=end_row {
        let mut row_vals = Vec::with_capacity(width);
        for c in start_col..=end_col {
            let a1 = format_a1_ref(r, c as u16);
            if let Some(formula) = formulas_map.get(&a1) {
                // Keep cached value if formula exists, or expose formula?
                // Wait: let's check! If cell has a formula, `Data` holds cached/empty value,
                // while `formulas` holds `{"D2": "=B2*C2"}`.
                // Let's keep the evaluated value in `rows` if present, else the formula string,
                // so both grid display and formula inspection work seamlessly!
                let cell_val = range
                    .get((r as usize - start_row as usize, c as usize - start_col as usize))
                    .map(data_to_json)
                    .unwrap_or(Value::Null);
                if cell_val == Value::String(String::new()) || cell_val.is_null() {
                    row_vals.push(Value::String(formula.clone()));
                } else {
                    row_vals.push(cell_val);
                }
            } else {
                let cell_val = range
                    .get((r as usize - start_row as usize, c as usize - start_col as usize))
                    .map(data_to_json)
                    .unwrap_or_else(|| Value::String(String::new()));
                row_vals.push(cell_val);
            }
        }
        all_rows.push(row_vals);
    }

    let mut iter = all_rows.into_iter();
    let headers = iter
        .next()
        .map(|first| first.into_iter().map(json_to_header_string).collect())
        .unwrap_or_default();
    let rows: Vec<Vec<Value>> = iter.collect();

    XlsxSheet {
        id: format!("sheet_{idx}"),
        name: name.to_string(),
        headers,
        rows,
        formulas: if formulas_map.is_empty() {
            None
        } else {
            Some(formulas_map)
        },
    }
}

fn write_json_cell(
    worksheet: &mut rust_xlsxwriter::Worksheet,
    row: u32,
    col: u16,
    value: &Value,
    format: &Format,
) -> Result<(), rust_xlsxwriter::XlsxError> {
    match value {
        Value::Null => {
            worksheet.write_blank(row, col, format)?;
        }
        Value::Bool(b) => {
            worksheet.write_boolean_with_format(row, col, *b, format)?;
        }
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                worksheet.write_number_with_format(row, col, f, format)?;
            } else {
                worksheet.write_string_with_format(row, col, n.to_string(), format)?;
            }
        }
        Value::String(s) => {
            if s.starts_with('=') {
                worksheet.write_formula_with_format(
                    row,
                    col,
                    Formula::new(s.as_str()),
                    format,
                )?;
            } else {
                worksheet.write_string_with_format(row, col, s, format)?;
            }
        }
        other => {
            worksheet.write_string_with_format(row, col, other.to_string(), format)?;
        }
    }
    Ok(())
}

fn data_to_json(cell: &Data) -> Value {
    match cell {
        Data::Empty => Value::String(String::new()),
        Data::String(s) => Value::String(s.clone()),
        Data::Int(i) => json!(*i),
        Data::Float(f) => {
            if f.fract() == 0.0 && *f >= (i64::MIN as f64) && *f <= (i64::MAX as f64) {
                json!(*f as i64)
            } else {
                json!(*f)
            }
        }
        Data::Bool(b) => Value::Bool(*b),
        Data::DateTime(dt) => Value::String(dt.to_string()),
        Data::DateTimeIso(s) => Value::String(s.clone()),
        Data::DurationIso(s) => Value::String(s.clone()),
        Data::Error(err) => Value::String(format!("#{err:?}")),
    }
}

fn json_to_header_string(val: Value) -> String {
    match val {
        Value::String(s) => s,
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn normalize_formula(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('=') {
        trimmed.to_string()
    } else {
        format!("={trimmed}")
    }
}

/// Sanitize and deduplicate an Excel worksheet tab name (max 31 chars, no `: \ / ? * [ ]`).
fn unique_sheet_name(raw: &str, idx: usize, used: &mut HashSet<String>) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            ':' | '\\' | '/' | '?' | '*' | '[' | ']' => '_',
            _ => c,
        })
        .collect::<String>()
        .trim()
        .to_string();

    let base = if cleaned.is_empty() {
        format!("Hoja{}", idx + 1)
    } else {
        cleaned
    };

    let truncated: String = base.chars().take(31).collect();
    if used.insert(truncated.clone()) {
        return truncated;
    }

    let mut suffix_num = 2usize;
    loop {
        let suffix = format!("_{suffix_num}");
        let max_prefix = 31usize.saturating_sub(suffix.len());
        let prefix: String = base.chars().take(max_prefix).collect();
        let candidate = format!("{prefix}{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix_num += 1;
    }
}

/// Parses an A1 cell reference (e.g. `"B2"`, `"AA10"`) into 0-based `(row, col)`.
pub fn parse_a1_ref(cell_ref: &str) -> Result<(u32, u16), ExcelEngineError> {
    let trimmed = cell_ref.trim().trim_start_matches('$');
    let mut col_part = String::new();
    let mut row_part = String::new();

    for ch in trimmed.chars() {
        if ch == '$' {
            continue;
        }
        if ch.is_ascii_alphabetic() && row_part.is_empty() {
            col_part.push(ch.to_ascii_uppercase());
        } else if ch.is_ascii_digit() {
            row_part.push(ch);
        } else {
            return Err(ExcelEngineError::InvalidCellRef(cell_ref.to_string()));
        }
    }

    if col_part.is_empty() || row_part.is_empty() {
        return Err(ExcelEngineError::InvalidCellRef(cell_ref.to_string()));
    }

    let mut col_num: u32 = 0;
    for b in col_part.bytes() {
        col_num = col_num * 26 + (b - b'A' + 1) as u32;
    }
    let col = u16::try_from(col_num.saturating_sub(1))
        .map_err(|_| ExcelEngineError::InvalidCellRef(cell_ref.to_string()))?;

    let row_1: u32 = row_part
        .parse()
        .map_err(|_| ExcelEngineError::InvalidCellRef(cell_ref.to_string()))?;
    if row_1 == 0 {
        return Err(ExcelEngineError::InvalidCellRef(cell_ref.to_string()));
    }

    Ok((row_1 - 1, col))
}

/// Formats 0-based `(row, col)` into an A1 reference string (e.g. `(1, 3)` -> `"D2"`).
pub fn format_a1_ref(row: u32, col: u16) -> String {
    let mut n = col as u32 + 1;
    let mut col_str = String::new();
    while n > 0 {
        let rem = ((n - 1) % 26) as u8;
        col_str.insert(0, (b'A' + rem) as char);
        n = (n - 1) / 26;
    }
    format!("{col_str}{}", row + 1)
}
