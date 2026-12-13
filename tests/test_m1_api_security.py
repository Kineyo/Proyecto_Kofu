# -*- coding: utf-8 -*-
"""
Milestone 1 verification suite: API routes, schemas, config .env loading,
SSE office streaming & bounded executor, upload safety, and local-origin CSRF.
"""
import io
import json
import os
import shutil
import subprocess
import sys
import threading
import time
import zipfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest.mock import patch

import pytest

PROJECT_ROOT = Path(__file__).resolve().parent.parent
BACKEND_SRC = PROJECT_ROOT / "backend" / "src"
if str(BACKEND_SRC) not in sys.path:
    sys.path.insert(0, str(BACKEND_SRC))


def _parse_sse_frames(raw_text: str):
    events = []
    comments = []
    for block in raw_text.split("\n\n"):
        for line in block.splitlines():
            if line.startswith(":"):
                comments.append(line)
            elif line.startswith("data:"):
                payload = line[5:].strip()
                if payload:
                    events.append(json.loads(payload))
    return events, comments


@pytest.fixture
def client():
    from fastapi.testclient import TestClient
    from api import app

    return TestClient(app)


# ---------------------------------------------------------------------------
# BE-BUG-01: .env loading, empty-string fallback, and variable aliases
# ---------------------------------------------------------------------------


def test_config_env_loading_empty_vars_and_aliases(tmp_path, monkeypatch):
    import config

    monkeypatch.setenv("KOFU_TEST_EMPTY", "   ")
    monkeypatch.setenv("KOFU_TEST_VAL", "custom_model")
    assert config._env_nonempty("KOFU_TEST_EMPTY", default="fallback") == "fallback"
    assert config._env_nonempty("KOFU_TEST_EMPTY", "KOFU_TEST_VAL", default="fallback") == "custom_model"
    assert config._normalize_ollama_url("http://0.0.0.0:11434/") == "http://127.0.0.1:11434"

    # Isolated copy of config.py in tmp_path/backend/src/ with tmp_path/.env while CWD is backend/src
    fake_src = tmp_path / "backend" / "src"
    fake_src.mkdir(parents=True)
    shutil.copy2(BACKEND_SRC / "config.py", fake_src / "config.py")
    (tmp_path / ".env").write_text(
        "OLLAMA_BASE_URL=http://0.0.0.0:11435\n"
        "OLLAMA_MODEL_PRIMARY=\n"
        "OLLAMA_MODEL=qwen3:8b\n"
        "OLLAMA_MODEL_FALLBACK=\n",
        encoding="utf-8",
    )

    clean_env = {
        k: v
        for k, v in os.environ.items()
        if k not in {
            "OLLAMA_HOST",
            "OLLAMA_BASE_URL",
            "OLLAMA_MODEL_PRIMARY",
            "OLLAMA_MODEL",
            "OLLAMA_MODEL_FALLBACK",
            "OLLAMA_KEEP_ALIVE",
        }
    }
    proc = subprocess.run(
        [
            sys.executable,
            "-c",
            "import json, config; print(json.dumps({'url': config.DEFAULT_OLLAMA_URL, 'models': config.DEFAULT_OLLAMA_MODELS[:2]}))",
        ],
        cwd=str(fake_src),
        env=clean_env,
        capture_output=True,
        text=True,
        check=True,
    )
    loaded = json.loads(proc.stdout.strip())
    assert loaded["url"] == "http://127.0.0.1:11435"
    assert loaded["models"] == ["qwen3:8b", "qwen2.5:3b"]


# ---------------------------------------------------------------------------
# BE-BUG-02: /files/digest forwards modo and handles 404/422
# ---------------------------------------------------------------------------


