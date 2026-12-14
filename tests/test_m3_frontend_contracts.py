# -*- coding: utf-8 -*-
"""
Milestone 3 verification suite: Frontend static structural/syntax validation,
catalog parity with backend catalog.py, and M3 bug/perf/security/a11y contracts.
"""
import html.parser
import json
import re
import struct
import sys
import zlib
from pathlib import Path

PROJECT_ROOT = Path(__file__).resolve().parent.parent
MODELS_CATALOG_KBIN = PROJECT_ROOT / "rust" / "kofu-core" / "data" / "models_catalog.kbin"
WEB_DIR = PROJECT_ROOT / "web"


def _scan_js_delimiters(source: str, start_pos: int = 0, stop_on_top_brace: bool = False):
    """Lightweight JS lexer verifying balanced (), [], {}, strings, comments, and template literals."""
    stack = []
    i = start_pos
    n = len(source)
    prev_token_kind = "punct"  # 'ident_or_close' vs 'punct'
    regex_prev_keywords = {"return", "throw", "case", "else", "do", "typeof", "void", "delete", "in", "of", "await", "yield"}

    def skip_line_comment(pos: int) -> int:
        while pos < n and source[pos] != "\n":
            pos += 1
        return pos

    def skip_block_comment(pos: int) -> int:
        end = source.find("*/", pos + 2)
        assert end != -1, f"Unterminated block comment at offset {pos}"
        return end + 2

    def skip_quoted(pos: int, quote: str) -> int:
        pos += 1
        while pos < n:
            ch = source[pos]
            if ch == "\\":
                pos += 2
                continue
            if ch == quote:
                return pos + 1
            assert ch != "\n", f"Unterminated string literal ({quote}) before newline at {pos}"
            pos += 1
        raise AssertionError(f"Unterminated string literal ({quote}) at EOF")

    def skip_regex(pos: int) -> int:
        pos += 1
        in_class = False
        while pos < n:
            ch = source[pos]
            if ch == "\\":
                pos += 2
                continue
            if ch == "[":
                in_class = True
            elif ch == "]" and in_class:
                in_class = False
            elif ch == "/" and not in_class:
                pos += 1
                while pos < n and source[pos].isalpha():
                    pos += 1
                return pos
            assert ch != "\n", f"Unterminated regex literal before newline at {pos}"
            pos += 1
        raise AssertionError("Unterminated regex literal at EOF")

    while i < n:
        if stack and stack[-1] == "`":
            ch = source[i]
            if ch == "\\":
                i += 2
                continue
            if ch == "`":
                stack.pop()
                prev_token_kind = "ident_or_close"
                i += 1
                continue
            if ch == "$" and i + 1 < n and source[i + 1] == "{":
                stack.append("${")
                prev_token_kind = "punct"
                i += 2
                continue
            i += 1
            continue

        ch = source[i]
        if ch.isspace():
            i += 1
            continue
        if ch == "/" and i + 1 < n:
            nxt = source[i + 1]
            if nxt == "/":
                i = skip_line_comment(i)
                continue
            if nxt == "*":
                i = skip_block_comment(i)
                continue
            if prev_token_kind == "punct":
                i = skip_regex(i)
                prev_token_kind = "ident_or_close"
                continue
            i += 1
            prev_token_kind = "punct"
            continue

        if ch in ('"', "'"):
            i = skip_quoted(i, ch)
            prev_token_kind = "ident_or_close"
            continue
        if ch == "`":
            stack.append("`")
            i += 1
            continue

        if ch in ("(", "[", "{"):
            stack.append(ch)
            prev_token_kind = "punct"
            i += 1
            continue
        if ch in (")", "]", "}"):
            assert stack, f"Unexpected closing '{ch}' at offset {i}"
            top = stack.pop()
            if ch == "}" and top == "${":
                prev_token_kind = "punct"
            else:
                expected = {"(": ")", "[": "]", "{": "}"}[top]
                assert ch == expected, f"Mismatched '{top}' closed by '{ch}' at offset {i}"
                prev_token_kind = "ident_or_close"
                if stop_on_top_brace and ch == "}" and not stack:
                    return i + 1
            i += 1
            continue

        if ch.isalpha() or ch in ("_", "$"):
            j = i + 1
            while j < n and (source[j].isalnum() or source[j] in ("_", "$")):
                j += 1
            word = source[i:j]
            prev_token_kind = "punct" if word in regex_prev_keywords else "ident_or_close"
            i = j
            continue

        if ch.isdigit():
            j = i + 1
            while j < n and (source[j].isalnum() or source[j] in (".", "_")):
                j += 1
            prev_token_kind = "ident_or_close"
            i = j
            continue

        prev_token_kind = "punct"
        i += 1

    assert not stack, f"Unclosed delimiters/templates in JS: {stack}"
    return n


