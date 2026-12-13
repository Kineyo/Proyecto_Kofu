# -*- coding: utf-8 -*-
"""
Suite de auditoría y verificación para Proyecto Kofu v1.5.
Cubre: contención de rutas (Path Traversal), configuración CORS,
OllamaEngine.resolve_model, propagación de NoModelAvailableError (HTTP 418),
OfficeAgent con plantillas reales (.dotx/.potx) y renderizado Markdown/OOXML,
FileProcessor (magic numbers, OOXML interno y codificación) y endpoints FastAPI.
"""
import io
import os
import sys
import zipfile
from pathlib import Path
from unittest.mock import MagicMock, patch

import pytest

PROJECT_ROOT = Path(__file__).resolve().parent.parent
BACKEND_SRC = PROJECT_ROOT / "backend" / "src"
if str(BACKEND_SRC) not in sys.path:
    sys.path.insert(0, str(BACKEND_SRC))


# ---------------------------------------------------------------------------
# 1. OllamaEngine.resolve_model & NoModelAvailableError
# ---------------------------------------------------------------------------

def test_ollama_resolve_model_exact_and_priority():
    from ollama_client import NoModelAvailableError, OllamaEngine

    engine = OllamaEngine(base_url="http://127.0.0.1:11434")
    with patch.object(
        engine,
        "_fetch_available_models",
        return_value=["llama3.2:latest", "qwen2.5:3b", "qwen2.5:7b", "custom:v1"],
    ):
        # Coincidencia exacta
        assert engine.resolve_model("qwen2.5:3b") == "qwen2.5:3b"
        # Insensible a mayúsculas
        assert engine.resolve_model("QWEN2.5:7B") == "qwen2.5:7b"
        # Coincidencia por nombre base
        assert engine.resolve_model("llama3.2") == "llama3.2:latest"
        # Prioridad por defecto (qwen2.5:7b está primero en DEFAULT_OLLAMA_MODELS)
        assert engine.resolve_model(None) == "qwen2.5:7b"

    with patch.object(engine, "_fetch_available_models", return_value=[]):
        with pytest.raises(NoModelAvailableError):
            engine.resolve_model("qwen2.5:7b")


def test_ollama_fetch_models_clears_cache_on_failure():
    from ollama_client import OllamaEngine

    engine = OllamaEngine(base_url="http://127.0.0.1:11434")
    engine._cached_models = ["qwen2.5:7b"]
    engine._last_model_check = 9999999999.0

    with patch("ollama_client.requests.get", side_effect=OSError("connection refused")):
        models = engine.listar_modelos(force=True)
        assert models == []
        assert engine._cached_models == []


# ---------------------------------------------------------------------------
# 2. FileProcessor: Magic Numbers, OOXML entries & encoding
# ---------------------------------------------------------------------------

def test_file_processor_magic_numbers_and_ooxml(tmp_path):
    from file_processor import FileProcessor

    fp = FileProcessor()

    # GIF válido vs falso
    gif_ok = tmp_path / "ok.gif"
    gif_ok.write_bytes(b"GIF89a\x01\x00\x01\x00")
    assert fp.verify_magic_number(str(gif_ok), ".gif") is True

    gif_bad = tmp_path / "bad.gif"
    gif_bad.write_bytes(b"NOT_A_GIF")
    assert fp.verify_magic_number(str(gif_bad), ".gif") is False

    # WEBP válido vs RIFF no-WEBP
    webp_ok = tmp_path / "ok.webp"
    webp_ok.write_bytes(b"RIFF\x00\x00\x00\x00WEBP")
    assert fp.verify_magic_number(str(webp_ok), ".webp") is True

    webp_bad = tmp_path / "bad.webp"
    webp_bad.write_bytes(b"RIFF\x00\x00\x00\x00WAVE")
    assert fp.verify_magic_number(str(webp_bad), ".webp") is False

    # ZIP genérico renombrado a .docx debe fallar si falta word/document.xml
    fake_docx = tmp_path / "fake.docx"
    with zipfile.ZipFile(fake_docx, "w") as zf:
        zf.writestr("hello.txt", "not a docx")
    assert fp.verify_magic_number(str(fake_docx), ".docx") is False

    res = fp.process_local_file(str(fake_docx))
    assert res["success"] is False

    # DOCX válido mínimo con word/document.xml
    real_docx = tmp_path / "real.docx"
    with zipfile.ZipFile(real_docx, "w") as zf:
        zf.writestr("word/document.xml", "<w:document/>")
    assert fp.verify_magic_number(str(real_docx), ".docx") is True


def test_file_processor_encodings(tmp_path):
    from file_processor import FileProcessor

    fp = FileProcessor()

    utf8_file = tmp_path / "utf8.txt"
    utf8_file.write_bytes("Resumen técnico: ñ, á, €".encode("utf-8"))
    res_utf8 = fp.process_local_file(str(utf8_file))
    assert res_utf8["success"] is True
    assert "Resumen técnico: ñ, á, €" in res_utf8["text_content"]

    cp1252_file = tmp_path / "cp1252.txt"
    cp1252_file.write_bytes("Informe económico — €100".encode("cp1252"))
    res_cp = fp.process_local_file(str(cp1252_file))
    assert res_cp["success"] is True
    assert "Informe económico" in res_cp["text_content"]

    latin1_file = tmp_path / "latin1.txt"
    latin1_file.write_bytes("Sección 1: Año 2026".encode("latin-1"))
    res_lat = fp.process_local_file(str(latin1_file))
    assert res_lat["success"] is True
    assert "Sección 1: Año 2026" in res_lat["text_content"]


