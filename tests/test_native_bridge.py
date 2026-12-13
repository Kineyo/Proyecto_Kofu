# -*- coding: utf-8 -*-
"""
Tests for native/kofu_native.cpp, backend/src/native_bridge.py,
backend/src/sanitization.py, and OllamaEngine.generate_json() schema format.
"""
import ctypes
import json
import sys
from pathlib import Path
from unittest.mock import MagicMock, patch

import pytest
from pydantic import BaseModel

PROJECT_ROOT = Path(__file__).resolve().parent.parent
BACKEND_SRC = PROJECT_ROOT / "backend" / "src"
if str(BACKEND_SRC) not in sys.path:
    sys.path.insert(0, str(BACKEND_SRC))

import native_bridge  # noqa: E402
from ollama_client import OllamaEngine  # noqa: E402
from sanitization import SanitizadorEntrada  # noqa: E402


def test_native_library_is_loaded():
    assert native_bridge.is_native_loaded() is True
    assert native_bridge._lib is not None


@pytest.mark.parametrize(
    "raw,expected",
    [
        ("", ""),
        ("   \t\n  ", ""),
        ("<think>razonamiento</think>Hola", "Hola"),
        ("<THINK>mayúsculas</THINK>  {\"ok\": true}  ", "{\"ok\": true}"),
        ("<think>uno</think>A<think>dos</think>B", "AB"),
        ("Inicio<think>sin cerrar", "Inicio"),
        ("<think>todo sin cerrar", ""),
        ("<think>español 🚀\nmultilínea</think>\nResultado final ñ", "Resultado final ñ"),
    ],
)
def test_strip_think_tags_native_and_fallback_parity(raw, expected):
    assert native_bridge.strip_think_tags(raw) == expected
    with patch.object(native_bridge, "_lib", None):
        assert native_bridge.strip_think_tags(raw) == expected


def test_strip_think_tags_none():
    assert native_bridge.strip_think_tags(None) == ""  # type: ignore[arg-type]
    with patch.object(native_bridge, "_lib", None):
        assert native_bridge.strip_think_tags(None) == ""  # type: ignore[arg-type]


@pytest.mark.parametrize(
    "raw,expected",
    [
        ("", ""),
        ("   ", ""),
        (
            '<think>pensando {"falso": 1}</think>\n```json\n{"real": "español 🚀"}\n```',
            '{"real": "español 🚀"}',
        ),
        ('```\n{"sin_etiqueta": true}\n```', '{"sin_etiqueta": true}'),
        ('```JSON\n[1, 2, {"a": [3, 4]}]\n```', '[1, 2, {"a": [3, 4]}]'),
        (
            'Texto previo {"msg": "hola } [ ] \\" { mundo", "arr": [1, {"x": 2}]} cola',
            '{"msg": "hola } [ ] \\" { mundo", "arr": [1, {"x": 2}]}',
        ),
        (
            '{"code": "```json\\n{\\"inner\\": 1}\\n```", "ok": true}',
            '{"code": "```json\\n{\\"inner\\": 1}\\n```", "ok": true}',
        ),
        ('Nota {roto {"valido": 1}', '{"valido": 1}'),
        ('{"path": "C:\\\\dir\\\\"}', '{"path": "C:\\\\dir\\\\"}'),
        ("solo texto plano", "solo texto plano"),
        ("```json\n   \n```", ""),
    ],
)
def test_extract_json_native_and_fallback_parity(raw, expected):
    assert native_bridge.extract_json(raw) == expected
    with patch.object(native_bridge, "_lib", None):
        assert native_bridge.extract_json(raw) == expected


@pytest.mark.parametrize(
    "raw,expected",
    [
        ("", ""),
        ("   \t   ", ""),
        ("hola\x00\x01\x08\x0b\x0c\x0e\x1f\x7fmundo", "holamundo"),
        ("a\x80\x9fb", "ab"),
        ("  muchos   espacios\t\ty\ttabs  ", "muchos espacios y tabs"),
        ("línea 1\nlínea 2\ráéíóúñÑ 🚀", "línea 1\nlínea 2\ráéíóúñÑ 🚀"),
    ],
)
def test_clean_text_native_and_fallback_parity(raw, expected):
    assert native_bridge.clean_text(raw) == expected
    with patch.object(native_bridge, "_lib", None):
        assert native_bridge.clean_text(raw) == expected


