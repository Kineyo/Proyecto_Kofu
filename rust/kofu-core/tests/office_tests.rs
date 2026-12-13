use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use kofu_core::{
    apply_target_patch, format_a1_ref, parse_a1_ref, read_xlsx, write_xlsx, DocxBlock,
    DocxBlockKind, DocxSnapshot, OfficeBridge, OfficeBridgeError, OfficeFormat, OfficeRequest,
    OfficeSnapshot, OfficeSnapshotError, PptxSlide, PptxSnapshot, XlsxSheet, XlsxSnapshot,
};
use serde_json::json;

fn temp_test_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "kofu_office_test_{label}_{}_{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn test_a1_ref_helpers() {
    assert_eq!(parse_a1_ref("A1").unwrap(), (0, 0));
    assert_eq!(parse_a1_ref("D2").unwrap(), (1, 3));
    assert_eq!(parse_a1_ref("$AA$10").unwrap(), (9, 26));
    assert_eq!(format_a1_ref(0, 0), "A1");
    assert_eq!(format_a1_ref(1, 3), "D2");
    assert_eq!(format_a1_ref(9, 26), "AA10");
    assert!(parse_a1_ref("A0").is_err());
    assert!(parse_a1_ref("12").is_err());
    assert!(parse_a1_ref("").is_err());
}

