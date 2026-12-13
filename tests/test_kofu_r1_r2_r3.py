# -*- coding: utf-8 -*-
"""
Automated acceptance and regression suite for Proyecto Kofu R1, R2, and R3.
Covers:
  - R1: Expanded Model Catalog & Hub (/models/catalog, tag normalization, frontend wiring)
  - R2: Complete removal of the offline simulator fallback in backend, frontend, and staging
  - R3: SSE streaming (/chat/stream), session pooling & keep_alive, deterministic context
        with TTL expiration, O(1) ZIP template index, parallel monotonic progress,
        route caching, and selective ASGI GZip compression.
"""
import gzip
import json
import os
import re
import sys
import threading
import time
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


def _parse_sse_events(raw_text: str):
    events = []
    for block in raw_text.split("\n\n"):
        for line in block.splitlines():
            if line.startswith("data:"):
                payload = line[5:].strip()
                if payload:
                    events.append(json.loads(payload))
    return events


@pytest.fixture
def client():
    from fastapi.testclient import TestClient
    from api import app

    return TestClient(app)


# ---------------------------------------------------------------------------
# R1 — Model Catalog & Hub Expansion
# ---------------------------------------------------------------------------


def test_models_catalog_endpoint_structure_and_expansion(client):
    import config

    assert config.DEFAULT_OLLAMA_MODELS[0] == "qwen2.5:7b"
    assert config.DEFAULT_OLLAMA_MODELS[1] == "qwen2.5:3b"
    assert len(config.DEFAULT_OLLAMA_MODELS) > 17

    res = client.get("/models/catalog")
    assert res.status_code == 200
    data = res.json()

    for key in (
        "version",
        "total_models",
        "total_hub_entries",
        "tabs",
        "models",
        "hub_resources",
        "workflows",
        "installed_models",
    ):
        assert key in data, f"Missing key in /models/catalog: {key}"

    assert data["total_models"] > 17
    assert len(data["models"]) == data["total_models"]
    assert data["total_hub_entries"] >= data["total_models"]
    assert len(data["tabs"]) >= 4
    assert len(data["hub_resources"]) > 0
    assert len(data["workflows"]) > 0

    required_model_fields = {
        "id",
        "name",
        "family",
        "tab",
        "badge",
        "size_label",
        "context_window",
        "recommended_for",
        "command",
        "url",
        "description",
        "selectable",
        "featured",
        "installed",
    }
    for entry in data["models"]:
        assert required_model_fields.issubset(entry.keys())
        assert isinstance(entry["installed"], bool)
        assert isinstance(entry["selectable"], bool)


def test_models_catalog_installed_case_insensitive_latest_normalization(client):
    import routes

    ollama = routes.assistant.reasoning_engine.ollama_engine
    assert ollama is not None

    with patch.object(
        ollama,
        "listar_modelos",
        return_value=["QWEN3.5:4B", "mistral", "Phi4-Mini:latest"],
    ):
        res = client.get("/models/catalog")

    assert res.status_code == 200
    data = res.json()
    by_id = {m["id"].lower(): m for m in data["models"]}

    assert by_id["qwen3.5:4b"]["installed"] is True
    assert by_id["mistral:latest"]["installed"] is True
    assert by_id["phi4-mini:latest"]["installed"] is True
    assert by_id["deepseek-r1:7b"]["installed"] is False


def test_ollama_resolve_every_selectable_catalog_model():
    import catalog
    from ollama_client import OllamaEngine

    engine = OllamaEngine(base_url="http://127.0.0.1:11434")
    selectable = [m for m in catalog.MODEL_CATALOG if m.get("selectable")]
    assert len(selectable) > 17

    for entry in selectable:
        model_id = entry["id"]
        with patch.object(engine, "_fetch_available_models", return_value=[model_id]):
            assert engine.resolve_model(model_id) == model_id


