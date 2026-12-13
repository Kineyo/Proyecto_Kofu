# -*- coding: utf-8 -*-
"""
Milestone 2 verification suite: OllamaEngine, HybridReasoningEngine, AIAssistant,
OfficeAgent, FileProcessor, ZIP bomb caps, and catalog.py invariants.
"""
import builtins
import io
import json
import sys
import threading
import zipfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import MagicMock, patch

import pytest

PROJECT_ROOT = Path(__file__).resolve().parent.parent
BACKEND_SRC = PROJECT_ROOT / "backend" / "src"
if str(BACKEND_SRC) not in sys.path:
    sys.path.insert(0, str(BACKEND_SRC))


# ---------------------------------------------------------------------------
# BE-BUG-03: cancel_event aborts before office_agent writes to disk & in generate_json
# ---------------------------------------------------------------------------


def test_assistant_cancel_event_aborts_before_disk_write(tmp_path):
    from assistant import AIAssistant
    from ollama_client import GenerationCancelledError

    assistant = AIAssistant(use_ollama=True)
    out_docx = tmp_path / "should_not_exist.docx"
    out_pptx = tmp_path / "should_not_exist.pptx"

    # 1. Pre-cancelled event aborts create_document before office_agent.create_word_document
    pre_cancel = threading.Event()
    pre_cancel.set()
    with patch.object(assistant.office_agent, "create_word_document") as mock_word:
        with pytest.raises(GenerationCancelledError):
            assistant.create_document("Tema", output_path=str(out_docx), cancel_event=pre_cancel)
    mock_word.assert_not_called()
    assert not out_docx.exists()

    # 2. Mid-flight cancellation during _plan_presentation_slides aborts before create_powerpoint
    mid_cancel = threading.Event()

    def trigger_cancel(*args, **kwargs):
        mid_cancel.set()
        return "## Sección\nContenido"

    with (
        patch.object(assistant, "research_topic", side_effect=trigger_cancel),
        patch.object(assistant.office_agent, "create_powerpoint") as mock_ppt,
    ):
        with pytest.raises(GenerationCancelledError):
            assistant.create_presentation("Tema", output_path=str(out_pptx), cancel_event=mid_cancel)
    mock_ppt.assert_not_called()
    assert not out_pptx.exists()


def test_ollama_generate_json_stops_on_cancel_event():
    from ollama_client import GenerationCancelledError, OllamaEngine

    engine = OllamaEngine(base_url="http://127.0.0.1:11434")
    cancel_ev = threading.Event()
    cancel_ev.set()

    with patch.object(engine, "_fetch_available_models", return_value=["qwen2.5:7b"]):
        with pytest.raises(GenerationCancelledError):
            engine.generate_json("Dame JSON", cancel_event=cancel_ev)

    # Also stops mid-retry when cancel_event is set during first _generate
    mid_ev = threading.Event()

    def fake_gen(*args, **kwargs):
        mid_ev.set()
        return "{not-valid-json"

    with (
        patch.object(engine, "_fetch_available_models", return_value=["qwen2.5:7b"]),
        patch.object(engine, "_generate", side_effect=fake_gen),
    ):
        with pytest.raises(GenerationCancelledError):
            engine.generate_json("Dame JSON", max_retries=2, cancel_event=mid_ev)


# ---------------------------------------------------------------------------
# BE-BUG-06 / BE-BUG-07: OfficeAgent PowerPoint compatibility, subtitle fallback & _save_backup
# ---------------------------------------------------------------------------


def test_office_agent_pptx_content_type_keys_and_subtitle_fallback(tmp_path):
    from pptx import Presentation
    from pptx.enum.shapes import PP_PLACEHOLDER
    from office_agent import OfficeAgent

    # Build template where layout 0 has BODY placeholder instead of SUBTITLE
    tpl_path = tmp_path / "no_subtitle_ph.pptx"
    prs_tpl = Presentation()
    prs_tpl.slide_layouts[0].placeholders[1]._element.nvSpPr.nvPr.ph.type = PP_PLACEHOLDER.BODY
    prs_tpl.save(str(tpl_path))

    agent = OfficeAgent()
    out_pptx = tmp_path / "compat_out.pptx"
    slides = [
        {"type": "title", "title": "Portada Compat", "subtitle": "Subtítulo Fallback"},
        {"type": "content", "title": "Puntos", "content": "- Uno\n- **Dos**", "notes": "Nota clave"},
        {"title": "Con Bullets", "bullets": ["Alpha", "Beta"]},
    ]
    res = agent.create_powerpoint(str(out_pptx), slides, template_path=str(tpl_path), save_backup=False)
    assert Path(res["file_path"]).exists()

    prs = Presentation(res["file_path"])
    assert len(prs.slides) == 3
    s0 = " ".join(sh.text for sh in prs.slides[0].shapes if sh.has_text_frame)
    s1 = " ".join(sh.text for sh in prs.slides[1].shapes if sh.has_text_frame)
    s2 = " ".join(sh.text for sh in prs.slides[2].shapes if sh.has_text_frame)

    assert "Portada Compat" in s0
    assert "Subtítulo Fallback" in s0
    assert "Puntos" in s1 and "Uno" in s1 and "Dos" in s1
    assert prs.slides[1].notes_slide.notes_text_frame.text == "Nota clave"
    assert "Alpha" in s2 and "Beta" in s2


