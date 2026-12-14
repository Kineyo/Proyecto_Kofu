//! Native Rust Excel (`.xlsx`) read/write engine powered by `rust_xlsxwriter` and `calamine`.
//!
//! Zero Python dependency for spreadsheet generation and inspection.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use calamine::{open_workbook, Data, Range, Reader, Xlsx};
use rust_xlsxwriter::{Color, DocProperties, Format, FormatAlign, FormatBorder, Formula, Workbook};
use serde_json::{json, Value};
use thiserror::Error;

use crate::office_snapshot::{XlsxSheet, XlsxSnapshot};

pub const EXCEL_MAX_ROWS: usize = 1_048_576;
pub const EXCEL_MAX_COLS: usize = 16_384;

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
    #[error("cell coordinates out of Excel bounds: {0}")]
    OutOfBounds(String),
    #[error("workbook has no sheets")]
    EmptyWorkbook,
}

/// Returns `true` if `s` is an Excel formula (starts with `=` followed by formula content,
/// excluding literal divider strings such as `"==="`, `"=="`, or bare `"="`).
pub fn is_excel_formula(s: &str) -> bool {
    let trimmed = s.trim();
    let Some(rest) = trimmed.strip_prefix('=') else {
        return false;
    };
    let rest = rest.trim_start();
    if rest.is_empty() || rest.starts_with('=') {
        return false;
    }
    rest.chars().next().is_some_and(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '(' | '+' | '-' | '"' | '@' | '$' | '\'' | '_')
    })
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
    if !snapshot.title.trim().is_empty() {
        let props = DocProperties::new().set_title(snapshot.title.trim());
        workbook.set_properties(&props);
    }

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
        if sheet.headers.len() > EXCEL_MAX_COLS {
            return Err(ExcelEngineError::OutOfBounds(format!(
                "sheet '{}' has {} headers (max {})",
                sheet.name,
                sheet.headers.len(),
                EXCEL_MAX_COLS
            )));
        }
        let has_headers = !sheet.headers.is_empty();
        let start_row: u32 = if has_headers { 1 } else { 0 };
        if start_row as usize + sheet.rows.len() > EXCEL_MAX_ROWS {
            return Err(ExcelEngineError::OutOfBounds(format!(
                "sheet '{}' has {} rows (max {})",
                sheet.name,
                start_row as usize + sheet.rows.len(),
                EXCEL_MAX_ROWS
            )));
        }
        for (r_idx, row) in sheet.rows.iter().enumerate() {
            if row.len() > EXCEL_MAX_COLS {
                return Err(ExcelEngineError::OutOfBounds(format!(
                    "sheet '{}' row {} has {} columns (max {})",
                    sheet.name,
                    r_idx + 1,
                    row.len(),
                    EXCEL_MAX_COLS
                )));
            }
        }

        let worksheet = workbook.add_worksheet();
        let sheet_name = unique_sheet_name(&sheet.name, idx, &mut used_names);
        worksheet.set_name(&sheet_name)?;

        if has_headers {
            for (col_idx, header) in sheet.headers.iter().enumerate() {
                worksheet.write_string_with_format(0, col_idx as u16, header, &header_format)?;
            }
        }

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
                if is_overwritten_by_static_row_cell(&sheet.rows, start_row, row, col) {
                    continue;
                }
                let formula = normalize_formula(formula_raw);
                worksheet.write_formula_with_format(row, col, Formula::new(formula), &cell_format)?;
            }
        }

        worksheet.autofit();
    }

    workbook.save(output_path)?;
    Ok(output_path.to_path_buf())
}

fn is_overwritten_by_static_row_cell(
    rows: &[Vec<Value>],
    start_row: u32,
    row: u32,
    col: u16,
) -> bool {
    if row < start_row {
        return false;
    }
    let Some(cell) = rows
        .get((row - start_row) as usize)
        .and_then(|r| r.get(col as usize))
    else {
        return false;
    };
    match cell {
        Value::Null => false,
        Value::String(s) if s.trim().is_empty() || is_excel_formula(s) => false,
        _ => true,
    }
}