def test_frontend_r1_no_cdn_and_hub_contracts():
    web_dir = PROJECT_ROOT / "web"
    assert not (web_dir / "tailwind.config.js").exists()

    index_html = (web_dir / "index.html").read_text(encoding="utf-8")
    styles_css = (web_dir / "styles.css").read_text(encoding="utf-8")
    app_js = (web_dir / "app.js").read_text(encoding="utf-8")

    for content in (index_html, styles_css, app_js):
        assert "cdn.tailwindcss.com" not in content
        assert "fonts.googleapis.com" not in content

    for required_id in (
        'id="model-select"',
        'id="modelsModal"',
        'id="models-hub-search"',
        'id="modelsCountBadge"',
    ):
        assert required_id in index_html

    for expected_family in ("qwen3", "gemma3", "deepseek-r1", "phi4-mini", "LiquidAI"):
        assert expected_family in index_html or expected_family in app_js

    assert "populateModelDropdown" in app_js
    assert "/models/catalog" in app_js
    assert "Instalado" in app_js
    assert "template_count" in app_js
    assert "modelsModal" in app_js


# ---------------------------------------------------------------------------
# R2 — Complete Removal of Offline Simulator
# ---------------------------------------------------------------------------


def test_hybrid_reasoning_engine_raises_no_model_instead_of_simulator(tmp_path):
    from ollama_client import NoModelAvailableError
    from reasoning import HybridReasoningEngine

    engine_disabled = HybridReasoningEngine(use_ollama=False)
    engine_disabled.context_file = tmp_path / "ctx1.txt"
    with pytest.raises(NoModelAvailableError):
        engine_disabled.reason("Hola Kofu", allow_external=False)

    engine_local = HybridReasoningEngine(use_ollama=True)
    engine_local.context_file = tmp_path / "ctx2.txt"
    with patch.object(engine_local.ollama_engine, "razonar", side_effect=RuntimeError("Ollama down")):
        with pytest.raises(RuntimeError):
            engine_local.reason("Explica arquitectura", allow_external=False)

    with (
        patch.object(engine_local.ollama_engine, "razonar", side_effect=NoModelAvailableError()),
        patch("reasoning.query_external_llm_fallback", return_value=None),
    ):
        with pytest.raises(NoModelAvailableError):
            engine_local.reason("Hola", allow_external=True)


def test_health_probes_ollama_once_and_reports_availability(client):
    import routes

    ollama = routes.assistant.reasoning_engine.ollama_engine
    assert ollama is not None

    with patch.object(ollama, "listar_modelos", return_value=["qwen3.5:4b"]) as mock_list:
        res_ok = client.get("/health")
        assert res_ok.status_code == 200
        body_ok = res_ok.json()
        assert body_ok["ollama_available"] is True
        assert body_ok["ollama_modelos_instalados"] == ["qwen3.5:4b"]
        assert mock_list.call_count == 1

    with patch.object(ollama, "listar_modelos", return_value=[]) as mock_empty:
        res_down = client.get("/health")
        assert res_down.status_code == 200
        body_down = res_down.json()
        assert body_down["ollama_available"] is False
        assert body_down["ollama_modelos_instalados"] == []
        assert mock_empty.call_count == 1


def test_r2_repository_wide_no_simulator_occurrences():
    sim_phrase = r"\s+".join(["simulador", "offline"])
    stream_fn = "".join(["stream", "Offline", "Simulator"])
    opt_val = "".join(["value=", '"', "simulator", '"'])
    forbidden = re.compile(f"{sim_phrase}|{stream_fn}|{opt_val}", re.IGNORECASE)
    scan_dirs = ("backend", "web", "kofu-redesign", "stitch_kofu_design_system", "tests")
    text_exts = {".py", ".html", ".htm", ".js", ".css", ".json", ".md", ".txt"}
    hits = []

    for rel_dir in scan_dirs:
        root = PROJECT_ROOT / rel_dir
        if not root.exists():
            continue
        for path in root.rglob("*"):
            if not path.is_file() or "__pycache__" in path.parts:
                continue
            if path.suffix.lower() not in text_exts:
                continue
            content = path.read_text(encoding="utf-8", errors="replace")
            for idx, line in enumerate(content.splitlines(), start=1):
                if forbidden.search(line):
                    hits.append(f"{path.relative_to(PROJECT_ROOT)}:{idx}: {line.strip()}")

    assert hits == [], f"Unexpected simulator references found: {hits}"


