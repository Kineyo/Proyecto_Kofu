# -*- coding: utf-8 -*-
"""Tests for OfficeAgent image support and office_worker.py (--daemon, inspect, save_snapshot)."""
from __future__ import annotations

import json
import os
from pathlib import Path
import subprocess
import sys

from PIL import Image
import pytest

PROJECT_ROOT = Path(__file__).resolve().parent.parent
BACKEND_SRC = PROJECT_ROOT / "backend" / "src"
WORKER_SCRIPT = BACKEND_SRC / "office_worker.py"
if str(BACKEND_SRC) not in sys.path:
    sys.path.insert(0, str(BACKEND_SRC))


def _make_image(path: Path, fmt: str = "PNG", size=(320, 180), color=(24, 96, 180)) -> Path:
    img = Image.new("RGB", size, color)
    img.save(path, format=fmt)
    return path


# ---------------------------------------------------------------------------
# 1. Safe local image validation & embedding (.docx / .pptx / .dotx / .potx)
# ---------------------------------------------------------------------------


def test_office_agent_validate_image_path_security(tmp_path):
    from office_agent import MAX_IMAGE_BYTES, OfficeAgent

    valid_png = _make_image(tmp_path / "ok.png", "PNG")
    assert OfficeAgent.validate_image_path(str(valid_png)) == valid_png.resolve()

    # Null byte rejected
    with pytest.raises(ValueError, match="null"):
        OfficeAgent.validate_image_path(str(valid_png) + "\x00.png")

    # Unsupported extension rejected
    svg = tmp_path / "bad.svg"
    svg.write_text("<svg/>", encoding="utf-8")
    with pytest.raises(ValueError, match="Unsupported image extension"):
        OfficeAgent.validate_image_path(str(svg))

    # Non-existent file rejected
    with pytest.raises(ValueError, match="does not exist"):
        OfficeAgent.validate_image_path(str(tmp_path / "missing.png"))

    # Directory rejected
    d = tmp_path / "dir.png"
    d.mkdir()
    with pytest.raises(ValueError, match="regular file"):
        OfficeAgent.validate_image_path(str(d))

    # > 15 MB rejected (sparse file)
    huge = tmp_path / "huge.png"
    with open(huge, "wb") as fh:
        fh.truncate(MAX_IMAGE_BYTES + 1)
    with pytest.raises(ValueError, match="15 MB"):
        OfficeAgent.validate_image_path(str(huge))


def test_office_agent_word_image_blocks_and_dotx_template(tmp_path):
    from docx import Document
    from office_agent import OfficeAgent

    png_path = _make_image(tmp_path / "chart.png", "PNG")
    jpg_path = _make_image(tmp_path / "photo.jpg", "JPEG")
    webp_path = _make_image(tmp_path / "diagram.webp", "WEBP")

    dotx_templates = list((PROJECT_ROOT / "templates" / "word").glob("*.dotx"))
    assert dotx_templates, "Expected at least one .dotx template in templates/word/"

    agent = OfficeAgent()
    out_docx = tmp_path / "with_images.docx"
    blocks = [
        {"type": "document_title", "text": "Reporte Visual"},
        {"type": "image", "image_path": str(png_path), "caption": "Figura 1: PNG"},
        {"kind": "image", "image_path": str(webp_path), "caption": "Figura 2: WEBP"},
        {"kind": "paragraph", "text": "Texto con imagen adjunta.", "image_path": str(jpg_path), "caption": "Figura 3: JPG"},
    ]
    res = agent.create_word_document(
        output_path=str(out_docx),
        content_data=blocks,
        template_path=str(dotx_templates[0]),
        save_backup=False,
    )
    assert Path(res["file_path"]).exists()

    doc = Document(res["file_path"])
    assert len(doc.inline_shapes) == 3
    all_text = "\n".join(p.text for p in doc.paragraphs)
    assert "Reporte Visual" in all_text
    assert "Figura 1: PNG" in all_text
    assert "Figura 2: WEBP" in all_text
    assert "Figura 3: JPG" in all_text


def test_office_agent_pptx_image_right_half_no_overlap_and_potx(tmp_path):
    from pptx import Presentation
    from pptx.enum.shapes import MSO_SHAPE_TYPE
    from office_agent import OfficeAgent

    png_path = _make_image(tmp_path / "slide_chart.png", "PNG", size=(400, 300))
    webp_path = _make_image(tmp_path / "slide_photo.webp", "WEBP", size=(300, 300))

    potx_templates = list((PROJECT_ROOT / "templates" / "powerpoint").glob("*.potx"))
    assert potx_templates, "Expected at least one .potx template in templates/powerpoint/"

    agent = OfficeAgent()
    slides = [
        {"layout": 0, "title": "Portada Visual", "subtitle": "Subtítulo"},
        {
            "layout": 1,
            "title": "Análisis con Imagen",
            "body": "- Punto izquierdo 1\n- Punto izquierdo 2",
            "image_path": str(png_path),
            "notes": "Explicar gráfico derecho",
        },
        {
            "layout": 1,
            "title": "Imagen WEBP",
            "text": "Contenido breve a la izquierda",
            "image_path": str(webp_path),
        },
    ]

    # 1. Default deck
    out_default = tmp_path / "images_default.pptx"
    agent.create_powerpoint(str(out_default), slides, save_backup=False)
    prs = Presentation(str(out_default))
    assert len(prs.slides) == 3

    for slide_idx in (1, 2):
        slide = prs.slides[slide_idx]
        pics = [sh for sh in slide.shapes if sh.shape_type == MSO_SHAPE_TYPE.PICTURE]
        assert len(pics) == 1
        pic = pics[0]
        # Picture sits on right half (>= 50% slide width)
        assert pic.left >= prs.slide_width * 0.50

        # Non-title body shape stays strictly to the left of the picture
        title_sh = slide.shapes.title
        body_shapes = []
        for sh in slide.shapes:
            if sh == title_sh or sh == pic or not sh.has_text_frame:
                continue
            if not sh.text.strip() or "Kofu AI" in sh.text:
                continue
            body_shapes.append(sh)
            assert sh.left + sh.width <= pic.left
            assert sh.height > 0
        assert len(body_shapes) >= 1

    # 2. Real .potx template (must not corrupt XML or zero placeholder height)
    out_potx = tmp_path / "images_potx.pptx"
    agent.create_powerpoint(
        str(out_potx),
        slides,
        template_path=str(potx_templates[0]),
        save_backup=False,
    )
    prs_tpl = Presentation(str(out_potx))
    assert len(prs_tpl.slides) == 3
    s1_tpl = prs_tpl.slides[1]
    pics_tpl = [sh for sh in s1_tpl.shapes if sh.shape_type == MSO_SHAPE_TYPE.PICTURE]
    assert len(pics_tpl) == 1
    pic_tpl = pics_tpl[0]
    assert pic_tpl.left >= prs_tpl.slide_width * 0.50
    for sh in s1_tpl.shapes:
        if sh == s1_tpl.shapes.title or sh == pic_tpl or not sh.has_text_frame:
            continue
        if sh.text.strip():
            assert sh.height > 0
            assert sh.left + sh.width <= pic_tpl.left


