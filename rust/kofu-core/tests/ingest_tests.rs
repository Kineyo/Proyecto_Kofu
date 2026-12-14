use std::fs;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use kofu_core::{
    ingest_bytes, write_xlsx, FileIngestError, XlsxSheet, XlsxSnapshot, MAX_ZIP_ENTRIES,
};
use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Document, Object, Stream};
use serde_json::json;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn temp_test_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "kofu_ingest_test_{label}_{}_{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn build_zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default();
        for (name, data) in entries {
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

fn build_sample_pdf_bytes(text: &str) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! {
            "F1" => font_id,
        },
    });
    let content = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![50.into(), 700.into()]),
            Operation::new("Tj", vec![Object::string_literal(text)]),
            Operation::new("ET", vec![]),
        ],
    };
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
    });
    let pages = dictionary! {
        "Type" => "Pages",
        "Kids" => vec![page_id.into()],
        "Count" => 1,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    };
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.compress();
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

#[test]
fn test_file_ingest_txt_xlsx_docx_pptx_and_pdf() {
    let dir = temp_test_dir("valid");
    let archivos_dir = dir.join("archivos");

    // 1. TXT with UTF-8 BOM and path traversal attempt in filename.
    let txt_res = ingest_bytes(
        "../../notes/informe.txt",
        b"\xEF\xBB\xBFHola Kofu desde Rust\nLinea 2",
        &archivos_dir,
    )
    .unwrap();
    assert_eq!(txt_res.filename, "informe.txt");
    assert_eq!(txt_res.file_type, "txt");
    assert!(txt_res.saved_path.starts_with(fs::canonicalize(&archivos_dir).unwrap()));
    assert_eq!(txt_res.text_content, "Hola Kofu desde Rust\nLinea 2");

    // 2. XLSX generated via write_xlsx.
    let xlsx_path = dir.join("tabla.xlsx");
    write_xlsx(
        &xlsx_path,
        &XlsxSnapshot {
            title: "Ventas".to_string(),
            sheets: vec![XlsxSheet {
                id: "sheet_0".to_string(),
                name: "Q1".to_string(),
                headers: vec!["Producto".to_string(), "Total".to_string()],
                rows: vec![vec![json!("Monitor"), json!(350)]],
                formulas: None,
            }],
        },
    )
    .unwrap();
    let xlsx_bytes = fs::read(&xlsx_path).unwrap();
    let xlsx_res = ingest_bytes("tabla.xlsx", &xlsx_bytes, &archivos_dir).unwrap();
    assert_eq!(xlsx_res.file_type, "xlsx");
    assert!(xlsx_res.text_content.contains("--- Hoja: Q1 ---"));
    assert!(xlsx_res.text_content.contains("Producto | Total"));
    assert!(xlsx_res.text_content.contains("Monitor | 350"));

    // 3. DOCX with paragraphs and a table.
    let doc_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>Resumen Ejecutivo</w:t></w:r></w:p>
    <w:tbl>
      <w:tr>
        <w:tc><w:p><w:r><w:t>KPI</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>99%</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
    let docx_bytes = build_zip_bytes(&[("word/document.xml", doc_xml)]);
    let docx_res = ingest_bytes("reporte.docx", &docx_bytes, &archivos_dir).unwrap();
    assert_eq!(docx_res.file_type, "docx");
    assert!(docx_res.text_content.contains("Resumen Ejecutivo"));
    assert!(docx_res.text_content.contains("KPI | 99%"));

    // 4. PPTX with slide + speaker notes.
    let slide_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Arquitectura Kofu</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
    let notes_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:notes xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <a:p><a:r><a:t>Mencionar latencia local</a:t></a:r></a:p>
</p:notes>"#;
    let pptx_bytes = build_zip_bytes(&[
        ("ppt/presentation.xml", b"<p:presentation/>"),
        ("ppt/slides/slide1.xml", slide_xml),
        ("ppt/notesSlides/notesSlide1.xml", notes_xml),
    ]);
    let pptx_res = ingest_bytes("deck.pptx", &pptx_bytes, &archivos_dir).unwrap();
    assert!(pptx_res.text_content.contains("--- Diapositiva 1 ---"));
    assert!(pptx_res.text_content.contains("Arquitectura Kofu"));
    assert!(pptx_res.text_content.contains("Mencionar latencia local"));

    // 5. PDF generated in memory with lopdf.
    let pdf_bytes = build_sample_pdf_bytes("Kofu Offline PDF");
    let pdf_res = ingest_bytes("manual.pdf", &pdf_bytes, &archivos_dir).unwrap();
    assert_eq!(pdf_res.file_type, "pdf");
    assert!(
        pdf_res.text_content.contains("Kofu Offline PDF"),
        "unexpected PDF text: {}",
        pdf_res.text_content
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_file_ingest_rejects_forged_magic_bytes_and_zip_bombs() {
    let dir = temp_test_dir("forged");
    let archivos_dir = dir.join("archivos");

    // Plain text disguised as PDF.
    assert!(matches!(
        ingest_bytes("fake.pdf", b"Not really a PDF", &archivos_dir),
        Err(FileIngestError::InvalidMagicBytes { .. })
    ));

    // Plain ZIP missing word/document.xml disguised as DOCX.
    let fake_docx = build_zip_bytes(&[("hello.txt", b"world")]);
    assert!(matches!(
        ingest_bytes("fake.docx", &fake_docx, &archivos_dir),
        Err(FileIngestError::InvalidMagicBytes { .. })
    ));

    // Binary NUL bytes disguised as TXT.
    assert!(matches!(
        ingest_bytes("binary.txt", b"abc\x00def", &archivos_dir),
        Err(FileIngestError::InvalidMagicBytes { .. })
    ));

    // JPEG header disguised as PNG.
    assert!(matches!(
        ingest_bytes("fake.png", &[0xFF, 0xD8, 0xFF, 0xE0], &archivos_dir),
        Err(FileIngestError::InvalidMagicBytes { .. })
    ));

    // ZIP with > MAX_ZIP_ENTRIES rejected as UnsafeArchive.
    let mut many_entries = Vec::with_capacity(MAX_ZIP_ENTRIES + 2);
    many_entries.push(("word/document.xml".to_string(), b"<w:document/>".as_slice()));
    for i in 0..=MAX_ZIP_ENTRIES {
        many_entries.push((format!("word/extra_{i}.xml"), b"x".as_slice()));
    }
    let refs: Vec<(&str, &[u8])> = many_entries
        .iter()
        .map(|(n, d)| (n.as_str(), *d))
        .collect();
    let bomb_zip = build_zip_bytes(&refs);
    assert!(matches!(
        ingest_bytes("bomb.docx", &bomb_zip, &archivos_dir),
        Err(FileIngestError::UnsafeArchive(_))
    ));

    let _ = fs::remove_dir_all(&dir);
}