# ---------------------------------------------------------------------------
# 3. OfficeAgent: Plantillas reales (.dotx/.potx), limpieza y Markdown/OOXML
# ---------------------------------------------------------------------------

def test_office_agent_word_with_real_dotx_template(tmp_path):
    from docx import Document
    from office_agent import OfficeAgent

    templates_word = list((PROJECT_ROOT / "templates" / "word").glob("*.dotx"))
    assert templates_word, "Se esperaba al menos una plantilla .dotx en templates/word/"
    template_path = str(templates_word[0])

    agent = OfficeAgent()
    out_docx = tmp_path / "out_audit.docx"
    content = [
        {"type": "document_title", "text": "Auditoría Kofu"},
        {"type": "heading", "level": 1, "text": "1. Resumen"},
        {
            "type": "paragraph",
            "text": (
                "Texto con **negrita**, *cursiva* y `código`.\n\n"
                "- Punto uno\n"
                "- Punto dos\n\n"
                "| Métrica | Valor |\n"
                "| --- | --- |\n"
                "| Cobertura | 100% |\n"
                "| Estado | OK |\n"
            ),
        },
    ]

    res = agent.create_word_document(
        output_path=str(out_docx),
        content_data=content,
        template_path=template_path,
        save_backup=False,
    )
    assert Path(res["file_path"]).exists()

    doc = Document(res["file_path"])
    all_text = "\n".join(p.text for p in doc.paragraphs)
    assert "Auditoría Kofu" in all_text
    assert "Punto uno" in all_text
    assert len(doc.tables) >= 1
    assert doc.tables[0].cell(0, 0).text.strip() == "Métrica"
    assert doc.tables[0].cell(1, 1).text.strip() == "100%"
    assert doc.tables[0].cell(2, 1).text.strip() == "OK"


def test_office_agent_pptx_with_real_potx_template(tmp_path):
    from pptx import Presentation
    from office_agent import OfficeAgent

    templates_ppt = list((PROJECT_ROOT / "templates" / "powerpoint").glob("*.potx"))
    assert templates_ppt, "Se esperaba al menos una plantilla .potx en templates/powerpoint/"
    template_path = str(templates_ppt[0])

    agent = OfficeAgent()
    out_pptx = tmp_path / "out_audit.pptx"
    slides = [
        {"type": "title", "title": "Presentación Kofu", "subtitle": "Versión 1.5"},
        {"type": "content", "title": "Agenda", "content": "- Seguridad\n- Rendimiento\n- UX"},
    ]

    res = agent.create_powerpoint(
        output_path=str(out_pptx),
        slides_data=slides,
        template_path=template_path,
        save_backup=False,
    )
    assert Path(res["file_path"]).exists()

    prs = Presentation(res["file_path"])
    # Debe contener únicamente las diapositivas generadas (sin diapositivas de muestra de la plantilla)
    assert len(prs.slides) == 2
    slide_texts = [" ".join(sh.text for sh in s.shapes if sh.has_text_frame) for s in prs.slides]
    assert "Presentación Kofu" in slide_texts[0]
    assert "Versión 1.5" in slide_texts[0]
    assert "Agenda" in slide_texts[1]
    assert "Seguridad" in slide_texts[1]
    assert "Rendimiento" in slide_texts[1]
    assert "UX" in slide_texts[1]


# ---------------------------------------------------------------------------
# 4. FastAPI TestClient: CORS, Path Traversal, 418 y Endpoints
# ---------------------------------------------------------------------------

@pytest.fixture
def client():
    from fastapi.testclient import TestClient
    from api import app

    return TestClient(app)


def test_cors_allows_localhost_and_blocks_external(client):
    res_local = client.options(
        "/health",
        headers={"Origin": "http://127.0.0.1:8000", "Access-Control-Request-Method": "GET"},
    )
    assert res_local.headers.get("access-control-allow-origin") == "http://127.0.0.1:8000"

    res_ext = client.options(
        "/health",
        headers={"Origin": "https://evil.example.com", "Access-Control-Request-Method": "GET"},
    )
    assert "access-control-allow-origin" not in res_ext.headers


def test_health_templates_and_office_tips(client):
    res_health = client.get("/health")
    assert res_health.status_code == 200
    data = res_health.json()
    assert data["status"] == "ok"
    assert "modos_disponibles" in data

    res_tpl = client.get("/templates")
    assert res_tpl.status_code == 200
    tpl_data = res_tpl.json()
    assert "powerpoint" in tpl_data and "word" in tpl_data
    assert len(tpl_data["word"]) > 0
    assert len(tpl_data["powerpoint"]) > 0

    res_tips = client.post("/office/tips", json={"software": "word"})
    assert res_tips.status_code == 200
    assert isinstance(res_tips.json().get("tips"), list)
    assert len(res_tips.json()["tips"]) > 0