def test_files_digest_forwards_modo_and_error_branches(client):
    import routes
    from paths import ARCHIVOS_DIR

    ARCHIVOS_DIR.mkdir(parents=True, exist_ok=True)
    sample = ARCHIVOS_DIR / "kofu_m1_digest_test.txt"
    sample.write_text("Documento de prueba para digest.", encoding="utf-8")
    try:
        with patch.object(
            routes.assistant,
            "digest_file",
            return_value={"success": True, "digestion": "OK"},
        ) as mock_digest:
            res = client.post(
                "/files/digest",
                json={
                    "file_path": str(sample),
                    "modo": "online",
                    "api_key": "sk-test",
                    "model": "qwen2.5:7b",
                    "instrucciones": "Resume",
                },
            )
            assert res.status_code == 200
            assert mock_digest.call_count == 1
            assert mock_digest.call_args.kwargs.get("modo") == "online"
            assert mock_digest.call_args.kwargs.get("api_key") == "sk-test"

        with patch.object(
            routes.assistant,
            "digest_file",
            return_value={"success": False, "error": "Archivo corrupto"},
        ):
            res_422 = client.post("/files/digest", json={"file_path": str(sample)})
            assert res_422.status_code == 422

        missing = ARCHIVOS_DIR / "no_existe_kofu_m1.txt"
        res_404 = client.post("/files/digest", json={"file_path": str(missing)})
        assert res_404.status_code == 404
    finally:
        sample.unlink(missing_ok=True)


# ---------------------------------------------------------------------------
# BE-BUG-03 / BE-PERF-01 / BE-PERF-06: Office SSE streams & bounded executor
# ---------------------------------------------------------------------------


@pytest.mark.parametrize(
    "endpoint,method_name,out_ext",
    [
        ("/office/word/stream", "create_document", ".docx"),
        ("/office/powerpoint/stream", "create_presentation", ".pptx"),
    ],
)
def test_office_stream_progress_done_keepalive_and_errors(client, tmp_path, endpoint, method_name, out_ext):
    import routes
    from ollama_client import NoModelAvailableError

    # 1. Normal progress + keepalive + done
    fake_file = tmp_path / f"gen{out_ext}"
    fake_file.write_bytes(b"PK\x03\x04dummy")

    def fake_create(*args, progress_cb=None, cancel_event=None, **kwargs):
        assert cancel_event is not None and not cancel_event.is_set()
        if progress_cb:
            progress_cb("init", 10, "Iniciando...")
        time.sleep(0.6)  # triggers >= 1 ': keepalive' comment (0.5s wait timeout)
        if progress_cb:
            progress_cb("done", 100, "Listo")
        return {"file_path": str(fake_file), "filename": fake_file.name, "backup_path": None}

    with patch.object(routes.assistant, method_name, side_effect=fake_create):
        res = client.post(endpoint, json={"topic": "Informe Técnico"})
    assert res.status_code == 200
    assert res.headers["content-type"].startswith("text/event-stream")
    events, comments = _parse_sse_frames(res.text)
    assert ": keepalive" in comments
    assert any(e.get("type") == "progress" and e.get("percent") == 10 for e in events)
    assert events[-1]["type"] == "done"
    assert events[-1]["result"]["download_url"] == f"/files/download/{fake_file.name}"

    # 2. NoModelAvailableError -> SSE error code 418
    with patch.object(routes.assistant, method_name, side_effect=NoModelAvailableError()):
        res_418 = client.post(endpoint, json={"topic": "Informe Técnico"})
    events_418, _ = _parse_sse_frames(res_418.text)
    assert events_418[-1]["type"] == "error"
    assert events_418[-1]["code"] == 418

    # 3. Generic RuntimeError -> SSE error code 500
    with patch.object(routes.assistant, method_name, side_effect=RuntimeError("boom")):
        res_500 = client.post(endpoint, json={"topic": "Informe Técnico"})
    events_500, _ = _parse_sse_frames(res_500.text)
    assert events_500[-1]["type"] == "error"
    assert events_500[-1]["code"] == 500
    assert "boom" in events_500[-1]["detail"]