def _extract_js_function(source: str, func_name: str) -> str:
    match = re.search(rf"(?:async\s+)?function\s+{re.escape(func_name)}\s*\([^)]*\)\s*\{{", source)
    assert match is not None, f"Function {func_name} not found in web/app.js"
    start = match.start()
    brace_pos = match.end() - 1
    end_pos = _scan_js_delimiters(source, start_pos=brace_pos, stop_on_top_brace=True)
    return source[start:end_pos]


def test_frontend_files_syntax_balance_and_html_ids():
    app_js = (WEB_DIR / "app.js").read_text(encoding="utf-8")
    index_html = (WEB_DIR / "index.html").read_text(encoding="utf-8")
    styles_css = (WEB_DIR / "styles.css").read_text(encoding="utf-8")

    # 1. JS delimiter / string / template / regex balance
    _scan_js_delimiters(app_js)

    # 2. CSS brace balance
    assert styles_css.count("{") == styles_css.count("}")

    # 3. HTML unique IDs & inspector initial collapsed/aria-hidden/inert attributes
    class IdCollector(html.parser.HTMLParser):
        def __init__(self):
            super().__init__()
            self.ids = []
            self.attrs_by_id = {}

        def handle_starttag(self, tag, attrs):
            attr_map = dict(attrs)
            if "id" in attr_map:
                self.ids.append(attr_map["id"])
                self.attrs_by_id[attr_map["id"]] = attr_map

    parser = IdCollector()
    parser.feed(index_html)
    assert len(parser.ids) == len(set(parser.ids)), "Duplicate HTML element IDs found"

    inspector_attrs = parser.attrs_by_id.get("inspector-panel", {})
    assert "collapsed" in inspector_attrs.get("class", "")
    assert inspector_attrs.get("aria-hidden") == "true"
    assert "inert" in inspector_attrs


def test_frontend_security_and_streaming_contracts():
    app_js = (WEB_DIR / "app.js").read_text(encoding="utf-8")

    # FE-SEC-01: exportFullDatabaseJson redacts apiKey
    export_fn = _extract_js_function(app_js, "exportFullDatabaseJson")
    assert "apiKey: \"\"" in export_fn or "apiKey: ''" in export_fn

    # FE-BUG-01: streamOllamaDirect flushes decoder, processes trailing buffer, throws on obj.error
    ollama_fn = _extract_js_function(app_js, "streamOllamaDirect")
    assert "decoder.decode()" in ollama_fn
    assert "buffer.trim()" in ollama_fn
    assert "obj.error" in ollama_fn and "throw new Error" in ollama_fn

    # FE-BUG-02 / FE-ARCH-01: shared readSseStream used by both streamKofuChat & consumeOfficeSseStream
    read_sse_fn = _extract_js_function(app_js, "readSseStream")
    assert r"/\r?\n\r?\n/" in read_sse_fn
    assert r"/\r?\n/" in read_sse_fn
    assert "decoder.decode()" in read_sse_fn
    assert "buffer.trim()" in read_sse_fn

    stream_kofu_fn = _extract_js_function(app_js, "streamKofuChat")
    consume_office_fn = _extract_js_function(app_js, "consumeOfficeSseStream")
    assert "readSseStream(" in stream_kofu_fn
    assert "readSseStream(" in consume_office_fn

    # FE-BUG-03: stopGeneration on chat transitions + isConnected DOM guards
    for fn_name in ("createNewConversation", "deleteConversation", "clearCurrentChat", "importDatabaseJson"):
        fn_body = _extract_js_function(app_js, fn_name)
        assert "stopGeneration()" in fn_body, f"{fn_name} missing stopGeneration()"
    assert "if (state.isGenerating) stopGeneration()" in _extract_js_function(app_js, "renderChatList")
    assert "if (state.isGenerating) stopGeneration()" in _extract_js_function(app_js, "bindEvents")
    assert "row.isConnected" in _extract_js_function(app_js, "createStreamRenderer")
    assert "assistantRow.isConnected" in _extract_js_function(app_js, "handleOfficeGeneration")