def test_office_agent_save_backup_inside_archivos_dir_no_same_file_error():
    from office_agent import _save_backup
    from paths import ARCHIVOS_DIR

    ARCHIVOS_DIR.mkdir(parents=True, exist_ok=True)
    target = ARCHIVOS_DIR / "kofu_m2_same_file_test.docx"
    target.write_bytes(b"dummy")
    try:
        resolved = _save_backup(str(target))
        assert Path(resolved) == target.resolve()
    finally:
        target.unlink(missing_ok=True)


def test_office_agent_word_markdown_rich_blocks(tmp_path):
    from docx import Document
    from office_agent import OfficeAgent

    agent = OfficeAgent()
    out_docx = tmp_path / "rich.docx"
    content = [
        {"type": "document_title", "text": "Título Principal"},
        {"type": "document_subtitle", "text": "Subtítulo"},
        {
            "type": "paragraph",
            "text": (
                "```python\nprint('kofu')\n```\n\n"
                "> Cita destacada\n\n"
                "1. Primer paso\n"
                "2. Segundo paso\n\n"
                "Texto ***mixto*** y `inline`."
            ),
        },
        {"type": "table", "data": [["ColA", "ColB"], ["1", "2"]]},
    ]
    agent.create_word_document(str(out_docx), content, save_backup=False)
    doc = Document(str(out_docx))
    full_text = "\n".join(p.text for p in doc.paragraphs)
    assert "print('kofu')" in full_text
    assert "Cita destacada" in full_text
    assert "Primer paso" in full_text
    assert "mixto" in full_text
    assert len(doc.tables) == 1
    assert doc.tables[0].cell(1, 1).text.strip() == "2"


# ---------------------------------------------------------------------------
# BE-BUG-08: Case-insensitive .DOCX/.PPTX & num_ctx upgrade on large source
# ---------------------------------------------------------------------------


def test_assistant_uppercase_extension_and_large_source_num_ctx(tmp_path):
    from assistant import AIAssistant

    assistant = AIAssistant(use_ollama=True)
    captured_ctx = []

    def fake_razonar(prompt, options=None, **kwargs):
        captured_ctx.append((options or {}).get("num_ctx"))
        return "## Sección\nContenido generado.", "qwen2.5:7b"

    large_source = "Dato relevante. " * 200  # > 1000 chars
    out_doc = tmp_path / "Report.DOCX"
    out_ppt = tmp_path / "Deck.PPTX"

    with (
        patch.object(assistant.reasoning_engine.ollama_engine, "razonar", side_effect=fake_razonar),
        patch.object(assistant.reasoning_engine.ollama_engine, "generate_json", side_effect=RuntimeError("skip outline")),
        patch("assistant.OUTPUT_DIR", tmp_path),
        patch.object(assistant.office_agent, "create_word_document", side_effect=lambda p, *a, **k: {"file_path": p, "backup_path": None}) as m_doc,
        patch.object(assistant.office_agent, "create_powerpoint", side_effect=lambda p, *a, **k: {"file_path": p, "backup_path": None}) as m_ppt,
    ):
        res_doc = assistant.create_document(
            "Informe",
            filename="Report.DOCX",
            source_content=large_source,
            options={"num_ctx": 4096},
        )
        res_ppt = assistant.create_presentation(
            "Deck",
            filename="Deck.PPTX",
            source_content=large_source,
            options={"num_ctx": 4096},
        )

    assert Path(res_doc["file_path"]).name == "Report.DOCX"
    assert Path(res_ppt["file_path"]).name == "Deck.PPTX"
    assert m_doc.called and m_ppt.called
    assert any(ctx is not None and ctx >= 8192 for ctx in captured_ctx)


# ---------------------------------------------------------------------------
# BE-BUG-09: External fallback provider isolation, Optional[str], and context
# ---------------------------------------------------------------------------