def test_office_stream_disconnect_sets_cancel_event(client):
    import routes
    from starlette.requests import Request

    seen_cancel = threading.Event()
    observed = {}

    def slow_create(*args, progress_cb=None, cancel_event=None, **kwargs):
        observed["cancel_event"] = cancel_event
        assert cancel_event.wait(timeout=2.0), "cancel_event was not set on disconnect"
        seen_cancel.set()
        return {"file_path": "/tmp/never.docx", "filename": "never.docx"}

    async def fake_is_disconnected(self):
        return True

    with (
        patch.object(Request, "is_disconnected", new=fake_is_disconnected),
        patch.object(routes.assistant, "create_document", side_effect=slow_create),
    ):
        res = client.post("/office/word/stream", json={"topic": "Cancelar"})
    assert res.status_code == 200
    assert seen_cancel.wait(timeout=2.0)
    assert observed["cancel_event"].is_set()


def test_stream_executor_reused_and_bounded(client):
    import routes

    executor = routes._get_stream_executor()
    assert executor._max_workers == 8

    worker_threads = set()
    ollama = routes.assistant.reasoning_engine.ollama_engine

    def fake_razonar(*args, **kwargs):
        worker_threads.add(threading.current_thread().name)
        return "ok", "qwen2.5:7b"

    with (
        patch.object(ollama, "resolve_model", return_value="qwen2.5:7b"),
        patch.object(ollama, "razonar", side_effect=fake_razonar),
    ):
        for _ in range(4):
            r = client.post("/chat/stream", json={"message": "hola", "modo": "local", "direct": True})
            assert r.status_code == 200

    assert worker_threads
    assert all(name.startswith("kofu-stream") for name in worker_threads)


# ---------------------------------------------------------------------------
# BE-BUG-04: Office input validation & schema bounds
# ---------------------------------------------------------------------------


@pytest.mark.parametrize(
    "endpoint",
    [
        "/office/word",
        "/office/word/stream",
        "/office/word/download",
        "/office/powerpoint",
        "/office/powerpoint/stream",
        "/office/powerpoint/download",
    ],
)
@pytest.mark.parametrize(
    "payload",
    [
        {"topic": ""},
        {"topic": "   \t\n  "},
        {"topic": "Tema válido", "source_content": "a" * 500_001},
    ],
)
def test_office_endpoints_reject_invalid_topic_and_oversized_source(client, endpoint, payload):
    res = client.post(endpoint, json=payload)
    assert res.status_code == 400


@pytest.mark.parametrize(
    "bad_field",
    [
        {"temperature": -0.1},
        {"temperature": 2.1},
        {"top_p": 1.5},
        {"top_k": 0},
        {"repeat_penalty": 0.4},
        {"repeat_penalty": 3.5},
        {"num_ctx": 128},
        {"num_predict": 0},
    ],
)
def test_schema_numeric_bounds_return_422(client, bad_field):
    res = client.post("/chat", json={"message": "hola", **bad_field})
    assert res.status_code == 422


def test_extract_options_strips_or_omits_blank_system_prompt():
    import routes
    from schemas import ChatRequest

    req_blank = ChatRequest(message="hola", system_prompt="   \n  ", temperature=0.5)
    opts_blank = routes._extract_options(req_blank)
    assert opts_blank == {"temperature": 0.5}

    req_spaced = ChatRequest(message="hola", system_prompt="  Sé conciso.  ")
    opts_spaced = routes._extract_options(req_spaced)
    assert opts_spaced == {"system_prompt": "Sé conciso."}


# ---------------------------------------------------------------------------
# BE-BUG-05: /system/shutdown invokes handler safely without killing pytest
# ---------------------------------------------------------------------------


def test_system_shutdown_uses_registered_hook_without_killing_pytest(client):
    import routes

    called = threading.Event()
    try:
        # 1. No handler registered -> returns JSON safely
        routes.set_shutdown_handler(None)
        res_none = client.post("/system/shutdown")
        assert res_none.status_code == 200
        assert res_none.json() == {"status": "shutting_down", "message": "Servidor Kofu detenido."}

        # 2. Registered handler is invoked asynchronously
        routes.set_shutdown_handler(lambda: called.set())
        res_hook = client.post("/system/shutdown")
        assert res_hook.status_code == 200
        assert res_hook.json()["status"] == "shutting_down"
        assert called.wait(timeout=2.0)
    finally:
        routes.set_shutdown_handler(None)


