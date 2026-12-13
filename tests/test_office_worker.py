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
    assert "Edición Desktop" in slides[0]["body"]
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


def test_fastapi_excel_inspect_save_patch_and_asset_endpoints(tmp_path, monkeypatch):
    import base64
    from fastapi.testclient import TestClient
    import api
    import paths
    import routes

    fake_out = tmp_path / "output"
    fake_cache = tmp_path / "cache"
    fake_arch = tmp_path / "archivos"
    fake_out.mkdir()
    fake_cache.mkdir()
    fake_arch.mkdir()
    monkeypatch.setattr(paths, "OUTPUT_DIR", fake_out)
    monkeypatch.setattr(paths, "CACHE_DIR", fake_cache)
    monkeypatch.setattr(paths, "ARCHIVOS_DIR", fake_arch)
    monkeypatch.setattr(routes, "OUTPUT_DIR", fake_out)
    monkeypatch.setattr(routes, "CACHE_DIR", fake_cache)
    monkeypatch.setattr(routes, "ARCHIVOS_DIR", fake_arch)

    client = TestClient(api.app)

    # 1. Create Excel via /office/excel
    res_xlsx = client.post(
        "/office/excel",
        json={
            "filename": "finanzas_test.xlsx",
            "title": "Finanzas",
            "sheets": [
                {
                    "id": "sheet_0",
                    "name": "Ingresos",
                    "headers": ["Concepto", "Monto"],
                    "rows": [["Licencias", 1200], ["Total", "=SUM(B2:B2)"]],
                }
            ],
        },
    )
    assert res_xlsx.status_code == 200
    data_xlsx = res_xlsx.json()
    assert data_xlsx["ok"] is True
    assert data_xlsx["filename"] == "finanzas_test.xlsx"
    assert (fake_out / "finanzas_test.xlsx").is_file()

    # 2. Inspect Excel
    res_inspect = client.post("/office/inspect", json={"path": "finanzas_test.xlsx"})
    assert res_inspect.status_code == 200
    snap = res_inspect.json()
    assert snap["format"] == "xlsx"
    assert snap["sheets"][0]["name"] == "Ingresos"

    # 3. Patch only sheet_0 via /office/patch
    res_patch = client.post(
        "/office/patch",
        json={
            "path": "finanzas_test.xlsx",
            "target_id": "sheet_0",
            "patch": {"name": "Ingresos Q4"},
        },
    )
    assert res_patch.status_code == 200
    assert res_patch.json()["snapshot"]["sheets"][0]["name"] == "Ingresos Q4"

    # 4. Upload & fetch preview asset + reject traversal
    png_bytes = _make_image(tmp_path / "logo_src.png", size=(20, 20)).read_bytes()
    png_b64 = base64.b64encode(png_bytes).decode("ascii")
    res_up = client.post(
        "/office/upload-asset",
        json={"filename": "logo.png", "data_base64": png_b64},
    )
    assert res_up.status_code == 200
    up_json = res_up.json()
    assert up_json["ok"] is True
    res_get = client.get(up_json["preview_url"])
    assert res_get.status_code == 200
    assert len(res_get.content) > 0

    assert client.post("/office/excel", json={"output_path": "/etc/evil.xlsx", "sheets": [{"name": "X"}]}).status_code == 400
    assert client.post("/office/inspect", json={"path": "../../etc/passwd"}).status_code == 403
    assert client.get("/office/preview-asset/..%2f..%2fetc%2fpasswd").status_code in (400, 404)