@pytest.mark.parametrize(
    "raw,expected",
    [
        (None, "documento_kofu"),
        ("", "documento_kofu"),
        ("   ...   ", "documento_kofu"),
        ("../../etc/passwd", "passwd"),
        ("C:\\Users\\test\\..\\secret.docx", "secret.docx"),
        ('a<b>c:d"e|f?g*h.txt', "a_b_c_d_e_f_g_h.txt"),
        ("CON", "_CON"),
        ("con.txt", "_con.txt"),
        ("PRN.docx", "_PRN.docx"),
        ("aux", "_aux"),
        ("NUL", "_NUL"),
        ("COM1", "_COM1"),
        ("com9.pdf", "_com9.pdf"),
        ("LPT1", "_LPT1"),
        ("lpt9.pptx", "_lpt9.pptx"),
        ("COM0.txt", "COM0.txt"),
        ("CONSOLE.txt", "CONSOLE.txt"),
        ("archivo\x00nombre.txt", "archivo_nombre.txt"),
    ],
)
def test_sanitize_filename_native_and_fallback_parity(raw, expected):
    assert native_bridge.sanitize_filename(raw) == expected
    with patch.object(native_bridge, "_lib", None):
        assert native_bridge.sanitize_filename(raw) == expected


def test_sanitize_filename_utf8_255_byte_truncation():
    # 'ñ' is 2 bytes in UTF-8; 130 * 2 = 260 bytes > 255
    long_name = "ñ" * 130
    native_res = native_bridge.sanitize_filename(long_name)
    assert len(native_res.encode("utf-8")) <= 255
    assert native_res == "ñ" * 127  # 254 bytes, valid UTF-8 boundary

    with patch.object(native_bridge, "_lib", None):
        py_res = native_bridge.sanitize_filename(long_name)
        assert py_res == native_res


def test_kofu_free_string_called_for_every_native_call():
    lib = native_bridge._lib
    assert lib is not None
    orig_free = lib.kofu_free_string
    freed_ptrs = []

    def spy_free(ptr):
        freed_ptrs.append(ptr)
        orig_free(ptr)

    with patch.object(lib, "kofu_free_string", side_effect=spy_free):
        assert native_bridge.strip_think_tags("<think>x</think>ok") == "ok"
        assert native_bridge.extract_json('{"a": 1}') == '{"a": 1}'
        assert native_bridge.clean_text("  a  b  ") == "a b"
        assert native_bridge.sanitize_filename("reporte.docx") == "reporte.docx"

    assert len(freed_ptrs) == 4
    assert all(isinstance(p, ctypes.c_void_p) and p.value for p in freed_ptrs)


def test_sanitizador_entrada_uses_native_and_fallback():
    assert SanitizadorEntrada.limpiar_texto("  hola\x00  mundo  ") == "hola mundo"
    assert SanitizadorEntrada.sanitizar_nombre_archivo("../../CON.txt") == "_CON.txt"

    with patch.object(native_bridge, "_lib", None):
        assert SanitizadorEntrada.limpiar_texto("  hola\x00  mundo  ") == "hola mundo"
        assert SanitizadorEntrada.sanitizar_nombre_archivo("../../CON.txt") == "_CON.txt"


def test_ollama_generate_json_sends_schema_in_payload_format():
    class SampleSchema(BaseModel):
        title: str
        count: int

    engine = OllamaEngine(base_url="http://127.0.0.1:11434")
    captured_payloads = []

    def fake_post(url, json=None, **kwargs):
        captured_payloads.append(json)
        resp = MagicMock()
        resp.status_code = 200
        resp.__enter__ = lambda s: s
        resp.__exit__ = lambda s, *a: False
        resp.iter_lines.return_value = [
            b'{"response": "<think>plan</think>```json\\n{\\"title\\": \\"Test\\", \\"count\\": 3}\\n```", "done": true}'
        ]
        return resp

    with patch.object(engine, "resolve_model", return_value="qwen2.5:3b"), patch.object(
        engine, "_http_post", side_effect=fake_post
    ):
        validated, model = engine.generate_json("Genera", schema_model=SampleSchema)
        assert model == "qwen2.5:3b"
        assert validated.title == "Test"
        assert validated.count == 3
        assert len(captured_payloads) == 1
        assert captured_payloads[0]["format"] == SampleSchema.model_json_schema()
        assert captured_payloads[0]["think"] is False

        # When schema_model is None, format should be "json"
        raw_dict, _ = engine.generate_json("Genera", schema_model=None)
        assert raw_dict == {"title": "Test", "count": 3}
        assert captured_payloads[1]["format"] == "json"
        assert captured_payloads[1]["think"] is False