def test_external_fallback_isolation_and_context_forwarding(tmp_path, monkeypatch):
    import reasoning
    from reasoning import HybridReasoningEngine, query_external_llm_fallback

    monkeypatch.setenv("OPENAI_API_KEY", "sk-env-secret")
    monkeypatch.setenv("GEMINI_API_KEY", "AIza-env-gemini")

    called_urls = []

    def fake_post(url, headers=None, json=None, timeout=None):
        called_urls.append((url, headers))
        if "generativelanguage.googleapis.com" in url:
            return SimpleNamespace(status_code=500, json=lambda: {})
        return SimpleNamespace(
            status_code=200,
            json=lambda: {"choices": [{"message": {"content": "OpenAI response"}}]},
        )

    # Explicit Gemini key fails -> MUST return None, MUST NOT fall through to OPENAI_API_KEY
    with patch("reasoning.requests.post", side_effect=fake_post):
        out = query_external_llm_fallback("Hola", api_key="AIza-explicit-fail")
    assert out is None
    assert len(called_urls) == 1
    assert "generativelanguage.googleapis.com" in called_urls[0][0]

    # No explicit key & no OPENAI_API_KEY -> uses GEMINI_API_KEY env var
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    called_urls.clear()

    def fake_gemini_ok(url, headers=None, json=None, timeout=None):
        called_urls.append(url)
        return SimpleNamespace(
            status_code=200,
            json=lambda: {"candidates": [{"content": {"parts": [{"text": "Gemini OK"}]}}]},
        )

    with patch("reasoning.requests.post", side_effect=fake_gemini_ok):
        res_gem = query_external_llm_fallback("Hola", api_key=None)
    assert isinstance(res_gem, str) and res_gem == "Gemini OK"
    assert "generativelanguage.googleapis.com" in called_urls[0]

    # _respuesta_con_ollama passes previous context to external fallback
    engine = HybridReasoningEngine(use_ollama=False)
    engine.context_file = tmp_path / "ctx_ext.txt"
    engine.context_file.write_text("U: previo | A: respuesta previa", encoding="utf-8")

    captured_prompts = []

    def spy_fallback(prompt, **kwargs):
        captured_prompts.append(prompt)
        return "Nube con contexto"

    with patch("reasoning.query_external_llm_fallback", side_effect=spy_fallback):
        resp, model_used = engine._respuesta_con_ollama("Nueva pregunta", allow_external=True)

    assert resp == "Nube con contexto"
    assert model_used == "gemini-2.0-flash"
    assert "respuesta previa" in captured_prompts[0]
    assert "Nueva pregunta" in captured_prompts[0]


# ---------------------------------------------------------------------------
# BE-BUG-10 / BE-PERF-03: FileProcessor extractors, .xls error, fitz->pypdf, RapidOCR singleton
# ---------------------------------------------------------------------------