# ---------------------------------------------------------------------------
# 2. action: "inspect" & "save_snapshot" round-trip (.docx and .pptx)
# ---------------------------------------------------------------------------


def test_office_worker_inspect_and_save_snapshot_roundtrip(tmp_path, monkeypatch):
    import office_worker

    cache_dir = tmp_path / "cache"
    monkeypatch.setattr(office_worker, "CACHE_DIR", cache_dir)

    img_doc = _make_image(tmp_path / "doc_fig.png", "PNG", size=(240, 160))
    img_ppt = _make_image(tmp_path / "ppt_fig.jpg", "JPEG", size=(320, 240))

    # --- DOCX round-trip ---
    docx_path = tmp_path / "sample.docx"
    create_doc_req = {
        "format": "docx",
        "output_path": str(docx_path),
        "payload": {
            "blocks": [
                {"kind": "heading", "level": 1, "text": "Plan Maestro"},
                {"kind": "paragraph", "text": "Resumen ejecutivo inicial."},
                {"kind": "bullets", "items": ["Objetivo A", "Objetivo B"]},
                {"kind": "table", "rows": [["Área", "Estado"], ["Core", "OK"]]},
                {"kind": "image", "image_path": str(img_doc), "caption": "Diagrama Core"},
            ]
        },
    }
    res_create_doc = office_worker.process_request(create_doc_req)
    assert res_create_doc["ok"] is True
    assert Path(res_create_doc["path"]).exists()

    res_inspect_doc = office_worker.process_request({"action": "inspect", "path": str(docx_path)})
    assert res_inspect_doc["ok"] is True
    assert res_inspect_doc["action"] == "inspect"
    snap_doc = res_inspect_doc["snapshot"]
    assert snap_doc["format"] == "docx"
    assert snap_doc["title"] == "Plan Maestro"

    blocks = snap_doc["blocks"]
    assert [b["id"] for b in blocks] == [f"block_{i}" for i in range(len(blocks))]
    kinds = [b["kind"] for b in blocks]
    assert kinds == ["heading", "paragraph", "bullets", "table", "image"]
    assert blocks[2]["items"] == ["Objetivo A", "Objetivo B"]
    assert blocks[3]["rows"] == [["Área", "Estado"], ["Core", "OK"]]
    assert blocks[4]["caption"] == "Diagrama Core"

    extracted_doc_img = Path(blocks[4]["image_path"])
    assert extracted_doc_img.exists()
    assert extracted_doc_img.parent == (cache_dir / "preview_assets").resolve()

    # Edit snapshot and save_snapshot to new path
    blocks[1]["text"] = "Resumen ejecutivo actualizado."
    docx_edited = tmp_path / "sample_edited.docx"
    res_save_doc = office_worker.process_request(
        {
            "action": "save_snapshot",
            "output_path": str(docx_edited),
            "snapshot": snap_doc,
        }
    )
    assert res_save_doc["ok"] is True
    res_reinspect_doc = office_worker.process_request({"action": "inspect", "path": str(docx_edited)})
    assert res_reinspect_doc["ok"] is True
    re_blocks = res_reinspect_doc["snapshot"]["blocks"]
    assert re_blocks[1]["text"] == "Resumen ejecutivo actualizado."
    assert any(b["kind"] == "image" and b.get("caption") == "Diagrama Core" for b in re_blocks)

    # --- PPTX round-trip ---
    pptx_path = tmp_path / "deck.pptx"
    create_ppt_req = {
        "format": "pptx",
        "output_path": str(pptx_path),
        "payload": {
            "slides": [
                {"layout": 0, "title": "Deck Kofu", "body": "Edición Desktop"},
                {
                    "layout": 1,
                    "title": "Arquitectura",
                    "body": "- Rust Core\n- Python Worker",
                    "notes": "Mencionar modo daemon",
                    "image_path": str(img_ppt),
                    "image_position": "right",
                },
            ]
        },
    }
    res_create_ppt = office_worker.process_request(create_ppt_req)
    assert res_create_ppt["ok"] is True

    res_inspect_ppt = office_worker.process_request({"action": "inspect", "path": str(pptx_path)})
    assert res_inspect_ppt["ok"] is True
    snap_ppt = res_inspect_ppt["snapshot"]
    assert snap_ppt["format"] == "pptx"
    assert snap_ppt["title"] == "Deck Kofu"
    slides = snap_ppt["slides"]
    assert len(slides) == 2
    assert [s["id"] for s in slides] == ["slide_0", "slide_1"]
    assert slides[0]["title"] == "Deck Kofu"
    assert slides[0]["subtitle"] == "Edición Desktop"
    assert slides[1]["title"] == "Arquitectura"
    assert "Rust Core" in slides[1]["body"]
    assert slides[1]["notes"] == "Mencionar modo daemon"
    assert slides[1]["image_position"] == "right"

    extracted_ppt_img = Path(slides[1]["image_path"])
    assert extracted_ppt_img.exists()
    assert extracted_ppt_img.parent == (cache_dir / "preview_assets").resolve()

    # Modify slide 1 and save_snapshot
    slides[1]["title"] = "Arquitectura v2"
    pptx_edited = tmp_path / "deck_edited.pptx"
    res_save_ppt = office_worker.process_request(
        {
            "action": "save_snapshot",
            "output_path": str(pptx_edited),
            "snapshot": snap_ppt,
        }
    )
    assert res_save_ppt["ok"] is True
    res_reinspect_ppt = office_worker.process_request({"action": "inspect", "path": str(pptx_edited)})
    assert res_reinspect_ppt["ok"] is True
    re_slides = res_reinspect_ppt["snapshot"]["slides"]
    assert re_slides[1]["title"] == "Arquitectura v2"
    assert re_slides[1]["notes"] == "Mencionar modo daemon"
    assert re_slides[1]["image_path"] is not None