# ---------------------------------------------------------------------------
# BE-PERF-02 / BE-SEC-03: /files/upload concurrency & 413 / 422 error branches
# ---------------------------------------------------------------------------


def test_files_upload_concurrent_collisions_and_error_branches(client, monkeypatch):
    import routes
    from paths import ARCHIVOS_DIR

    stored_paths = []
    try:
        # 1. Concurrent identical filenames produce distinct stored files
        def do_upload(_idx):
            payload = io.BytesIO(b"Archivo concurrente de prueba.")
            return client.post(
                "/files/upload",
                files={"file": ("kofu_m1_dup.txt", payload, "text/plain")},
            )

        with ThreadPoolExecutor(max_workers=4) as pool:
            responses = list(pool.map(do_upload, range(4)))

        for r in responses:
            assert r.status_code == 200
            stored_paths.append(Path(r.json()["stored_path"]))
        assert len({str(p) for p in stored_paths}) == 4
        assert all(p.exists() for p in stored_paths)

        # 2. Oversized file -> HTTP 413 and file removed
        monkeypatch.setattr(routes, "MAX_UPLOAD_BYTES", 64)
        before_files = set(ARCHIVOS_DIR.iterdir()) if ARCHIVOS_DIR.exists() else set()
        res_413 = client.post(
            "/files/upload",
            files={"file": ("kofu_m1_big.txt", io.BytesIO(b"A" * 200), "text/plain")},
        )
        assert res_413.status_code == 413
        after_files = set(ARCHIVOS_DIR.iterdir()) if ARCHIVOS_DIR.exists() else set()
        assert after_files == before_files

        # 3. Spoofed magic number -> HTTP 422 and file removed
        res_422 = client.post(
            "/files/upload",
            files={"file": ("kofu_m1_spoof.png", io.BytesIO(b"NOT_A_PNG"), "image/png")},
        )
        assert res_422.status_code == 422
        after_422 = set(ARCHIVOS_DIR.iterdir()) if ARCHIVOS_DIR.exists() else set()
        assert after_422 == before_files
    finally:
        for p in stored_paths:
            p.unlink(missing_ok=True)


# ---------------------------------------------------------------------------
# BE-SEC-01: LocalOriginCSRFMiddleware
# ---------------------------------------------------------------------------


def test_local_origin_csrf_middleware(client):
    # Cross-origin Origin -> 403 on mutating routes
    for path in ("/system/shutdown", "/files/upload", "/chat"):
        res_evil = client.post(path, headers={"Origin": "https://evil.example"})
        assert res_evil.status_code == 403

        res_cross = client.post(path, headers={"Sec-Fetch-Site": "cross-site"})
        assert res_cross.status_code == 403

    # Allowed local origins (should pass CSRF and reach endpoint validation/logic)
    for local_origin in ("http://127.0.0.1:8000", "http://localhost:5173"):
        res_ok = client.post(
            "/text/correct",
            json={"text": "Hola   mundo"},
            headers={"Origin": local_origin},
        )
        assert res_ok.status_code == 200

    # Omitted Origin allowed (e.g., PyWebView / TestClient)
    res_no_origin = client.post("/text/correct", json={"text": "Hola"})
    assert res_no_origin.status_code == 200

    # Raw ASGI duplicate Origin headers (local + external) must be rejected with HTTP 403
    import anyio
    from api import app

    async def _call_asgi_duplicate_origin():
        sent = []
        scope = {
            "type": "http",
            "asgi": {"version": "3.0"},
            "http_version": "1.1",
            "method": "POST",
            "scheme": "http",
            "path": "/system/shutdown",
            "raw_path": b"/system/shutdown",
            "query_string": b"",
            "headers": [
                (b"origin", b"http://127.0.0.1:8000"),
                (b"origin", b"https://evil.example"),
            ],
        }

        async def receive():
            return {"type": "http.request", "body": b"", "more_body": False}

        async def send(message):
            sent.append(message)

        await app(scope, receive, send)
        return sent

    asgi_messages = anyio.run(_call_asgi_duplicate_origin)
    start_msg = next(m for m in asgi_messages if m["type"] == "http.response.start")
    assert start_msg["status"] == 403