def test_file_processor_office_extractors_and_fallbacks(tmp_path, monkeypatch):
    from docx import Document
    import openpyxl
    from pptx import Presentation
    from file_processor import FileExtractionError, FileProcessor

    fp = FileProcessor()

    # Real DOCX
    docx_p = tmp_path / "sample.docx"
    d = Document()
    d.add_paragraph("Párrafo Word Kofu")
    d.save(str(docx_p))
    res_docx = fp.process_local_file(str(docx_p))
    assert res_docx["success"] is True and "Párrafo Word Kofu" in res_docx["text_content"]

    # Real PPTX
    pptx_p = tmp_path / "sample.pptx"
    p = Presentation()
    s = p.slides.add_slide(p.slide_layouts[1])
    s.shapes.title.text = "Slide Kofu"
    p.save(str(pptx_p))
    res_pptx = fp.process_local_file(str(pptx_p))
    assert res_pptx["success"] is True and "Slide Kofu" in res_pptx["text_content"]

    # Real XLSX (uses read_only=True and closes workbook)
    xlsx_p = tmp_path / "sample.xlsx"
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.append(["Producto", "Total"])
    ws.append(["Kofu", 42])
    wb.save(str(xlsx_p))
    wb.close()

    orig_load_wb = openpyxl.load_workbook
    seen_kwargs = {}

    def spy_load_wb(*args, **kwargs):
        seen_kwargs.update(kwargs)
        return orig_load_wb(*args, **kwargs)

    with patch("openpyxl.load_workbook", side_effect=spy_load_wb):
        res_xlsx = fp.process_local_file(str(xlsx_p))
    assert res_xlsx["success"] is True
    assert seen_kwargs.get("read_only") is True
    assert "Kofu | 42" in res_xlsx["text_content"]

    # .xls clean Spanish error when pandas missing
    xls_p = tmp_path / "legacy.xls"
    xls_p.write_bytes(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1" + b"\x00" * 32)
    orig_import = builtins.__import__

    def no_pandas_import(name, *args, **kwargs):
        if name == "pandas":
            raise ImportError("No module named 'pandas'")
        return orig_import(name, *args, **kwargs)

    with patch.object(builtins, "__import__", side_effect=no_pandas_import):
        with pytest.raises(FileExtractionError) as exc_info:
            fp.extract_text_from_excel(str(xls_p))
    assert ".xls" in str(exc_info.value) and "xlsx" in str(exc_info.value).lower()

    # PDF: fitz failure falls back to pypdf
    pdf_p = tmp_path / "test.pdf"
    pdf_p.write_bytes(b"%PDF-1.4\n")
    fake_fitz = SimpleNamespace(open=MagicMock(side_effect=RuntimeError("fitz broken")))
    fake_page = SimpleNamespace(extract_text=lambda: "Texto rescatado por pypdf")
    fake_pypdf = SimpleNamespace(PdfReader=lambda _p: SimpleNamespace(pages=[fake_page]))

    def fake_pdf_import(name, *args, **kwargs):
        if name == "fitz":
            return fake_fitz
        if name == "pypdf":
            return fake_pypdf
        return orig_import(name, *args, **kwargs)

    with patch.object(builtins, "__import__", side_effect=fake_pdf_import):
        pdf_text = fp.extract_text_from_pdf(str(pdf_p))
    assert "Texto rescatado por pypdf" in pdf_text

    # RapidOCR singleton reuse
    FileProcessor._rapidocr_instance = None
    inst_calls = []

    class FakeRapidOCR:
        def __init__(self):
            inst_calls.append(1)

        def __call__(self, img):
            return [([[0, 0]], "OCR_TEXT", 0.99)], None

    fake_rapid_mod = SimpleNamespace(RapidOCR=FakeRapidOCR)

    def fake_ocr_import(name, *args, **kwargs):
        if name == "rapidocr_onnxruntime":
            return fake_rapid_mod
        return orig_import(name, *args, **kwargs)

    with patch.object(builtins, "__import__", side_effect=fake_ocr_import):
        assert fp._ocr_image_bytes(b"img1") == "OCR_TEXT"
        assert fp._ocr_image_bytes(b"img2") == "OCR_TEXT"
    assert len(inst_calls) == 1
    FileProcessor._rapidocr_instance = None


# ---------------------------------------------------------------------------
# BE-BUG-11: OllamaEngine error JSON, UTF-8 NDJSON, :latest preference, None options, generate_json
# ---------------------------------------------------------------------------


def test_ollama_engine_error_detail_utf8_latest_and_json_retries():
    from pydantic import BaseModel
    from ollama_client import OllamaEngine

    engine = OllamaEngine(base_url="http://127.0.0.1:11434")

    # resolve_model("qwen2.5") prefers qwen2.5:latest over arbitrary tag qwen2.5:0.5b
    with patch.object(engine, "_fetch_available_models", return_value=["qwen2.5:0.5b", "qwen2.5:latest"]):
        assert engine.resolve_model("qwen2.5") == "qwen2.5:latest"

    # Non-streaming HTTP 404 extracts JSON error detail
    err_resp = SimpleNamespace(status_code=404, json=lambda: {"error": "model 'foo' not found"})
    with (
        patch.object(engine, "_fetch_available_models", return_value=["qwen2.5:7b"]),
        patch("ollama_client.requests.post", return_value=err_resp),
    ):
        with pytest.raises(RuntimeError, match="model 'foo' not found"):
            engine.razonar("Hola", options={"temperature": None, "num_predict": None})

    # Streaming iter_lines(decode_unicode=False) decodes UTF-8 bytes cleanly
    class Utf8StreamResp:
        status_code = 200

        def __enter__(self):
            return self

        def __exit__(self, *args):
            pass

        def iter_lines(self, decode_unicode=False):
            assert decode_unicode is False
            yield json.dumps({"response": "España €100", "done": False}, ensure_ascii=False).encode("utf-8")
            yield json.dumps({"response": " OK", "done": True}).encode("utf-8")

    chunks = []
    with (
        patch.object(engine, "_fetch_available_models", return_value=["qwen2.5:7b"]),
        patch("ollama_client.requests.post", return_value=Utf8StreamResp()),
    ):
        text, _ = engine.razonar("Hola", stream=True, stream_cb=chunks.append)
    assert text == "España €100 OK"
    assert chunks == ["España €100", " OK"]

    # generate_json strips ```json fence and retries invalid JSON
    class OutSchema(BaseModel):
        title: str

    responses = iter(["not json", '```json\n{"title": "Válido"}\n```'])
    with (
        patch.object(engine, "_fetch_available_models", return_value=["qwen2.5:7b"]),
        patch.object(engine, "_generate", side_effect=lambda *a, **k: next(responses)),
    ):
        parsed, model = engine.generate_json("Dame título", schema_model=OutSchema, max_retries=1)
    assert parsed.title == "Válido"
    assert model == "qwen2.5:7b"


# ---------------------------------------------------------------------------
# BE-BUG-12 / BE-ARCH-02: Concurrent rolling context atomicity & shutdown
# ---------------------------------------------------------------------------


def test_hybrid_reasoning_concurrent_context_atomicity(tmp_path):
    from reasoning import HybridReasoningEngine

    engine = HybridReasoningEngine(use_ollama=False)
    engine.context_file = tmp_path / "ctx_concurrent.txt"

    def save_item(i):
        engine._guardar_contexto_async(f"P{i}", f"R{i}")

    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(save_item, range(4)))

    engine.shutdown(wait=True)
    disk_text = engine.context_file.read_text(encoding="utf-8")
    for i in range(4):
        assert f"P{i}" in disk_text
        assert f"R{i}" in disk_text