def test_frontend_r2_engine_options_migration_and_three_way_health():
    index_html = (PROJECT_ROOT / "web" / "index.html").read_text(encoding="utf-8")
    app_js = (PROJECT_ROOT / "web" / "app.js").read_text(encoding="utf-8")

    engine_block = re.search(r'<select[^>]*id="engine-select"[^>]*>([\s\S]*?)</select>', index_html)
    assert engine_block is not None
    options_html = engine_block.group(1)
    assert 'value="kofu"' in options_html
    assert 'value="ollama"' in options_html
    assert ("sim" + "ulator") not in options_html.lower()

    assert ("sim" + "ulator") not in app_js.lower()
    assert "VALID_ENGINES" in app_js
    assert 'VALID_ENGINES.has(state.params.engine)' in app_js
    assert "checkLocalEngineHealth" in app_js
    assert "warning" in app_js and "offline" in app_js and "online" in app_js


# ---------------------------------------------------------------------------
# R3 — Connection Refinement, Streaming & Latency Optimizations
# ---------------------------------------------------------------------------


def test_chat_stream_sse_events_and_errors(client, tmp_path):
    import routes
    from ollama_client import NoModelAvailableError

    # 1. Unsafe / empty input -> HTTP 400
    res_bad = client.post("/chat/stream", json={"message": "", "modo": "local"})
    assert res_bad.status_code == 400

    # 2. Pre-stream NoModelAvailableError -> HTTP 418
    ollama = routes.assistant.reasoning_engine.ollama_engine
    assert ollama is not None
    with patch.object(ollama, "resolve_model", side_effect=NoModelAvailableError()):
        res_418 = client.post("/chat/stream", json={"message": "Hola Kofu", "modo": "local"})
        assert res_418.status_code == 418

    # 3. Normal SSE stream with exact chunk/done events & deterministic context update
    routes.assistant.reasoning_engine.context_file = tmp_path / "ctx_stream.txt"
    routes.assistant.reasoning_engine._cached_context = ""
    routes.assistant.reasoning_engine._cached_context_ts = 0.0

    def fake_razonar(prompt, model=None, system_prompt=None, stream=False, stream_cb=None, cancel_event=None, **kwargs):
        if stream and stream_cb:
            stream_cb("Hola")
            stream_cb(" mundo")
        return "Hola mundo", "qwen3.5:4b"

    with (
        patch.object(ollama, "resolve_model", return_value="qwen3.5:4b"),
        patch.object(ollama, "razonar", side_effect=fake_razonar),
    ):
        res_ok = client.post("/chat/stream", json={"message": "Saluda", "modo": "local", "direct": True})

    assert res_ok.status_code == 200
    assert res_ok.headers["content-type"].startswith("text/event-stream")
    assert res_ok.headers.get("cache-control") == "no-cache"
    assert res_ok.headers.get("x-accel-buffering") == "no"

    events = _parse_sse_events(res_ok.text)
    assert events[0] == {"type": "chunk", "delta": "Hola"}
    assert events[1] == {"type": "chunk", "delta": " mundo"}
    assert events[-1]["type"] == "done"
    assert events[-1]["response"] == "Hola mundo"
    assert events[-1]["model_usado"] == "qwen3.5:4b"
    assert events[-1]["modo"] == "local"

    # Wait briefly for async deterministic context persistence
    time.sleep(0.1)
    assert routes.assistant.reasoning_engine._leer_contexto() != ""

    # 4. Online fallback when local fails
    with (
        patch.object(ollama, "resolve_model", side_effect=NoModelAvailableError()),
        patch("reasoning.query_external_llm_fallback", return_value="Respuesta nube"),
    ):
        res_online = client.post("/chat/stream", json={"message": "Consulta", "modo": "online"})
    assert res_online.status_code == 200
    online_events = _parse_sse_events(res_online.text)
    assert any(e.get("type") == "chunk" and e.get("delta") == "Respuesta nube" for e in online_events)
    assert online_events[-1]["type"] == "done"
    assert online_events[-1]["response"] == "Respuesta nube"

    # 5. Mid-stream exception emits SSE error event
    def failing_razonar(*args, **kwargs):
        raise RuntimeError("Fallo de conexión Ollama")

    with (
        patch.object(ollama, "resolve_model", return_value="qwen3.5:4b"),
        patch.object(ollama, "razonar", side_effect=failing_razonar),
    ):
        res_err = client.post("/chat/stream", json={"message": "Falla", "modo": "local"})
    assert res_err.status_code == 200
    err_events = _parse_sse_events(res_err.text)
    assert err_events[-1]["type"] == "error"
    assert isinstance(err_events[-1]["code"], int)
    assert "Ollama" in err_events[-1]["detail"]