# ---------------------------------------------------------------------------
# 3. --daemon persistent multi-request JSONL mode
# ---------------------------------------------------------------------------


def test_office_worker_daemon_jsonl_multi_request(tmp_path):
    img_path = _make_image(tmp_path / "daemon_img.png", "PNG")
    out_docx = tmp_path / "daemon_doc.docx"
    out_pptx = tmp_path / "daemon_deck.pptx"
    out_saved = tmp_path / "daemon_doc_saved.docx"

    env = dict(os.environ)
    env["XDG_DATA_HOME"] = str(tmp_path / "xdg_data")

    proc = subprocess.Popen(
        [sys.executable, str(WORKER_SCRIPT), "--daemon"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        env=env,
    )
    assert proc.stdin is not None and proc.stdout is not None

    def send(req_obj) -> dict:
        proc.stdin.write(json.dumps(req_obj, ensure_ascii=False) + "\n")
        proc.stdin.flush()
        line = proc.stdout.readline()
        assert line, "Daemon closed stdout unexpectedly"
        return json.loads(line)

    try:
        # 1. Create DOCX
        r1 = send(
            {
                "format": "docx",
                "output_path": str(out_docx),
                "payload": {
                    "blocks": [
                        {"kind": "heading", "level": 1, "text": "Daemon Doc"},
                        {"kind": "image", "image_path": str(img_path), "caption": "Daemon Img"},
                    ]
                },
            }
        )
        assert r1["ok"] is True
        assert Path(r1["path"]).exists()

        # 2. Create PPTX
        r2 = send(
            {
                "format": "pptx",
                "output_path": str(out_pptx),
                "payload": {
                    "slides": [
                        {"layout": 1, "title": "Daemon Slide", "body": "Línea 1", "image_path": str(img_path)}
                    ]
                },
            }
        )
        assert r2["ok"] is True
        assert Path(r2["path"]).exists()

        # 3. Invalid request returns ok:false without crashing daemon
        r_err = send({"action": "inspect", "path": str(tmp_path / "nope.docx")})
        assert r_err["ok"] is False
        assert r_err["error"]

        # 4. Inspect DOCX in the same warm daemon
        r3 = send({"action": "inspect", "path": str(out_docx)})
        assert r3["ok"] is True
        snap = r3["snapshot"]
        assert snap["format"] == "docx"
        assert snap["blocks"][0]["text"] == "Daemon Doc"
        assert Path(snap["blocks"][1]["image_path"]).exists()

        # 5. Save snapshot in the same warm daemon
        snap["blocks"][0]["text"] = "Daemon Doc Editado"
        r4 = send({"action": "save_snapshot", "output_path": str(out_saved), "snapshot": snap})
        assert r4["ok"] is True
        assert Path(out_saved).exists()

        proc.stdin.close()
        ret = proc.wait(timeout=10)
        assert ret == 0
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)


# ---------------------------------------------------------------------------
# 4. Bug A & Bug B regressions: Proyecto.dotx headings & template retention
# ---------------------------------------------------------------------------