# ---------------------------------------------------------------------------
# BE-PERF-04 / BE-SEC-02: Template ZIP caching & ZIP bomb rejection
# ---------------------------------------------------------------------------


def test_office_agent_template_cache_and_zip_bomb_rejection(tmp_path):
    from assistant import AIAssistant
    from office_agent import OfficeAgent

    templates_word = list((PROJECT_ROOT / "templates" / "word").glob("*.dotx"))
    assert templates_word
    tpl_path = str(templates_word[0])

    agent = OfficeAgent()
    b1 = agent._convert_office_template(tpl_path, ".dotx", ".docx")
    assert b1 is not None and b1.getvalue().startswith(b"PK\x03\x04")

    # Second call uses in-memory cache (does not re-open ZipFile)
    with patch("office_agent.zipfile.ZipFile") as mock_zf:
        b2 = agent._convert_office_template(tpl_path, ".dotx", ".docx")
    mock_zf.assert_not_called()
    assert b2 is not None and b2 is not b1 and b2.getvalue() == b1.getvalue()

    # ZIP bomb rejected by actual decompressed byte cap even if small cap monkeypatched
    bomb_tpl = tmp_path / "bomb.dotx"
    with zipfile.ZipFile(bomb_tpl, "w", zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("word/document.xml", "A" * 200_000)

    with patch("office_agent.MAX_TEMPLATE_DECOMPRESSED_BYTES", 1024):
        assert agent._convert_office_template(str(bomb_tpl), ".dotx", ".docx") is None

    # AIAssistant._resolve_template_path rejects ZIP member > 1000 entries
    pkg_dir = tmp_path / "pkgs"
    pkg_dir.mkdir()
    huge_entries_zip = pkg_dir / "huge.zip"
    with zipfile.ZipFile(huge_entries_zip, "w") as zf:
        for idx in range(1002):
            zf.writestr(f"tpl_{idx}.dotx", b"x")

    asst = AIAssistant(use_ollama=False)
    with patch("assistant.PACKAGES_DIR", pkg_dir):
        assert asst._resolve_template_path("word", "tpl_0.dotx", [".dotx"]) is None


# ---------------------------------------------------------------------------
# BE-ARCH-01: catalog.py parity invariants
# ---------------------------------------------------------------------------


def test_catalog_structure_tabs_resources_and_workflows():
    import catalog

    by_id = {m["id"]: m for m in catalog.MODEL_CATALOG}
    assert by_id["gemma3:4b"]["tab"] == "reasoning"
    assert by_id["gemma3:12b"]["tab"] == "reasoning"

    res_by_id = {r["id"]: r for r in catalog.HUB_RESOURCES}
    assert res_by_id["hf-shebxyd-profile"]["tab"] == "shebxyd"
    assert all(r["selectable"] is False for r in catalog.HUB_RESOURCES)

    wf_ids = {w["id"] for w in catalog.HUB_WORKFLOWS}
    assert {"wf-tech-arch", "wf-pitch-exec", "wf-code-audit", "wf-apa7-synthesis", "wf-business-plan", "wf-startup-deck"}.issubset(wf_ids)
    for wf in catalog.HUB_WORKFLOWS:
        assert wf["doc_type"] in {"", "word", "powerpoint"}
        assert wf["model"] in by_id