def test_chat_stream_cancel_event_stops_ollama_stream():
    from ollama_client import OllamaEngine

    engine = OllamaEngine(base_url="http://127.0.0.1:11434")
    cancel_event = threading.Event()
    received = []

    class FakeStreamResponse:
        status_code = 200
        closed = False

        def __enter__(self):
            return self

        def __exit__(self, *args):
            self.closed = True

        def close(self):
            self.closed = True

        def iter_lines(self, decode_unicode=True):
            yield json.dumps({"response": "uno", "done": False})
            cancel_event.set()
            yield json.dumps({"response": "dos", "done": False})
            yield json.dumps({"response": "tres", "done": True})

    fake_resp = FakeStreamResponse()
    with patch.object(engine, "resolve_model", return_value="qwen3.5:4b"), patch(
        "ollama_client.requests.post", return_value=fake_resp
    ):
        text, _ = engine.razonar(
            "Hola",
            model="qwen3.5:4b",
            stream=True,
            stream_cb=lambda chunk: received.append(chunk),
            cancel_event=cancel_event,
        )
    assert received == ["uno"]
    assert text == "uno"


def test_ollama_engine_session_keep_alive_timeouts_ttl_and_test_seams():
    import config
    from ollama_client import OllamaEngine

    assert "127.0.0.1" in config.DEFAULT_OLLAMA_URL
    assert "localhost" not in config.DEFAULT_OLLAMA_URL

    engine = OllamaEngine(base_url="http://127.0.0.1:11434")
    assert engine._cache_ttl >= 15.0

    # Thread-local session reuse & Connection: keep-alive
    s1 = engine._get_session()
    s2 = engine._get_session()
    assert s1 is s2
    assert s1.headers.get("Connection", "").lower() == "keep-alive"

    with ThreadPoolExecutor(max_workers=2) as pool:
        other_s = pool.submit(engine._get_session).result()
        assert other_s is not s1

    # Negative cache cooldown gated on not force
    with patch("ollama_client.requests.get", side_effect=OSError("down")) as mock_get:
        assert engine.listar_modelos(force=False) == []
        assert engine.listar_modelos(force=False) == []
        assert mock_get.call_count == 1  # cooled down
        assert engine.listar_modelos(force=True) == []
        assert mock_get.call_count == 2  # force=True bypasses negative cache

    # requests.post test seam + keep_alive & tuple timeouts
    captured = {}

    def fake_post(url, json=None, timeout=None, **kwargs):
        captured["url"] = url
        captured["json"] = json
        captured["timeout"] = timeout
        return SimpleNamespace(status_code=200, json=lambda: {"response": "ok"})

    with (
        patch.object(engine, "_fetch_available_models", return_value=["qwen3.5:4b"]),
        patch("ollama_client.requests.post", side_effect=fake_post),
    ):
        out, used = engine.razonar("Ping", model="qwen3.5:4b")

    assert out == "ok"
    assert used == "qwen3.5:4b"
    assert captured["json"].get("keep_alive") == engine.keep_alive
    assert isinstance(captured["timeout"], tuple) and captured["timeout"][0] == 2.0