def test_proyecto_dotx_no_duplicate_headings(tmp_path, monkeypatch):
    from docx import Document
    import office_worker

    proyecto_tpl = PROJECT_ROOT / "templates" / "word" / "Proyecto.dotx"
    if not proyecto_tpl.exists():
        pytest.skip("templates/word/Proyecto.dotx not present")

    cache_dir = tmp_path / "cache"
    monkeypatch.setattr(office_worker, "CACHE_DIR", cache_dir)

    out_docx = tmp_path / "proyecto_headings.docx"
    blocks = [
        {"kind": "heading", "level": 1, "text": "Resumen Ejecutivo"},
        {"kind": "paragraph", "text": "Párrafo introductorio."},
        {"kind": "heading", "level": 2, "text": "Alcance Técnico"},
        {"kind": "paragraph", "text": "### Subtítulo Markdown\nContenido técnico."},
        {"kind": "heading", "level": 3, "text": "Riesgos"},
    ]
    res = office_worker.process_request(
        {
            "format": "docx",
            "output_path": str(out_docx),
            "template_path": str(proyecto_tpl),
            "payload": {"blocks": blocks},
        }
    )
    assert res["ok"] is True

    doc = Document(str(out_docx))
    non_empty_texts = [p.text for p in doc.paragraphs if p.text.strip()]
    assert non_empty_texts == [
        "Resumen Ejecutivo",
        "Párrafo introductorio.",
        "Alcance Técnico",
        "Subtítulo Markdown",
        "Contenido técnico.",
        "Riesgos",
    ]

    inspected = office_worker.process_request({"action": "inspect", "path": str(out_docx)})
    assert inspected["ok"] is True
    ins_blocks = inspected["snapshot"]["blocks"]
    assert [(b["kind"], b.get("level"), b.get("text")) for b in ins_blocks] == [
        ("heading", 1, "Resumen Ejecutivo"),
        ("paragraph", None, "Párrafo introductorio."),
        ("heading", 2, "Alcance Técnico"),
        ("heading", 3, "Subtítulo Markdown"),
        ("paragraph", None, "Contenido técnico."),
        ("heading", 3, "Riesgos"),
    ]


def test_heading_fallback_without_heading_style_not_duplicated(tmp_path):
    from docx import Document
    from office_agent import OfficeAgent

    # Build a minimal .docx template whose Heading styles are removed
    minimal_tpl = tmp_path / "minimal_tpl.docx"
    tpl_doc = Document()
    for st in list(tpl_doc.styles):
        if st.name.lower().startswith("heading") or st.name.lower() in ("title", "título"):
            st.delete()
    tpl_doc.save(str(minimal_tpl))

    out_docx = tmp_path / "fallback_headings.docx"
    agent = OfficeAgent()
    res = agent.create_word_document(
        output_path=str(out_docx),
        content_data=[
            {"kind": "document_title", "text": "Documento Sin Estilos"},
            {"kind": "heading", "level": 2, "text": "Sección Única"},
            {"kind": "paragraph", "text": "# Encabezado MD\nCuerpo."},
        ],
        template_path=str(minimal_tpl),
        save_backup=False,
    )
    doc = Document(res["file_path"])
    texts = [p.text for p in doc.paragraphs if p.text.strip()]
    assert texts == ["Documento Sin Estilos", "Sección Única", "Encabezado MD", "Cuerpo."]
    assert all(r.bold for r in doc.paragraphs[0].runs)
    assert all(r.bold for r in doc.paragraphs[1].runs)