#[test]
fn test_write_and_read_xlsx_multi_sheet_and_formulas() {
    let dir = temp_test_dir("xlsx_rw");
    let xlsx_path = dir.join("nested").join("presupuesto.xlsx");

    let mut formulas = BTreeMap::new();
    formulas.insert("D4".to_string(), "=SUM(D2:D3)".to_string());

    let snapshot = XlsxSnapshot {
        title: "Presupuesto 2026".to_string(),
        sheets: vec![
            XlsxSheet {
                id: "sheet_0".to_string(),
                name: "Ventas:Q1/2026*Test?LongSheetNameExceeding31Chars".to_string(),
                headers: vec![
                    "Producto".to_string(),
                    "Precio".to_string(),
                    "Cantidad".to_string(),
                    "Subtotal".to_string(),
                ],
                rows: vec![
                    vec![json!("Laptop"), json!(1200.5), json!(2), json!("=B2*C2")],
                    vec![json!("Mouse"), json!(25), json!(4), json!("=B3*C3")],
                    vec![json!("Total"), json!(null), json!(null), json!("")],
                ],
                formulas: Some(formulas),
            },
            XlsxSheet {
                id: "sheet_1".to_string(),
                name: "Resumen".to_string(),
                headers: vec!["Métrica".to_string(), "Activo".to_string()],
                rows: vec![vec![json!("Validado"), json!(true)]],
                formulas: None,
            },
        ],
    };

    let out = write_xlsx(&xlsx_path, &snapshot).unwrap();
    assert_eq!(out, xlsx_path);
    assert!(xlsx_path.is_file());

    let read_back = read_xlsx(&xlsx_path).unwrap();
    assert_eq!(read_back.sheets.len(), 2);

    let s0 = &read_back.sheets[0];
    assert_eq!(s0.id, "sheet_0");
    assert!(s0.name.len() <= 31);
    assert_eq!(
        s0.headers,
        vec!["Producto", "Precio", "Cantidad", "Subtotal"]
    );
    assert_eq!(s0.rows.len(), 3);
    assert_eq!(s0.rows[0][0], json!("Laptop"));
    assert_eq!(s0.rows[0][1], json!(1200.5));
    assert_eq!(s0.rows[0][2], json!(2));

    let s0_formulas = s0.formulas.as_ref().expect("formulas should round-trip");
    assert_eq!(s0_formulas.get("D2").map(String::as_str), Some("=B2*C2"));
    assert_eq!(s0_formulas.get("D3").map(String::as_str), Some("=B3*C3"));
    assert_eq!(
        s0_formulas.get("D4").map(String::as_str),
        Some("=SUM(D2:D3)")
    );

    let s1 = &read_back.sheets[1];
    assert_eq!(s1.id, "sheet_1");
    assert_eq!(s1.name, "Resumen");
    assert_eq!(s1.headers, vec!["Métrica", "Activo"]);
    assert_eq!(s1.rows[0], vec![json!("Validado"), json!(true)]);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_apply_target_patch_preserves_siblings() {
    let mut doc = OfficeSnapshot::Docx(DocxSnapshot {
        title: "Informe".to_string(),
        style: "professional".to_string(),
        template_path: None,
        blocks: vec![
            DocxBlock {
                id: "block_0".to_string(),
                kind: DocxBlockKind::Heading,
                text: Some("Introducción".to_string()),
                level: Some(1),
                items: None,
                rows: None,
                image_path: None,
                caption: None,
            },
            DocxBlock {
                id: "block_1".to_string(),
                kind: DocxBlockKind::Paragraph,
                text: Some("Texto original".to_string()),
                level: None,
                items: None,
                rows: None,
                image_path: None,
                caption: None,
            },
        ],
    });

    apply_target_patch(
        &mut doc,
        "block_1",
        json!({
            "id": "tampered_id",
            "text": "Texto mejorado",
            "caption": "Nota"
        }),
    )
    .unwrap();

    if let OfficeSnapshot::Docx(d) = &doc {
        assert_eq!(d.blocks[0].text.as_deref(), Some("Introducción"));
        assert_eq!(d.blocks[1].id, "block_1");
        assert_eq!(d.blocks[1].text.as_deref(), Some("Texto mejorado"));
        assert_eq!(d.blocks[1].caption.as_deref(), Some("Nota"));
    } else {
        panic!("expected DocxSnapshot");
    }

    let mut ppt = OfficeSnapshot::Pptx(PptxSnapshot {
        title: "Deck".to_string(),
        theme: "modern".to_string(),
        template_path: None,
        slides: vec![
            PptxSlide {
                id: "slide_0".to_string(),
                index: 0,
                layout: Some(json!(0)),
                title: "Portada".to_string(),
                body: "Subtítulo".to_string(),
                notes: None,
                image_path: None,
                image_position: None,
            },
            PptxSlide {
                id: "slide_1".to_string(),
                index: 1,
                layout: Some(json!(1)),
                title: "Agenda".to_string(),
                body: "- Punto A".to_string(),
                notes: Some("Nota inicial".to_string()),
                image_path: None,
                image_position: None,
            },
        ],
    });

    apply_target_patch(
        &mut ppt,
        "slide_1",
        json!({
            "body": "- Punto A\n- Punto B",
            "notes": null,
            "image_path": "/tmp/chart.png",
            "image_position": "right"
        }),
    )
    .unwrap();

    if let OfficeSnapshot::Pptx(p) = &ppt {
        assert_eq!(p.slides[0].title, "Portada");
        assert_eq!(p.slides[1].body, "- Punto A\n- Punto B");
        assert_eq!(p.slides[1].notes, None);
        assert_eq!(p.slides[1].image_path.as_deref(), Some("/tmp/chart.png"));
    } else {
        panic!("expected PptxSnapshot");
    }

    assert!(matches!(
        apply_target_patch(&mut ppt, "slide_99", json!({"title": "X"})),
        Err(OfficeSnapshotError::TargetNotFound { .. })
    ));
    assert!(matches!(
        apply_target_patch(&mut ppt, "slide_0", json!(["not", "object"])),
        Err(OfficeSnapshotError::InvalidPatch(_))
    ));
}

#[test]
fn test_office_bridge_native_xlsx_inspect_save_and_patch() {
    let dir = temp_test_dir("bridge_xlsx");
    let xlsx_path = dir.join("datos.xlsx");

    // Even without a valid python worker script, .xlsx routes natively to Rust excel_engine.
    let bridge = OfficeBridge::new(PathBuf::from("python3"), dir.join("nonexistent_worker.py"));

    let initial = OfficeSnapshot::Xlsx(XlsxSnapshot {
        title: "Datos".to_string(),
        sheets: vec![
            XlsxSheet {
                id: "sheet_0".to_string(),
                name: "Enero".to_string(),
                headers: vec!["Item".to_string(), "Valor".to_string()],
                rows: vec![vec![json!("A"), json!(10)]],
                formulas: None,
            },
            XlsxSheet {
                id: "sheet_1".to_string(),
                name: "Febrero".to_string(),
                headers: vec!["Item".to_string(), "Valor".to_string()],
                rows: vec![vec![json!("B"), json!(20)]],
                formulas: None,
            },
        ],
    });

    let save_resp = bridge.save_snapshot(&xlsx_path, &initial).unwrap();
    assert!(save_resp.ok);
    assert!(xlsx_path.is_file());

    let (patched_snapshot, patch_resp) = bridge
        .patch_element(
            &xlsx_path,
            "sheet_1",
            json!({
                "rows": [["B", 25], ["C", "=B2*2"]]
            }),
        )
        .unwrap();
    assert!(patch_resp.ok);

    if let OfficeSnapshot::Xlsx(xls) = patched_snapshot {
        assert_eq!(xls.sheets[0].rows[0], vec![json!("A"), json!(10)]);
        assert_eq!(xls.sheets[1].rows[0], vec![json!("B"), json!(25)]);
    } else {
        panic!("expected Xlsx snapshot");
    }

    let reinspected = bridge.inspect(&xlsx_path).unwrap();
    if let OfficeSnapshot::Xlsx(xls) = reinspected {
        assert_eq!(xls.sheets[0].rows[0], vec![json!("A"), json!(10)]);
        assert_eq!(xls.sheets[1].rows[0], vec![json!("B"), json!(25)]);
        assert_eq!(
            xls.sheets[1]
                .formulas
                .as_ref()
                .and_then(|f| f.get("B3"))
                .map(String::as_str),
            Some("=B2*2")
        );
    } else {
        panic!("expected Xlsx snapshot");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_office_bridge_daemon_jsonl_reuse_and_fallback() {
    let dir = temp_test_dir("daemon_jsonl");
    let pid_log = dir.join("pids.log");
    let worker = dir.join("daemon_worker.py");

    fs::write(
        &worker,
        format!(
            r#"import json, os, sys

PID_LOG = {pid_log:?}

def handle(req):
    with open(PID_LOG, "a", encoding="utf-8") as fh:
        fh.write(f"{{os.getpid()}}\n")
    action = req.get("action") or req.get("format")
    if action == "inspect":
        return {{
            "ok": True,
            "snapshot": {{
                "format": "docx",
                "title": "Doc Test",
                "style": "professional",
                "blocks": [
                    {{"id": "block_0", "kind": "paragraph", "text": "Hola"}}
                ]
            }}
        }}
    if action == "save_snapshot":
        return {{"ok": True, "path": req["output_path"]}}
    return {{"ok": True, "path": req.get("output_path")}}

if "--daemon" in sys.argv:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        req = json.loads(line)
        if req.get("payload", {{}}).get("crash_daemon"):
            sys.exit(1)
        sys.stdout.write(json.dumps(handle(req)) + "\n")
        sys.stdout.flush()
else:
    req = json.load(sys.stdin)
    sys.stdout.write(json.dumps(handle(req)) + "\n")
    sys.stdout.flush()
"#,
            pid_log = pid_log.to_string_lossy().to_string()
        ),
    )
    .unwrap();

    let bridge = OfficeBridge::new(PathBuf::from("python3"), worker.clone());
    assert!(!bridge.is_daemon_running());

    // Request 1: generate (spawns warm daemon)
    let resp1 = bridge
        .generate(&OfficeRequest {
            format: OfficeFormat::Docx,
            output_path: dir.join("a.docx"),
            payload: json!({"title": "A"}),
        })
        .unwrap();
    assert!(resp1.ok);
    assert!(bridge.is_daemon_running());

    // Request 2: inspect (reuses same daemon PID)
    let snap = bridge.inspect(&dir.join("a.docx")).unwrap();
    assert_eq!(snap.format_name(), "docx");

    // Request 3: save_snapshot (reuses same daemon PID)
    let resp3 = bridge.save_snapshot(&dir.join("a.docx"), &snap).unwrap();
    assert!(resp3.ok);

    let pids: Vec<String> = fs::read_to_string(&pid_log)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(pids.len(), 3);
    assert_eq!(pids[0], pids[1]);
    assert_eq!(pids[1], pids[2]);

    // Request 4: simulate daemon crash -> must fall back automatically to one-shot!
    let resp4 = bridge
        .generate(&OfficeRequest {
            format: OfficeFormat::Pptx,
            output_path: dir.join("b.pptx"),
            payload: json!({"crash_daemon": true}),
        })
        .unwrap();
    assert!(resp4.ok);
    assert_eq!(
        resp4.path.as_deref(),
        Some(dir.join("b.pptx").to_string_lossy().as_ref())
    );
    assert!(!bridge.is_daemon_running());

    bridge.shutdown_daemon();

    // Unsupported format check
    assert!(matches!(
        bridge.inspect(&dir.join("notes.txt")),
        Err(OfficeBridgeError::UnsupportedFormat(_))
    ));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_office_bridge_resolves_and_runs_bundled_sidecar() {
    use kofu_core::KofuPaths;

    let dir = temp_test_dir("bridge_sidecar");
    let exec_dir = dir.join("exec");
    let base_dir = dir.join("base");
    let sidecar_dir = exec_dir.join("office-worker");
    fs::create_dir_all(&sidecar_dir).unwrap();
    fs::create_dir_all(&base_dir).unwrap();

    #[cfg(not(target_os = "windows"))]
    let sidecar_path = {
        use std::os::unix::fs::PermissionsExt;
        let p = sidecar_dir.join("kofu-office-worker");
        let script = r#"#!/usr/bin/env python3
import json, sys
if "--daemon" in sys.argv:
    for line in sys.stdin:
        if not line.strip():
            continue
        req = json.loads(line)
        print(json.dumps({"ok": True, "path": req.get("output_path"), "error": None}), flush=True)
else:
    req = json.loads(sys.stdin.read())
    print(json.dumps({"ok": True, "path": req.get("output_path"), "error": None}), flush=True)
"#;
        fs::write(&p, script).unwrap();
        let mut perms = fs::metadata(&p).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&p, perms).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(25));
        p
    };

    #[cfg(target_os = "windows")]
    let sidecar_path = {
        let p = sidecar_dir.join("kofu-office-worker.exe");
        fs::write(&p, b"").unwrap();
        p
    };

    let paths = KofuPaths::from_dirs(base_dir, exec_dir);
    let bridge = OfficeBridge::from_paths(&paths);
    assert_eq!(bridge.sidecar_bin.as_deref(), Some(sidecar_path.as_path()));

    #[cfg(not(target_os = "windows"))]
    {
        let out = dir.join("sidecar.docx");
        let resp = bridge
            .generate(&OfficeRequest {
                format: OfficeFormat::Docx,
                output_path: out.clone(),
                payload: json!({"content": []}),
            })
            .unwrap();
        assert!(resp.ok);
        assert_eq!(resp.path.as_deref(), Some(out.to_string_lossy().as_ref()));
        assert!(bridge.is_daemon_running());
        bridge.shutdown_daemon();
    }

    let _ = fs::remove_dir_all(&dir);
}