def test_context_deterministic_update_and_expiration(tmp_path):
    from reasoning import HybridReasoningEngine

    engine = HybridReasoningEngine(use_ollama=True)
    engine.context_file = tmp_path / "contexto_activo.txt"

    with patch.object(engine.ollama_engine, "razonar", return_value=("Respuesta 42", "qwen3.5:4b")) as mock_razonar:
        resp, _ = engine._respuesta_con_ollama("Pregunta prueba", allow_external=False)
        assert resp == "Respuesta 42"
        # Wait for async deterministic write
        time.sleep(0.1)
        assert mock_razonar.call_count == 1  # No second hidden LLM call!

    assert "Pregunta prueba" in engine._leer_contexto()

    # Enforce CONTEXT_EXPIRATION_HOURS on in-memory timestamp & file mtime
    expired_ts = time.time() - (24 * 3600)
    engine._cached_context_ts = expired_ts
    os.utime(engine.context_file, (expired_ts, expired_ts))
    assert engine._leer_contexto() == ""


def test_assistant_zip_template_index_cache_and_parallel_monotonic_progress(tmp_path):
    from assistant import AIAssistant
    from ollama_client import NoModelAvailableError

    assistant = AIAssistant(use_ollama=False)

    # First call builds/uses index and resolves template
    p1 = assistant._resolve_template_path("word", "APA7_Tesis_Universitaria.dotx", [".dotx"])
    assert p1 and Path(p1).exists()
    assert hasattr(assistant, "_zip_template_index")

    # Subsequent lookup must not scan/open all zip files again
    with patch("assistant.zipfile.ZipFile") as mock_zip:
        p2 = assistant._resolve_template_path("word", "APA7_Tesis_Universitaria.dotx", [".dotx"])
        assert p2 == p1
        assert mock_zip.call_count <= 1

    # Parallel _summarize_long_source: monotonic progress & ordered output
    long_text = ("Contenido relevante de prueba. " * 400)  # > 1 chunk
    seen_percents = []

    def progress_cb(stage, pct, msg):
        seen_percents.append(pct)

    def fake_call_llm(prompt, **kwargs):
        if "(1/" in prompt:
            time.sleep(0.05)
            return "Resumen uno"
        return "Resumen siguiente"

    with patch.object(assistant, "_call_llm_text", side_effect=fake_call_llm):
        summary = assistant._summarize_long_source(long_text, focus="Resumen", progress_cb=progress_cb)

    assert "[Parte 1]\nResumen uno" in summary
    assert seen_percents == sorted(seen_percents), f"Non-monotonic progress: {seen_percents}"

    # NoModelAvailableError propagates immediately
    with patch.object(assistant, "_call_llm_text", side_effect=NoModelAvailableError()):
        with pytest.raises(NoModelAvailableError):
            assistant._summarize_long_source(long_text, focus="Resumen")


def test_templates_packages_cache_and_custom_gzip_middleware(client):
    import routes

    with patch("routes.json.load", wraps=json.load) as mock_load:
        r1 = client.get("/templates/packages")
        r2 = client.get("/templates/packages")
        assert r1.status_code == 200 and r2.status_code == 200
        assert r1.json() == r2.json()
        assert mock_load.call_count <= 1

    # Eligible >= 1 KB JSON payload is gzip-compressed when client sends Accept-Encoding: gzip
    r_gz = client.get("/templates/packages", headers={"Accept-Encoding": "gzip"})
    assert r_gz.status_code == 200
    assert r_gz.headers.get("content-encoding") == "gzip"

    # SSE stream must NOT be gzip-compressed
    ollama = routes.assistant.reasoning_engine.ollama_engine
    with (
        patch.object(ollama, "resolve_model", return_value="qwen3.5:4b"),
        patch.object(ollama, "razonar", return_value=("Hola", "qwen3.5:4b")),
    ):
        r_sse = client.post(
            "/chat/stream",
            json={"message": "Hola", "modo": "local"},
            headers={"Accept-Encoding": "gzip"},
        )
    assert r_sse.status_code == 200
    assert r_sse.headers.get("content-encoding") != "gzip"

    # Binary zip download must NOT be gzip-compressed
    packages = r1.json()
    if packages:
        zip_name = packages[0]["filename"]
        r_zip = client.get(
            f"/templates/packages/download/{zip_name}",
            headers={"Accept-Encoding": "gzip"},
        )
        assert r_zip.status_code == 200
        assert r_zip.headers.get("content-encoding") != "gzip"