def test_frontend_markdown_upload_presets_clipboard_and_a11y_contracts():
    app_js = (WEB_DIR / "app.js").read_text(encoding="utf-8")
    styles_css = (WEB_DIR / "styles.css").read_text(encoding="utf-8")

    # FE-BUG-04: inline markdown placeholder protection + table boundary + general fences + forward-progress guard
    inline_fn = _extract_js_function(app_js, "renderInlineMarkdown")
    assert "stashToken" in inline_fn and "restoreTokens" in inline_fn
    assert "decodeHtmlEntities" in inline_fn
    md_fn = _extract_js_function(app_js, "renderMarkdown")
    assert "isMarkdownTableStart(lines, i)" in md_fn
    assert "`{3,}" in md_fn
    assert "info.split(/\\s+/)[0]" in md_fn
    assert "paraLines.length === 0" in md_fn

    split_fn = _extract_js_function(app_js, "splitStableMarkdownPrefix")
    assert "`{3,}" in split_fn
    assert "openFenceLen" in split_fn

    # Controller identity guard in finally blocks prevents stale stream clearing newer generation
    chat_gen_fn = _extract_js_function(app_js, "handleChatGeneration")
    office_gen_fn = _extract_js_function(app_js, "handleOfficeGeneration")
    assert "state.abortController === controller" in chat_gen_fn
    assert "state.abortController === controller" in office_gen_fn

    # FE-BUG-05: 50 MB upload limit, ZIP workflow option append, attachment guard, API_BASE prefix, unique filename
    assert re.search(r"const\s+MAX_UPLOAD_BYTES\s*=\s*50\s*\*\s*1024\s*\*\s*1024", app_js)
    upload_fn = _extract_js_function(app_js, "handleFileSelection")
    assert "50 MB" in upload_fn and "25 MB" not in upload_fn
    assert "state.attachments.includes(attachmentEntry)" in upload_fn
    assert "withTimeoutSignal(120000)" in upload_fn

    preset_fn = _extract_js_function(app_js, "applyComposerPreset")
    assert "document.createElement(\"option\")" in preset_fn or "document.createElement('option')" in preset_fn
    assert "dom.templateSelect.appendChild(opt)" in preset_fn

    office_fn = _extract_js_function(app_js, "handleOfficeGeneration")
    assert "${API_BASE}${rawDownloadUrl}" in office_fn
    assert "uniqueSuffix" in office_fn

    # FE-BUG-06 / FE-BUG-07: clipboard fallback, export filename sanitization, timeouts
    clip_fn = _extract_js_function(app_js, "copyTextToClipboard")
    assert 'document.execCommand("copy")' in clip_fn
    export_md_fn = _extract_js_function(app_js, "exportCurrentChatMarkdown")
    assert r'[/\\:*?"<>|\s]+' in export_md_fn
    assert "withTimeoutSignal(8000)" in _extract_js_function(app_js, "loadTemplates")
    assert "withTimeoutSignal(8000)" in _extract_js_function(app_js, "fetchTemplatePacks")
    assert "withTimeoutSignal(8000)" in _extract_js_function(app_js, "bindEvents")

    # FE-BUG-08: inspector inert/aria-hidden + CSS visibility + modal Tab trap + mobile navbar padding
    insp_fn = _extract_js_function(app_js, "setInspectorCollapsed")
    assert 'aria-hidden' in insp_fn and "dom.inspectorPanel.inert" in insp_fn
    assert "trapModalFocus" in _extract_js_function(app_js, "bindEvents")
    assert re.search(r"\.inspector-panel\.collapsed\s*\{[^}]*visibility:\s*hidden", styles_css)
    assert re.search(r"@media\s*\(max-width:\s*860px\)[\s\S]*?\.top-navbar\s*\{[^}]*padding:\s*6px\s+10px", styles_css)

    # FE-PERF-01 / FE-PERF-02 / FE-PERF-03
    renderer_fn = _extract_js_function(app_js, "createStreamRenderer")
    assert "splitStableMarkdownPrefix" in renderer_fn
    assert "isNearBottom" in renderer_fn
    assert "QuotaExceededError" in _extract_js_function(app_js, "saveStateToStorage")
    assert "applyTheme(state.theme, false)" in app_js
    assert "populateModelDropdown(state.availableModels, false)" in app_js
    pop_fn = _extract_js_function(app_js, "populateModelDropdown")
    assert "seenNorm.has(norm)" in pop_fn