def test_inspect_and_save_snapshot_preserves_template_styles_and_masters(tmp_path, monkeypatch):
    from docx import Document
    from pptx import Presentation
    import office_worker

    cache_dir = tmp_path / "cache"
    monkeypatch.setattr(office_worker, "CACHE_DIR", cache_dir)
    img_path = _make_image(tmp_path / "keep_img.png", "PNG", size=(240, 160))

    # --- DOCX (.dotx) inspect -> modify 1 block -> save_snapshot back to same path ---
    dotx_candidates = sorted((PROJECT_ROOT / "templates" / "word").glob("*.dotx"))
    assert dotx_candidates, "Expected at least one .dotx template in templates/word/"
    proyecto_tpl = PROJECT_ROOT / "templates" / "word" / "Proyecto.dotx"
    dotx_tpl = proyecto_tpl if proyecto_tpl.exists() else dotx_candidates[0]

    docx_path = tmp_path / "styled_doc.docx"
    res_doc = office_worker.process_request(
        {
            "format": "docx",
            "output_path": str(docx_path),
            "template_path": str(dotx_tpl),
            "payload": {
                "blocks": [
                    {"kind": "heading", "level": 1, "text": "Introducción"},
                    {"kind": "paragraph", "text": "Borrador inicial."},
                    {"kind": "image", "image_path": str(img_path), "caption": "Figura Base"},
                ]
            },
        }
    )
    assert res_doc["ok"] is True
    orig_style_names = {s.name for s in Document(str(docx_path)).styles}

    ins_doc = office_worker.process_request({"action": "inspect", "path": str(docx_path)})
    assert ins_doc["ok"] is True
    snap_doc = ins_doc["snapshot"]
    assert snap_doc["template_path"] == str(docx_path.resolve())

    snap_doc["blocks"][1]["text"] = "Texto actualizado en mismo archivo."
    save_same_doc = office_worker.process_request(
        {
            "action": "save_snapshot",
            "output_path": str(docx_path),
            "snapshot": snap_doc,
        }
    )
    assert save_same_doc["ok"] is True
    assert {s.name for s in Document(str(docx_path)).styles} == orig_style_names

    # Even when caller omits/nulls template_path when saving over existing docx, styles are preserved
    snap_doc_no_tpl = dict(snap_doc, template_path=None)
    snap_doc_no_tpl["blocks"][1]["text"] = "Texto actualizado sin template_path."
    save_no_tpl_doc = office_worker.process_request(
        {
            "action": "save_snapshot",
            "output_path": str(docx_path),
            "snapshot": snap_doc_no_tpl,
        }
    )
    assert save_no_tpl_doc["ok"] is True
    assert {s.name for s in Document(str(docx_path)).styles} == orig_style_names

    re_ins_doc = office_worker.process_request({"action": "inspect", "path": str(docx_path)})
    assert re_ins_doc["ok"] is True
    assert re_ins_doc["snapshot"]["blocks"][1]["text"] == "Texto actualizado sin template_path."
    assert re_ins_doc["snapshot"]["blocks"][2]["caption"] == "Figura Base"

    # --- PPTX (.potx) inspect -> modify 1 slide -> save_snapshot back to same path ---
    potx_candidates = sorted((PROJECT_ROOT / "templates" / "powerpoint").glob("*.potx"))
    assert potx_candidates, "Expected at least one .potx template in templates/powerpoint/"
    madison_tpl = PROJECT_ROOT / "templates" / "powerpoint" / "Madison Azul.potx"
    potx_tpl = madison_tpl if madison_tpl.exists() else potx_candidates[0]

    pptx_path = tmp_path / "styled_deck.pptx"
    res_ppt = office_worker.process_request(
        {
            "format": "pptx",
            "output_path": str(pptx_path),
            "template_path": str(potx_tpl),
            "payload": {
                "slides": [
                    {"layout": 0, "title": "Portada", "subtitle": "Subtítulo"},
                    {
                        "layout": 1,
                        "title": "Arquitectura",
                        "body": "- Punto 1\n- Punto 2",
                        "image_path": str(img_path),
                        "notes": "Nota conservada",
                    },
                    {"layout": 1, "title": "Cierre", "body": "Conclusiones"},
                ]
            },
        }
    )
    assert res_ppt["ok"] is True
    orig_prs = Presentation(str(pptx_path))
    orig_layout_names = [layout.name for layout in orig_prs.slide_layouts]

    ins_ppt = office_worker.process_request({"action": "inspect", "path": str(pptx_path)})
    assert ins_ppt["ok"] is True
    snap_ppt = ins_ppt["snapshot"]
    assert snap_ppt["template_path"] == str(pptx_path.resolve())

    snap_ppt["slides"][1]["title"] = "Arquitectura Actualizada"
    save_same_ppt = office_worker.process_request(
        {
            "action": "save_snapshot",
            "output_path": str(pptx_path),
            "snapshot": snap_ppt,
        }
    )
    assert save_same_ppt["ok"] is True
    after_prs = Presentation(str(pptx_path))
    assert [layout.name for layout in after_prs.slide_layouts] == orig_layout_names
    assert len(after_prs.slides) == 3
    # Ensure default-theme fallback footer was NOT injected into template slides
    for slide in after_prs.slides:
        assert all("Kofu AI  |" not in sh.text for sh in slide.shapes if sh.has_text_frame)

    # Also test saving back to same path when template_path is None
    snap_ppt_no_tpl = dict(snap_ppt, template_path=None)
    snap_ppt_no_tpl["slides"][1]["title"] = "Arquitectura Sin TemplatePath"
    save_no_tpl_ppt = office_worker.process_request(
        {
            "action": "save_snapshot",
            "output_path": str(pptx_path),
            "snapshot": snap_ppt_no_tpl,
        }
    )
    assert save_no_tpl_ppt["ok"] is True
    assert [layout.name for layout in Presentation(str(pptx_path)).slide_layouts] == orig_layout_names

    re_ins_ppt = office_worker.process_request({"action": "inspect", "path": str(pptx_path)})
    assert re_ins_ppt["ok"] is True
    assert re_ins_ppt["snapshot"]["slides"][1]["title"] == "Arquitectura Sin TemplatePath"
    assert re_ins_ppt["snapshot"]["slides"][1]["notes"] == "Nota conservada"
    assert re_ins_ppt["snapshot"]["slides"][1]["image_path"] is not None
    assert re_ins_ppt["snapshot"]["slides"][2]["title"] == "Cierre"


# ---------------------------------------------------------------------------
# 5. R6 Security, Coercion, Markdown, PPTX Layout & Round-Trip Hardening
# ---------------------------------------------------------------------------