/// Reads an `.xlsx` workbook into an [`XlsxSnapshot`] using `calamine`.
pub fn read_xlsx(path: &Path) -> Result<XlsxSnapshot, ExcelEngineError> {
    let mut workbook: Xlsx<_> = open_workbook(path)?;
    let sheet_names = workbook.sheet_names();

    let meta_title = workbook
        .workbook_properties()
        .ok()
        .and_then(|p| p.title)
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());

    let title = meta_title.unwrap_or_else(|| {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Workbook")
            .to_string()
    });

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
    let mut max_formula_row: Option<u32> = None;
    let mut max_formula_col: Option<u32> = None;

    if let Some(fr) = formula_range {
        let (f_start_row, f_start_col) = fr.start().unwrap_or((0, 0));
        for (rel_r, rel_c, formula_str) in fr.used_cells() {
            let trimmed = formula_str.trim();
            if !trimmed.is_empty() {
                let abs_r = f_start_row + rel_r as u32;
                let abs_c = f_start_col + rel_c as u32;
                let a1 = format_a1_ref(abs_r, abs_c as u16);
                formulas_map.insert(a1, normalize_formula(trimmed));
                max_formula_row = Some(max_formula_row.map_or(abs_r, |m| m.max(abs_r)));
                max_formula_col = Some(max_formula_col.map_or(abs_c, |m| m.max(abs_c)));
            }
        }
    }

    if range.is_empty() && formulas_map.is_empty() {
        return XlsxSheet {
            id: format!("sheet_{idx}"),
            name: name.to_string(),
            headers: Vec::new(),
            rows: Vec::new(),
            formulas: None,
        };
    }

    let (start_row, start_col) = range.start().unwrap_or((0, 0));
    let (range_end_row, range_end_col) = range.end().unwrap_or((0, 0));

    let end_row = if range.is_empty() {
        max_formula_row.unwrap_or(0)
    } else {
        range_end_row.max(max_formula_row.unwrap_or(0))
    };
    let end_col = if range.is_empty() {
        max_formula_col.unwrap_or(0)
    } else {
        range_end_col.max(max_formula_col.unwrap_or(0))
    };

    // Anchor bounding box from (0, 0) so offset sheets (e.g. starting at C3) do not shift into A1.
    let width = (end_col + 1) as usize;
    let mut all_rows: Vec<Vec<Value>> = Vec::with_capacity((end_row + 1) as usize);

    for r in 0..=end_row {
        let mut row_vals = Vec::with_capacity(width);
        for c in 0..=end_col {
            let a1 = format_a1_ref(r, c as u16);
            let cell_val = if !range.is_empty()
                && r >= start_row
                && r <= range_end_row
                && c >= start_col
                && c <= range_end_col
            {
                range
                    .get((r as usize - start_row as usize, c as usize - start_col as usize))
                    .map(data_to_json)
                    .unwrap_or_else(|| Value::String(String::new()))
            } else {
                Value::String(String::new())
            };

            if let Some(formula) = formulas_map.get(&a1) {
                let is_placeholder_zero = matches!(
                    &cell_val,
                    Value::Number(n) if n.as_i64() == Some(0) || n.as_f64() == Some(0.0)
                );
                if cell_val == Value::String(String::new())
                    || cell_val.is_null()
                    || is_placeholder_zero
                {
                    row_vals.push(Value::String(formula.clone()));
                } else {
                    row_vals.push(cell_val);
                }
            } else {
                row_vals.push(cell_val);
            }
        }
        all_rows.push(row_vals);
    }

    let row0_has_text_header = all_rows.first().is_some_and(|first| {
        first.iter().any(|cell| {
            matches!(cell, Value::String(s) if !s.trim().is_empty() && !is_excel_formula(s))
        })
    });

    let (headers, rows) = if row0_has_text_header {
        let mut iter = all_rows.into_iter();
        let h = iter
            .next()
            .map(|first| first.into_iter().map(json_to_header_string).collect())
            .unwrap_or_default();
        (h, iter.collect())
    } else {
        (Vec::new(), all_rows)
    };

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
            if is_excel_formula(s) {
                worksheet.write_formula_with_format(
                    row,
                    col,
                    Formula::new(s.trim()),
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

pub(crate) fn normalize_formula(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('=') {
        trimmed.to_string()
    } else {
        format!("={trimmed}")
    }
}

/// Sanitize and deduplicate an Excel worksheet tab name (max 31 chars, no `: \ / ? * [ ]`,
/// trims leading/trailing `'`, renames reserved `"History"` to `"History_1"`, case-insensitive dedup).
fn unique_sheet_name(raw: &str, idx: usize, used: &mut HashSet<String>) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            ':' | '\\' | '/' | '?' | '*' | '[' | ']' => '_',
            _ => c,
        })
        .collect::<String>()
        .trim()
        .trim_matches('\'')
        .trim()
        .to_string();

    let base = if cleaned.is_empty() {
        format!("Hoja{}", idx + 1)
    } else if cleaned.eq_ignore_ascii_case("history") {
        "History_1".to_string()
    } else {
        cleaned
    };

    let truncated: String = base.chars().take(31).collect();
    if used.insert(truncated.to_ascii_lowercase()) {
        return truncated;
    }

    let mut suffix_num = 2usize;
    loop {
        let suffix = format!("_{suffix_num}");
        let max_prefix = 31usize.saturating_sub(suffix.len());
        let prefix: String = base.chars().take(max_prefix).collect();
        let candidate = format!("{prefix}{suffix}");
        if used.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
        suffix_num += 1;
    }
}