def _decode_kbin_json(path: Path):
    raw = path.read_bytes()
    assert len(raw) >= 14, f"KBIN header truncated in {path}"
    assert raw[:4] == b"KBIN", f"Invalid KBIN magic in {path}"
    assert raw[4] == 1, f"Unsupported KBIN version {raw[4]} in {path}"
    assert raw[5] == 2, f"Expected KBIN JSON kind (2), got {raw[5]} in {path}"
    uncompressed_len, expected_crc = struct.unpack("<II", raw[6:14])
    payload = zlib.decompress(raw[14:])
    assert len(payload) == uncompressed_len, f"Length mismatch in {path}"
    assert (zlib.crc32(payload) & 0xFFFFFFFF) == expected_crc, f"CRC32 mismatch in {path}"
    return json.loads(payload.decode("utf-8"))


def test_frontend_backend_catalog_resources_and_workflows_parity():
    catalog_data = _decode_kbin_json(MODELS_CATALOG_KBIN)
    model_catalog = catalog_data["models"]
    hub_resources = catalog_data["resources"]
    hub_workflows = catalog_data["workflows"]

    app_js = (WEB_DIR / "app.js").read_text(encoding="utf-8")

    # Extract BUILTIN_MODEL_CATALOG, BUILTIN_HUB_RESOURCES, BUILTIN_HUB_WORKFLOWS blocks
    models_block = re.search(r"const BUILTIN_MODEL_CATALOG\s*=\s*\[([\s\S]*?)\];", app_js).group(1)
    res_block = re.search(r"const BUILTIN_HUB_RESOURCES\s*=\s*\[([\s\S]*?)\];", app_js).group(1)
    wf_block = re.search(r"const BUILTIN_HUB_WORKFLOWS\s*=\s*\[([\s\S]*?)\];", app_js).group(1)

    # Check every backend model ID, tab, context_window, featured, and selectable parity in BUILTIN_MODEL_CATALOG
    fe_entries = re.findall(r"\{\s*id:\s*\"([^\"]+)\"[\s\S]*?\n\s*\}", models_block)
    fe_by_id = {}
    for obj_match in re.finditer(r"\{\s*id:\s*\"([^\"]+)\"([\s\S]*?)\n\s*\}", models_block):
        mid = obj_match.group(1)
        body = obj_match.group(0)
        tab = re.search(r'\btab:\s*"([^"]+)"', body).group(1)
        ctx = int(re.search(r'\bcontext_window:\s*(\d+)', body).group(1))
        selectable = re.search(r'\bselectable:\s*(true|false)', body).group(1) == "true"
        featured = re.search(r'\bfeatured:\s*(true|false)', body).group(1) == "true"
        gguf_repo_match = re.search(r'\bgguf_repo:\s*"([^"]+)"', body)
        fe_by_id[mid] = {
            "tab": tab,
            "context_window": ctx,
            "selectable": selectable,
            "featured": featured,
            "gguf_repo": gguf_repo_match.group(1) if gguf_repo_match else None,
        }

    assert len(fe_entries) == len(model_catalog)
    for m in model_catalog:
        mid = m["id"]
        assert mid in fe_by_id, f"Model {mid} missing from BUILTIN_MODEL_CATALOG"
        fe = fe_by_id[mid]
        assert fe["tab"] == m["tab"], f"{mid} tab drift: {fe['tab']} != {m['tab']}"
        assert fe["context_window"] == m["context_window"], f"{mid} context_window drift"
        assert fe["selectable"] == m["selectable"], f"{mid} selectable drift"
        assert fe["featured"] == m["featured"], f"{mid} featured drift"
        assert fe["gguf_repo"] == m.get("gguf_repo"), f"{mid} gguf_repo drift"

    # Check HUB_RESOURCES parity
    for r in hub_resources:
        assert f'id: "{r["id"]}"' in res_block, f"Resource {r['id']} missing from BUILTIN_HUB_RESOURCES"

    # Check HUB_WORKFLOWS parity (id, doc_type, template, model)
    for wf in hub_workflows:
        wf_match = re.search(rf'id:\s*"{re.escape(wf["id"])}"[\s\S]*?\}}', wf_block)
        assert wf_match is not None, f"Workflow {wf['id']} missing from BUILTIN_HUB_WORKFLOWS"
        wf_chunk = wf_match.group(0)
        assert f'doc_type: "{wf["doc_type"]}"' in wf_chunk
        assert f'model: "{wf["model"]}"' in wf_chunk
        assert f'template: "{wf["template"]}"' in wf_chunk