def test_zip_bomb_and_traversal_rejected_for_dotx_potx_and_docx_pptx(tmp_path):
    import zipfile
    from office_agent import MAX_TEMPLATE_DECOMPRESSED_BYTES, OfficeAgent

    agent = OfficeAgent()

    # 1. .dotx with > 1000 entries rejected cleanly (returns None, no fall-through)
    bomb_dotx = tmp_path / "many_entries.dotx"
    with zipfile.ZipFile(bomb_dotx, "w", zipfile.ZIP_DEFLATED) as zf:
        for i in range(1005):
            zf.writestr(f"entry_{i}.xml", "<x/>")
    assert agent._resolve_template_source(str(bomb_dotx), (".dotx", ".docm"), ".docx") is None

    # 2. .docx template with > 50 MB decompressed payload rejected cleanly
    big_docx = tmp_path / "bomb.docx"
    with zipfile.ZipFile(big_docx, "w", zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("word/document.xml", b"A" * (MAX_TEMPLATE_DECOMPRESSED_BYTES + 1024))
    assert agent._resolve_template_source(str(big_docx), (".dotx", ".docm"), ".docx") is None

    # 3. .pptx template with unsafe zip path traversal rejected cleanly
    bad_pptx = tmp_path / "traversal.pptx"
    with zipfile.ZipFile(bad_pptx, "w", zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("../evil.xml", "<evil/>")
    assert agent._resolve_template_source(str(bad_pptx), (".potx", ".potm", ".pptm"), ".pptx") is None

    # 4. Calling create_word_document with rejected bomb .dotx safely falls back to default doc
    out_docx = tmp_path / "safe_fallback.docx"
    res = agent.create_word_document(
        str(out_docx),
        [{"type": "paragraph", "text": "Contenido seguro"}],
        template_path=str(bomb_dotx),
        save_backup=False,
    )
    assert Path(res["file_path"]).exists()


def test_orphaned_media_purged_on_clear_docx_body_and_articulo_clean(tmp_path):
    import zipfile
    from docx import Document
    from office_agent import OfficeAgent

    agent = OfficeAgent()
    img_path = _make_image(tmp_path / "secret.png", "PNG")

    # Create a docx containing a body image
    src_docx = tmp_path / "with_secret.docx"
    agent.create_word_document(
        str(src_docx),
        [{"type": "image", "image_path": str(img_path), "caption": "Confidencial"}],
        save_backup=False,
    )
    with zipfile.ZipFile(src_docx) as z:
        assert any("media/" in n for n in z.namelist())

    # Use src_docx as template for a new document without images -> old media must be purged
    dst_docx = tmp_path / "cleaned.docx"
    agent.create_word_document(
        str(dst_docx),
        [{"type": "paragraph", "text": "Documento nuevo sin imágenes."}],
        template_path=str(src_docx),
        save_backup=False,
    )
    with zipfile.ZipFile(dst_docx) as z:
        assert not [n for n in z.namelist() if "media/" in n]

    # Header image in Proyecto_Cobaem.dotx must NOT be purged
    cobaem_tpl = PROJECT_ROOT / "templates" / "word" / "Proyecto_Cobaem.dotx"
    if cobaem_tpl.exists():
        out_cobaem = tmp_path / "cobaem_out.docx"
        agent.create_word_document(
            str(out_cobaem),
            [{"type": "paragraph", "text": "Conserva logo en encabezado."}],
            template_path=str(cobaem_tpl),
            save_backup=False,
        )
        with zipfile.ZipFile(out_cobaem) as z:
            assert any("media/" in n for n in z.namelist())

    # Articulo de Opinion.dotx must have 0 media files & 0 rId7/rId8 rels
    articulo_tpl = PROJECT_ROOT / "templates" / "word" / "Articulo de Opinion.dotx"
    if articulo_tpl.exists():
        with zipfile.ZipFile(articulo_tpl) as z:
            assert not [n for n in z.namelist() if "media/" in n]
            rels = z.read("word/_rels/document.xml.rels").decode("utf-8")
            assert "rId7" not in rels and "rId8" not in rels
        out_art = tmp_path / "articulo_out.docx"
        agent.create_word_document(
            str(out_art),
            [{"type": "document_title", "text": "Opinión"}],
            template_path=str(articulo_tpl),
            save_backup=False,
        )
        assert Document(str(out_art)).paragraphs[0].text == "Opinión"


def test_word_defensive_llm_coercion_and_markdown_edge_cases(tmp_path):
    from docx import Document
    from docx.enum.text import WD_ALIGN_PARAGRAPH
    from office_agent import OfficeAgent

    agent = OfficeAgent()
    img_path = _make_image(tmp_path / "fig.png", "PNG")
    minimal_tpl = tmp_path / "no_table_grid.docx"
    d = Document()
    for st in list(d.styles):
        if st.name.lower() == "table grid":
            st.delete()
    d.save(str(minimal_tpl))

    out_docx = tmp_path / "coercion_md.docx"
    blocks = [
        None,
        123,
        "Bloque string envuelto",
        {"type": "heading", "level": "2.0", "text": "Nivel \x002\x07 limpio"},
        {"type": "paragraph", "alignment": "center", "text": "#tag no es título\n3 * 4 * 5 = 60\n**bold con `code` dentro**"},
        {"type": "paragraph", "text": "| Col |\n| --- |\n| a \\| b |"},
        {"type": "bullets", "text": "- Ítem A\n+ Ítem B"},
        {"type": "table", "rows": [("H1", "H2"), {"a": "V1", "b": None}, "Solo"]},
        {"type": "unknown_block", "text": "Respaldo de bloque desconocido"},
        {"type": "image", "image_path": str(img_path), "width": float("nan"), "caption": "Cap\x1f"},
    ]
    agent.create_word_document(
        str(out_docx),
        blocks,
        template_path=str(minimal_tpl),
        save_backup=False,
    )
    doc = Document(str(out_docx))
    texts = [p.text for p in doc.paragraphs if p.text.strip()]
    assert "Bloque string envuelto" in texts
    assert "Nivel 2 limpio" in texts
    assert "#tag no es título" in texts
    assert "3 * 4 * 5 = 60" in texts
    assert "Respaldo de bloque desconocido" in texts
    assert "Cap" in texts

    # Verify bold+code run inside **bold con `code` dentro**
    bold_code_p = next(p for p in doc.paragraphs if "bold con code dentro" in p.text)
    code_runs = [r for r in bold_code_p.runs if r.text == "code"]
    assert code_runs and code_runs[0].bold is True and code_runs[0].font.name == "Consolas"

    # Verify 3 * 4 * 5 has no italic runs
    math_p = next(p for p in doc.paragraphs if "3 * 4 * 5" in p.text)
    assert not any(r.italic for r in math_p.runs)

    # Verify center alignment mapped from string
    tag_p = next(p for p in doc.paragraphs if "#tag no es título" in p.text)
    assert tag_p.alignment == WD_ALIGN_PARAGRAPH.CENTER

    # Verify 1-col MD table + escaped \| AND normalized table with fallback XML borders
    assert len(doc.tables) == 2
    assert doc.tables[0].rows[1].cells[0].text == "a | b"
    assert doc.tables[1].rows[1].cells[1].text == ""
    assert "w:tblBorders" in doc.tables[1]._tbl.tblPr.xml


def test_pptx_positions_madison_sidebar_clamping_split_and_markdown(tmp_path):
    from pptx import Presentation
    from pptx.enum.shapes import MSO_SHAPE_TYPE
    from office_agent import OfficeAgent
    import office_worker

    agent = OfficeAgent()
    img_path = _make_image(tmp_path / "img.png", "PNG", size=(400, 300))

    # 1. image_position left / center (with & without body) / right + layout clamp + single-line split + markdown
    long_line = "Palabra " * 140  # > 650 chars single line without newlines
    slides = [
        None,
        {"layout": -5, "title": "Portada\x00", "subtitle": "Sub"},
        {"layout": 999, "title": "Left", "body": "+ Nivel 0\n  + Nivel 1\n**bold `fn()`** y 3 * 4 * 5", "image_path": str(img_path), "image_position": "left"},
        {"layout": 1, "title": "CenterBody", "body": "Texto arriba", "image_path": str(img_path), "image_position": "center"},
        {"layout": 1, "title": "CenterSolo", "body": "", "image_path": str(img_path), "image_position": "center"},
        {"layout": 1, "title": "LongPara", "body": long_line},
    ]
    out_pptx = tmp_path / "positions.pptx"
    agent.create_powerpoint(str(out_pptx), slides, theme="modern", save_backup=False)
    prs = Presentation(str(out_pptx))
    # 5 valid input slides, last slide split into >= 2 slides
    assert len(prs.slides) >= 6

    # Check Left image + body on right (no overlap)
    s_left = prs.slides[1]
    pic_left = next(sh for sh in s_left.shapes if sh.shape_type == MSO_SHAPE_TYPE.PICTURE)
    assert (pic_left.left + pic_left.width / 2) / prs.slide_width <= 0.40
    body_left_sh = next(sh for sh in s_left.shapes if sh.has_text_frame and "Nivel 0" in sh.text)
    assert pic_left.left + pic_left.width <= body_left_sh.left
    paras = body_left_sh.text_frame.paragraphs
    assert paras[1].level == 1
    assert any(r.font.name == "Consolas" and r.font.bold for r in paras[2].runs)

    # Check Center with body (image horizontally centered, no vertical overlap)
    s_cb = prs.slides[2]
    pic_cb = next(sh for sh in s_cb.shapes if sh.shape_type == MSO_SHAPE_TYPE.PICTURE)
    body_cb = next(sh for sh in s_cb.shapes if sh.has_text_frame and "Texto arriba" in sh.text)
    assert 0.40 <= (pic_cb.left + pic_cb.width / 2) / prs.slide_width <= 0.60
    assert body_cb.top + body_cb.height <= pic_cb.top

    # Check _inspect_pptx preserves theme="modern", positions, subtitle
    snap = office_worker.inspect_office_file(str(out_pptx))
    assert snap["theme"] == "modern"
    assert snap["slides"][0]["subtitle"] == "Sub"
    assert snap["slides"][1]["image_position"] == "left"
    assert snap["slides"][2]["image_position"] == "center"
    assert snap["slides"][3]["image_position"] == "center"

    # 2. Madison Azul.potx preserves sidebar margin (0.15*sw <= orig_left <= 0.30*sw)
    madison_tpl = PROJECT_ROOT / "templates" / "powerpoint" / "Madison Azul.potx"
    if madison_tpl.exists():
        out_madison = tmp_path / "madison_sidebar.pptx"
        agent.create_powerpoint(
            str(out_madison),
            [{"layout": 1, "title": "Madison", "body": "- Punto A\n- Punto B", "image_path": str(img_path), "image_position": "right"}],
            template_path=str(madison_tpl),
            save_backup=False,
        )
        m_prs = Presentation(str(out_madison))
        ms = m_prs.slides[0]
        m_pic = next(sh for sh in ms.shapes if sh.shape_type == MSO_SHAPE_TYPE.PICTURE)
        m_body = next(sh for sh in ms.shapes if sh.has_text_frame and "Punto A" in sh.text)
        assert m_body.left >= int(m_prs.slide_width * 0.15)
        assert m_body.left + m_body.width <= m_pic.left


def test_docx_pptx_extended_inspect_roundtrip_and_lru_cache(tmp_path, monkeypatch):
    from pptx import Presentation
    from pptx.util import Inches
    import office_worker
    from office_agent import MAX_TEMPLATE_CACHE_BYTES, OfficeAgent

    cache_dir = tmp_path / "cache"
    monkeypatch.setattr(office_worker, "CACHE_DIR", cache_dir)
    img_path = _make_image(tmp_path / "rt.png", "PNG", size=(200, 150))

    # 1. DOCX round-trip with document_title, document_subtitle, numbered_list, quote, code, inline MD, image width
    docx_path = tmp_path / "extended.docx"
    blocks = [
        {"kind": "document_title", "text": "Título Principal"},
        {"kind": "document_subtitle", "text": "Subtítulo Ejecutivo"},
        {"kind": "paragraph", "text": "Texto **negrita**, *cursiva* y `inline`."},
        {"kind": "numbered_list", "items": ["Paso uno", "Paso dos"]},
        {"kind": "quote", "text": "Cita memorable."},
        {"kind": "code", "text": "def kofu():\n    return 42"},
        {"kind": "image", "image_path": str(img_path), "width": 3.5, "caption": "Figura Ancho"},
    ]
    res = office_worker.process_request({"format": "docx", "output_path": str(docx_path), "payload": {"blocks": blocks}})
    assert res["ok"] is True

    snap = office_worker.inspect_office_file(str(docx_path))
    kinds = [b["kind"] for b in snap["blocks"]]
    assert kinds == ["document_title", "document_subtitle", "paragraph", "numbered_list", "quote", "code", "image"]
    assert "**negrita**" in snap["blocks"][2]["text"]
    assert "*cursiva*" in snap["blocks"][2]["text"]
    assert "`inline`" in snap["blocks"][2]["text"]
    assert snap["blocks"][3]["items"] == ["Paso uno", "Paso dos"]
    assert "Cita memorable." in snap["blocks"][4]["text"]
    assert "return 42" in snap["blocks"][5]["text"]
    assert abs(snap["blocks"][6]["width"] - 3.5) <= 0.1

    # 2. PPTX inspect recursively extracts Table and GroupShape text + auto_split=False in save_snapshot
    prs = Presentation()
    s0 = prs.slides.add_slide(prs.slide_layouts[1])
    s0.shapes.title.text = "Slide Grupos y Tablas"
    tbl = s0.shapes.add_table(2, 2, Inches(0.5), Inches(1.5), Inches(5.0), Inches(1.2)).table
    tbl.cell(0, 0).text = "Col1"
    tbl.cell(0, 1).text = "Col2"
    tbl.cell(1, 0).text = "Val1"
    tbl.cell(1, 1).text = "Val2"
    grp = s0.shapes.add_group_shape()
    tb = grp.shapes.add_textbox(Inches(0.5), Inches(3.2), Inches(4.0), Inches(0.8))
    tb.text_frame.text = "Texto dentro de grupo"
    grp_pptx = tmp_path / "group_tbl.pptx"
    prs.save(str(grp_pptx))

    snap_grp = office_worker.inspect_office_file(str(grp_pptx))
    body_0 = snap_grp["slides"][0]["body"]
    assert "Col1 | Col2" in body_0
    assert "Texto dentro de grupo" in body_0

    # save_snapshot with very long single-line body must NOT split slides (auto_split=False)
    snap_grp["slides"][0]["body"] = "Palabra " * 140
    out_nosplit = tmp_path / "nosplit.pptx"
    save_res = office_worker.process_request({"action": "save_snapshot", "output_path": str(out_nosplit), "snapshot": snap_grp})
    assert save_res["ok"] is True
    assert len(Presentation(str(out_nosplit)).slides) == 1

    # 3. _extract_preview_asset content hash naming & LRU pruning to 100 files
    for idx in range(110):
        blob = _make_image(tmp_path / f"lru_{idx}.png", "PNG", size=(10, 10), color=(idx, 50, 100)).read_bytes()
        office_worker._extract_preview_asset(blob, "image/png", ".png")
    preview_files = list((cache_dir / "preview_assets").iterdir())
    assert len(preview_files) == 100

    # 4. Template cache byte cap (24 MB)
    agent = OfficeAgent()
    assert MAX_TEMPLATE_CACHE_BYTES == 24 * 1024 * 1024
    for i in range(4):
        agent._template_cache[(f"k{i}", 1)] = b"x" * (10 * 1024 * 1024)
        agent._template_cache_bytes += 10 * 1024 * 1024
        agent._evict_template_cache_locked()
    assert agent._template_cache_bytes <= MAX_TEMPLATE_CACHE_BYTES


def test_r5_all_catalog_packages_and_templates_valid(tmp_path):
    import json
    import struct
    import zipfile
    import zlib
    from docx import Document
    from pptx import Presentation
    from office_agent import OfficeAgent

    catalog_path = PROJECT_ROOT / "templates" / "packages" / "templates_catalog.kbin"
    raw_kbin = catalog_path.read_bytes()
    assert len(raw_kbin) >= 14
    assert raw_kbin[:4] == b"KBIN"
    assert raw_kbin[4] == 1
    assert raw_kbin[5] == 2
    uncompressed_len, expected_crc = struct.unpack("<II", raw_kbin[6:14])
    payload = zlib.decompress(raw_kbin[14:])
    assert len(payload) == uncompressed_len
    assert (zlib.crc32(payload) & 0xFFFFFFFF) == expected_crc
    catalog = json.loads(payload.decode("utf-8"))
    assert len(catalog) == 11
    agent = OfficeAgent()

    total = 0
    for pkg in catalog:
        zpath = PROJECT_ROOT / "templates" / "packages" / pkg["filename"]
        assert zpath.is_file()
        assert round(zpath.stat().st_size / 1024.0, 1) == pkg["size_kb"]
        with zipfile.ZipFile(zpath) as zf:
            for item in pkg["items"]:
                total += 1
                entry = item["zip_entry"]
                assert entry in zf.namelist()
                raw = zf.read(entry)
                assert round(len(raw) / 1024.0, 1) == item["size_kb"]
                if total % 11 == 1:  # Spot-check generation on one template from each package
                    tpl_file = tmp_path / Path(entry).name
                    tpl_file.write_bytes(raw)
                    if item["type"] == "word":
                        out = tmp_path / f"{tpl_file.stem}.docx"
                        agent.create_word_document(
                            str(out),
                            [{"type": "document_title", "text": "T"}, {"type": "table", "rows": [["A"], ["B"]]}],
                            template_path=str(tpl_file),
                            save_backup=False,
                        )
                        doc = Document(str(out))
                        assert any(s.name.lower() == "table grid" for s in doc.styles)
                    else:
                        out = tmp_path / f"{tpl_file.stem}.pptx"
                        agent.create_powerpoint(
                            str(out),
                            [{"layout": 0, "title": "Cover", "subtitle": "Sub"}, {"layout": 1, "title": "Body", "body": "- 1"}],
                            template_path=str(tpl_file),
                            save_backup=False,
                        )
                        prs = Presentation(str(out))
                        assert any(sh.name.startswith("KofuMaster_") for sh in prs.slide_masters[0].shapes)
    assert total == 66