/// Parses an A1 cell reference matching `^\$?[A-Za-z]{1,3}\$?[1-9][0-9]*$` into 0-based `(row, col)`,
/// enforcing Excel bounds `col <= 16383` (`XFD`) and `row <= 1048575`.
pub fn parse_a1_ref(cell_ref: &str) -> Result<(u32, u16), ExcelEngineError> {
    let s = cell_ref.trim();
    let s = s.strip_prefix('$').unwrap_or(s);

    let col_len = s.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
    if !(1..=3).contains(&col_len) {
        return Err(ExcelEngineError::InvalidCellRef(cell_ref.to_string()));
    }
    let (col_part, mut rest) = s.split_at(col_len);
    rest = rest.strip_prefix('$').unwrap_or(rest);

    if rest.is_empty()
        || !rest.bytes().all(|b| b.is_ascii_digit())
        || rest.as_bytes()[0] == b'0'
    {
        return Err(ExcelEngineError::InvalidCellRef(cell_ref.to_string()));
    }

    let mut col_num: u32 = 0;
    for b in col_part.bytes() {
        let digit = (b.to_ascii_uppercase() - b'A' + 1) as u32;
        col_num = col_num
            .checked_mul(26)
            .and_then(|v| v.checked_add(digit))
            .ok_or_else(|| ExcelEngineError::InvalidCellRef(cell_ref.to_string()))?;
    }
    let col_0 = col_num
        .checked_sub(1)
        .ok_or_else(|| ExcelEngineError::InvalidCellRef(cell_ref.to_string()))?;
    if col_0 > 16383 {
        return Err(ExcelEngineError::InvalidCellRef(cell_ref.to_string()));
    }
    let col = col_0 as u16;

    let row_1: u32 = rest
        .parse()
        .map_err(|_| ExcelEngineError::InvalidCellRef(cell_ref.to_string()))?;
    let row = row_1
        .checked_sub(1)
        .ok_or_else(|| ExcelEngineError::InvalidCellRef(cell_ref.to_string()))?;
    if row > 1_048_575 {
        return Err(ExcelEngineError::InvalidCellRef(cell_ref.to_string()));
    }

    Ok((row, col))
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