def test_frontend_r5_r7_tauri_wiring_and_model_downloads():
    index_html = (WEB_DIR / "index.html").read_text(encoding="utf-8")
    app_js = (WEB_DIR / "app.js").read_text(encoding="utf-8")

    # R5: APA 7 suggestion card maps to real .dotx filename
    assert 'data-template="APA7_Ensayo_Academico.dotx"' in index_html
    assert 'data-template="Plantillas APA 7"' not in index_html

    # R7: 1-Click Model Download button & polling wiring
    card_fn = _extract_js_function(app_js, "buildModelOrResourceCardHtml")
    assert "btn-download-model" in card_fn
    assert "model-link-btn" in card_fn
    assert "entry.gguf_repo" in card_fn
    assert 'data-downloading="true"' in card_fn

    modal_fn = _extract_js_function(app_js, "initModelsModalDelegation")
    assert ".btn-download-model" in modal_fn
    assert "/models/download/cancel" in modal_fn
    assert "/models/download/status" in modal_fn
    assert "/models/download" in modal_fn

    # R7: Tauri WebView downloads (save_file_as) & external links (open_external_url)
    bind_fn = _extract_js_function(app_js, "bindEvents")
    assert ".download-action-btn[href]" in bind_fn
    assert ".template-download-btn[href]" in bind_fn
    assert '"save_file_as"' in bind_fn
    assert '"open_external_url"' in bind_fn

    # R7: Active engine status & composer excel template hide
    health_fn = _extract_js_function(app_js, "checkLocalEngineHealth")
    assert "active_engine" in health_fn
    assert "llama_server_running" in health_fn
    assert "local_ggufs" in health_fn
    assert "llama.cpp OK" in health_fn
    assert "Ollama (Fallback)" in health_fn
    assert "Sin modelo activo" in health_fn

    preset_fn = _extract_js_function(app_js, "applyComposerPreset")
    assert 'docType === "excel"' in preset_fn