def test_path_traversal_containment(client):
    # /files/download con path traversal
    res_dl = client.get("/files/download/..%2F..%2Fetc%2Fpasswd")
    assert res_dl.status_code in (400, 403, 404)

    # /files/digest fuera de ARCHIVOS_DIR / OUTPUT_DIR
    res_digest = client.post("/files/digest", json={"file_path": "/etc/passwd"})
    assert res_digest.status_code == 403

    # /templates/packages/download con traversal
    res_pkg = client.get("/templates/packages/download/..%2F..%2F.env")
    assert res_pkg.status_code in (400, 403, 404)

    # /office/word con output_path fuera de OUTPUT_DIR
    res_word = client.post(
        "/office/word",
        json={"topic": "Test", "output_path": "/tmp/evil_outside.docx"},
    )
    assert res_word.status_code == 400

    # /office/powerpoint con template traversal
    res_ppt = client.post(
        "/office/powerpoint",
        json={"topic": "Test", "template": "../../secret.potx"},
    )
    assert res_ppt.status_code == 400


def test_files_upload_and_download(client):
    from paths import ARCHIVOS_DIR, OUTPUT_DIR

    # Subida de archivo .txt válido
    payload = io.BytesIO(b"Contenido de prueba para auditoria Kofu.")
    res_up = client.post(
        "/files/upload",
        files={"file": ("audit_upload_test.txt", payload, "text/plain")},
    )
    assert res_up.status_code == 200
    up_data = res_up.json()
    assert up_data["success"] is True
    assert "Contenido de prueba" in up_data["text_content"]
    stored = Path(up_data["stored_path"])
    assert stored.resolve().is_relative_to(ARCHIVOS_DIR.resolve())
    stored.unlink(missing_ok=True)

    # Descarga segura desde OUTPUT_DIR
    OUTPUT_DIR.mkdir(parents=True, exist_ok=True)
    dl_file = OUTPUT_DIR / "kofu_audit_dl_test.txt"
    dl_file.write_text("ok-download", encoding="utf-8")
    try:
        res_dl = client.get("/files/download/kofu_audit_dl_test.txt")
        assert res_dl.status_code == 200
        assert res_dl.text == "ok-download"
    finally:
        dl_file.unlink(missing_ok=True)


def test_no_model_available_returns_418(client):
    import routes
    from ollama_client import NoModelAvailableError

    with patch.object(routes.assistant, "process_request", side_effect=NoModelAvailableError()):
        res = client.post("/chat", json={"message": "Hola Kofu", "modo": "local"})
        assert res.status_code == 418

    with patch.object(routes.assistant, "research_topic", side_effect=NoModelAvailableError()):
        res = client.post("/research", json={"topic": "IA local", "modo": "local"})
        assert res.status_code == 418

    with patch.object(routes.assistant, "create_document", side_effect=NoModelAvailableError()):
        res = client.post("/office/word", json={"topic": "Informe", "modo": "local"})
        assert res.status_code == 418

    with patch.object(routes.assistant, "create_presentation", side_effect=NoModelAvailableError()):
        res = client.post("/office/powerpoint", json={"topic": "Deck", "modo": "local"})
        assert res.status_code == 418


def test_files_digest_contained_and_418(client):
    import routes
    from ollama_client import NoModelAvailableError
    from paths import ARCHIVOS_DIR

    ARCHIVOS_DIR.mkdir(parents=True, exist_ok=True)
    sample = ARCHIVOS_DIR / "kofu_digest_test.txt"
    sample.write_text("Datos de prueba para digest.", encoding="utf-8")
    try:
        with patch.object(
            routes.assistant,
            "digest_file",
            return_value={"success": True, "summary": "Resumen OK"},
        ):
            res_ok = client.post("/files/digest", json={"file_path": str(sample)})
            assert res_ok.status_code == 200
            assert res_ok.json()["success"] is True

        with patch.object(routes.assistant, "digest_file", side_effect=NoModelAvailableError()):
            res_418 = client.post("/files/digest", json={"file_path": str(sample)})
            assert res_418.status_code == 418
    finally:
        sample.unlink(missing_ok=True)


def test_generate_json_uses_pydantic_schema_format():
    from pydantic import BaseModel
    from ollama_client import OllamaEngine

    class DummyOutline(BaseModel):
        title: str

    client = OllamaEngine()
    captured_format = {}

    def fake_generate(*args, **kwargs):
        captured_format["value"] = kwargs.get("format")
        return '{"title": "OK"}'

    with patch.object(client, "resolve_model", return_value="dummy-model"), patch.object(
        client, "_generate", side_effect=fake_generate
    ):
        result, model = client.generate_json("Genera", schema_model=DummyOutline)
        assert model == "dummy-model"
        assert result.title == "OK"
        assert captured_format["value"] == DummyOutline.model_json_schema()

