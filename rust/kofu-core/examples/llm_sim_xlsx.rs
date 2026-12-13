//! End-to-end local-LLM simulation for Kofu's pure-Rust Excel engine
//! (`rust_xlsxwriter` + `calamine` + `apply_target_patch`) with zero Python.
//!
//! Run from repo root:
//!   cargo run --example llm_sim_xlsx --manifest-path rust/kofu-core/Cargo.toml

use std::fs;
use std::path::Path;
use std::time::Instant;

use kofu_core::{apply_target_patch, read_xlsx, write_xlsx, OfficeSnapshot, XlsxSnapshot};
use serde_json::{json, Value};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = Path::new("output/swarm_e2e");
    fs::create_dir_all(out_dir)?;

    let initial_path = out_dir.join("llm_sim_report.xlsx");
    let patched_path = out_dir.join("llm_sim_report_patched.xlsx");

    // 1. Simulate local LLM generating a realistic Spanish 2-sheet financial XlsxSnapshot JSON.
    let llm_json = r#"{
      "title": "Reporte Financiero Q4 2026",
      "sheets": [
        {
          "id": "sheet_0",
          "name": "Ventas Q4",
          "headers": ["Producto", "Unidades", "Precio Unitario (EUR)", "Ingresos (EUR)"],
          "rows": [
            ["Licencia Kofu Pro", 145, 299.0, "=B2*C2"],
            ["Soporte Empresarial", 38, 1250.0, "=B3*C3"],
            ["Consultoría IA Local", 22, 1800.0, "=B4*C4"],
            ["Módulo Conector ERP", 64, 450.0, "=B5*C5"],
            ["Total Q4", "=SUM(B2:B5)", null, "=SUM(D2:D5)"]
          ],
          "formulas": {
            "D2": "=B2*C2",
            "D3": "=B3*C3",
            "D4": "=B4*C4",
            "D5": "=B5*C5",
            "B6": "=SUM(B2:B5)",
            "D6": "=SUM(D2:D5)"
          }
        },
        {
          "id": "sheet_1",
          "name": "Resumen",
          "headers": ["KPI Financiero", "Valor", "Unidad", "Estado"],
          "rows": [
            ["Ingresos Totales Q4", "=SUM('Ventas Q4'!D2:D5)", "EUR", "Objetivo cumplido"],
            ["Unidades Vendidas", "=SUM('Ventas Q4'!B2:B5)", "uds", "En crecimiento"],
            ["Margen Operativo Est.", 0.68, "%", "Saludable"],
            ["Beneficio Neto Est.", "=B2*B4", "EUR", "Proyectado"]
          ],
          "formulas": {
            "B2": "=SUM('Ventas Q4'!D2:D5)",
            "B3": "=SUM('Ventas Q4'!B2:B5)",
            "B5": "=B2*B4"
          }
        }
      ]
    }"#;

    let t_parse = Instant::now();
    let initial_xlsx: XlsxSnapshot = serde_json::from_str(llm_json)?;
    let parse_dur = t_parse.elapsed();

    let mut snapshot = OfficeSnapshot::Xlsx(initial_xlsx);
    snapshot.ensure_ids();

    // 2. Measure write_xlsx -> output/swarm_e2e/llm_sim_report.xlsx
    let xlsx_ref = match &snapshot {
        OfficeSnapshot::Xlsx(x) => x,
        _ => unreachable!(),
    };

    let t_write_initial = Instant::now();
    write_xlsx(&initial_path, xlsx_ref)?;
    let write_initial_dur = t_write_initial.elapsed();
    let initial_size = fs::metadata(&initial_path)?.len();

    // 3. Measure read_xlsx (via calamine) and verify sheet names, headers, rows, formulas
    let t_read_initial = Instant::now();
    let read_initial = read_xlsx(&initial_path)?;
    let read_initial_dur = t_read_initial.elapsed();

    assert_eq!(read_initial.sheets.len(), 2, "Expected 2 worksheets");

    let s0 = &read_initial.sheets[0];
    assert_eq!(s0.id, "sheet_0");
    assert_eq!(s0.name, "Ventas Q4");
    assert_eq!(
        s0.headers,
        vec![
            "Producto",
            "Unidades",
            "Precio Unitario (EUR)",
            "Ingresos (EUR)"
        ]
    );
    assert_eq!(s0.rows.len(), 5, "4 product rows + 1 Total Q4 row");
    assert_eq!(s0.rows[0][0], json!("Licencia Kofu Pro"));
    assert_eq!(s0.rows[0][1], json!(145));
    assert_eq!(s0.rows[0][2], json!(299));
    assert_eq!(s0.rows[3][0], json!("Módulo Conector ERP"));
    assert_eq!(s0.rows[4][0], json!("Total Q4"));
    let s0_formulas = s0
        .formulas
        .as_ref()
        .expect("sheet_0 formulas must round-trip");
    assert_eq!(s0_formulas.get("D6").map(String::as_str), Some("=SUM(D2:D5)"));
    assert_eq!(s0_formulas.get("B6").map(String::as_str), Some("=SUM(B2:B5)"));

    let s1 = &read_initial.sheets[1];
    assert_eq!(s1.id, "sheet_1");
    assert_eq!(s1.name, "Resumen");
    assert_eq!(
        s1.headers,
        vec!["KPI Financiero", "Valor", "Unidad", "Estado"]
    );
    assert_eq!(s1.rows.len(), 4);
    assert_eq!(s1.rows[2][1], json!(0.68));
    let s1_formulas = s1
        .formulas
        .as_ref()
        .expect("sheet_1 formulas must round-trip");
    assert_eq!(
        s1_formulas.get("B2").map(String::as_str),
        Some("=SUM('Ventas Q4'!D2:D5)")
    );
    assert_eq!(s1_formulas.get("B5").map(String::as_str), Some("=B2*B4"));

    // 4. Simulate user adding sheet_1 ("Resumen") to context -> apply_target_patch ONLY on sheet_1
    let llm_patch_json = r#"{
      "name": "Resumen",
      "headers": ["KPI Financiero", "Valor Actualizado", "Unidad", "Estado"],
      "rows": [
        ["Ingresos Totales Q4", "=SUM('Ventas Q4'!D2:D5)", "EUR", "Superado (+8%)"],
        ["Unidades Vendidas", "=SUM('Ventas Q4'!B2:B5)", "uds", "En crecimiento"],
        ["Ticket Promedio", "=B2/B3", "EUR/ud", "Optimizado"],
        ["Margen Operativo Est.", 0.72, "%", "Excelente"],
        ["Beneficio Neto Est.", "=B2*B5", "EUR", "Revisado al alza"]
      ],
      "formulas": {
        "B2": "=SUM('Ventas Q4'!D2:D5)",
        "B3": "=SUM('Ventas Q4'!B2:B5)",
        "B4": "=B2/B3",
        "B6": "=B2*B5"
      }
    }"#;
    let patch_val: Value = serde_json::from_str(llm_patch_json)?;

    let t_patch = Instant::now();
    apply_target_patch(&mut snapshot, "sheet_1", patch_val)?;
    let patch_dur = t_patch.elapsed();

    let patched_xlsx_ref = match &snapshot {
        OfficeSnapshot::Xlsx(x) => x,
        _ => unreachable!(),
    };

    let t_write_patched = Instant::now();
    write_xlsx(&patched_path, patched_xlsx_ref)?;
    let write_patched_dur = t_write_patched.elapsed();
    let patched_size = fs::metadata(&patched_path)?.len();

    // 5. Read back patched file and verify sheet_0 unchanged & sheet_1 reflects exact patch
    let t_read_patched = Instant::now();
    let read_patched = read_xlsx(&patched_path)?;
    let read_patched_dur = t_read_patched.elapsed();

    assert_eq!(read_patched.sheets.len(), 2);

    let patched_s0 = &read_patched.sheets[0];
    assert_eq!(
        patched_s0, s0,
        "sheet_0 ('Ventas Q4') must be completely unchanged after patching sheet_1"
    );

    let patched_s1 = &read_patched.sheets[1];
    assert_eq!(patched_s1.id, "sheet_1");
    assert_eq!(patched_s1.name, "Resumen");
    assert_eq!(
        patched_s1.headers,
        vec!["KPI Financiero", "Valor Actualizado", "Unidad", "Estado"]
    );
    assert_eq!(patched_s1.rows.len(), 5);
    assert_eq!(patched_s1.rows[0][3], json!("Superado (+8%)"));
    assert_eq!(patched_s1.rows[2][0], json!("Ticket Promedio"));
    assert_eq!(patched_s1.rows[3][1], json!(0.72));
    assert_eq!(patched_s1.rows[4][3], json!("Revisado al alza"));
    let patched_s1_formulas = patched_s1
        .formulas
        .as_ref()
        .expect("patched sheet_1 formulas must round-trip");
    assert_eq!(
        patched_s1_formulas.get("B4").map(String::as_str),
        Some("=B2/B3")
    );
    assert_eq!(
        patched_s1_formulas.get("B6").map(String::as_str),
        Some("=B2*B5")
    );

    println!("=== Kofu Pure-Rust Excel E2E Simulation (llm_sim_xlsx) ===");
    println!(
        "JSON parse:           {:>8} us ({:.3} ms)",
        parse_dur.as_micros(),
        parse_dur.as_secs_f64() * 1000.0
    );
    println!(
        "write_xlsx (initial): {:>8} us ({:.3} ms) -> {} ({} bytes)",
        write_initial_dur.as_micros(),
        write_initial_dur.as_secs_f64() * 1000.0,
        initial_path.display(),
        initial_size
    );
    println!(
        "read_xlsx (initial):  {:>8} us ({:.3} ms) -> {} sheets verified",
        read_initial_dur.as_micros(),
        read_initial_dur.as_secs_f64() * 1000.0,
        read_initial.sheets.len()
    );
    println!(
        "apply_target_patch:   {:>8} us ({:.3} ms) -> target=sheet_1",
        patch_dur.as_micros(),
        patch_dur.as_secs_f64() * 1000.0
    );
    println!(
        "write_xlsx (patched): {:>8} us ({:.3} ms) -> {} ({} bytes)",
        write_patched_dur.as_micros(),
        write_patched_dur.as_secs_f64() * 1000.0,
        patched_path.display(),
        patched_size
    );
    println!(
        "read_xlsx (patched):  {:>8} us ({:.3} ms) -> sheet_0 unchanged, sheet_1 patched",
        read_patched_dur.as_micros(),
        read_patched_dur.as_secs_f64() * 1000.0
    );
    println!(
        "VERIFICATION: PASS (sheet_0 '{}' unchanged; sheet_1 '{}' updated {} -> {} rows, formulas={})",
        patched_s0.name,
        patched_s1.name,
        s1.rows.len(),
        patched_s1.rows.len(),
        patched_s1_formulas.len()
    );

    Ok(())
}