# ---------------------------------------------------------------------------
# Gate 2 Hardening & Regression Tests
# ---------------------------------------------------------------------------


def test_hub_workflows_schema_and_frontend_parity(client):
    res = client.get("/models/catalog")
    assert res.status_code == 200
    workflows = res.json()["workflows"]
    assert len(workflows) > 0

    for wf in workflows:
        assert wf.get("doc_type") in {"", "word", "powerpoint"}
        assert isinstance(wf.get("prompt"), str) and wf["prompt"].strip()
        assert isinstance(wf.get("model"), str) and wf["model"].strip()

    app_js = (PROJECT_ROOT / "web" / "app.js").read_text(encoding="utf-8")
    assert "function buildWorkflowCardHtml" in app_js
    assert "doc_type" in app_js
    assert "wf.prompt" in app_js or "prompt" in app_js
    assert "wf.model" in app_js or "recommended_model" in app_js


def test_hub_resources_not_selectable_and_frontend_gating(client):
    res = client.get("/models/catalog")
    assert res.status_code == 200
    resources = res.json()["hub_resources"]
    assert len(resources) > 0

    for item in resources:
        assert item.get("selectable") is False

    app_js = (PROJECT_ROOT / "web" / "app.js").read_text(encoding="utf-8")
    assert "selectable === true" in app_js
    assert "selectable !== false" not in app_js


def test_catalog_33_selectable_models_offline_fallback_and_tab_parity():
    import catalog

    selectable_ids = {m["id"] for m in catalog.MODEL_CATALOG if m.get("selectable") is True}
    assert len(selectable_ids) >= 33

    app_js = (PROJECT_ROOT / "web" / "app.js").read_text(encoding="utf-8")
    index_html = (PROJECT_ROOT / "web" / "index.html").read_text(encoding="utf-8")

    builtin_match = re.search(r"const BUILTIN_MODEL_CATALOG\s*=\s*\[([\s\S]*?)\];", app_js)
    assert builtin_match is not None
    builtin_block = builtin_match.group(1)

    select_match = re.search(r'<select[^>]*id="model-select"[^>]*>([\s\S]*?)</select>', index_html)
    assert select_match is not None
    select_block = select_match.group(1)

    for model_id in selectable_ids:
        assert f'"{model_id}"' in builtin_block or f"'{model_id}'" in builtin_block, (
            f"{model_id} missing from BUILTIN_MODEL_CATALOG in web/app.js"
        )
        assert f'value="{model_id}"' in select_block, (
            f"{model_id} missing from #model-select in web/index.html"
        )

    for cat in catalog.HUB_CATEGORIES:
        assert f'id="{cat["tab_id"]}"' in index_html, (
            f"Tab pane {cat['tab_id']} missing in web/index.html"
        )


def test_openai_env_key_model_usado_and_concurrent_template_resolution(tmp_path, monkeypatch):
    from assistant import AIAssistant
    from reasoning import HybridReasoningEngine

    monkeypatch.setenv("OPENAI_API_KEY", "sk-test-env-key")
    engine = HybridReasoningEngine(use_ollama=False)
    engine.context_file = tmp_path / "ctx_env.txt"

    with patch("reasoning.query_external_llm_fallback", return_value="OK desde nube"):
        resp, _, model_used = engine.direct_reason("Hola", allow_external=True, api_key=None)

    assert resp == "OK desde nube"
    assert model_used == "openai:gpt-4o-mini"

    assistant = AIAssistant(use_ollama=False)
    with ThreadPoolExecutor(max_workers=8) as pool:
        paths = list(
            pool.map(
                lambda _: assistant._resolve_template_path(
                    "word", "APA7_Tesis_Universitaria.dotx", [".dotx"]
                ),
                range(8),
            )
        )

    assert all(p and Path(p).is_file() and Path(p).stat().st_size > 0 for p in paths)
    assert len(set(paths)) == 1