@pytest.mark.parametrize(
    "endpoint,payload",
    [
        ("/office/word", {"topic": "Informe", "template": "tpl\x00evil.dotx"}),
        ("/office/word", {"topic": "Informe", "output_path": "/tmp/a\x00b.docx"}),
        ("/office/powerpoint", {"topic": "Deck", "template": "tpl\x00evil.potx"}),
        ("/office/powerpoint", {"topic": "Deck", "output_path": "/tmp/a\x00b.pptx"}),
        ("/files/digest", {"file_path": "/tmp/a\x00b.txt"}),
    ],
)
def test_null_byte_paths_and_templates_return_400(client, endpoint, payload):
    res = client.post(endpoint, json=payload)
    assert res.status_code == 400


# ---------------------------------------------------------------------------
# Additional Untested Endpoints: /, /ollama/models, /chat, /research,
# /text/correct, /office/word/download, /office/powerpoint/download
# ---------------------------------------------------------------------------


def test_remaining_endpoints_happy_paths(client, tmp_path):
    import routes

    # GET / redirects to /web/index.html
    res_root = client.get("/", follow_redirects=False)
    assert res_root.status_code in (302, 307)
    assert res_root.headers.get("location") == "/web/index.html"

    # GET /ollama/models calls force=True
    ollama = routes.assistant.reasoning_engine.ollama_engine
    with patch.object(ollama, "listar_modelos", return_value=["qwen2.5:7b"]) as mock_list:
        res_models = client.get("/ollama/models")
    assert res_models.status_code == 200
    assert res_models.json() == {"models": ["qwen2.5:7b"]}
    mock_list.assert_called_once_with(force=True)

    # POST /chat (direct=True & direct=False) + /research + /text/correct
    with patch.object(routes.assistant, "direct_reason", return_value=("Directo OK", ["p1"])) as mock_dir:
        res_chat = client.post(
            "/chat",
            json={"message": "Hola", "direct": True, "temperature": 0.3, "system_prompt": "  Custom  "},
        )
    assert res_chat.status_code == 200
    assert res_chat.json()["response"] == "Directo OK"
    assert mock_dir.call_args.kwargs["options"] == {"temperature": 0.3, "system_prompt": "Custom"}

    with patch.object(routes.assistant, "research_topic", return_value="Resumen OK"):
        res_res = client.post("/research", json={"topic": "Arquitectura"})
    assert res_res.status_code == 200
    assert res_res.json() == {"summary": "Resumen OK"}
    assert client.post("/research", json={"topic": ""}).status_code == 400

    res_corr = client.post("/text/correct", json={"text": "Hola\x00   mundo  "})
    assert res_corr.status_code == 200
    assert res_corr.json()["sanitizado"] == "Hola mundo"
    assert res_corr.json()["corregido"] == "Hola mundo"

    # POST /office/word/download & /office/powerpoint/download
    fake_docx = tmp_path / "dl.docx"
    with zipfile.ZipFile(fake_docx, "w") as zf:
        zf.writestr("word/document.xml", "<w:document/>")

    with patch.object(
        routes.assistant,
        "create_document",
        return_value={"file_path": str(fake_docx), "backup_path": "/tmp/bak.docx"},
    ):
        r_wd = client.post("/office/word/download", json={"topic": "Informe"})
    assert r_wd.status_code == 200
    assert r_wd.headers.get("x-backup-saved") == "true"
    assert r_wd.content.startswith(b"PK\x03\x04")

    fake_pptx = tmp_path / "dl.pptx"
    with zipfile.ZipFile(fake_pptx, "w") as zf:
        zf.writestr("ppt/presentation.xml", "<p:presentation/>")

    with patch.object(
        routes.assistant,
        "create_presentation",
        return_value={"file_path": str(fake_pptx), "backup_path": None},
    ):
        r_pd = client.post("/office/powerpoint/download", json={"topic": "Deck"})
    assert r_pd.status_code == 200
    assert r_pd.headers.get("x-backup-saved") == "false"
    assert r_pd.content.startswith(b"PK\x03\x04")
