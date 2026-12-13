# -*- coding: utf-8 -*-
"""
Bridge nativo Rust (ctypes sobre libkofu_core) para utilidades de alto rendimiento en Kofu.
Carga libkofu_core.so / kofu_core.dll / libkofu_core.dylib (con fallback a libkofu_native)
cuando está disponible y ofrece fallbacks puros en Python si la librería nativa no existe.
"""
import ctypes
from pathlib import Path
import re
import sys
from typing import Callable, List, Optional

_WINDOWS_RESERVED_NAMES = {
    "CON", "PRN", "AUX", "NUL",
    *(f"COM{i}" for i in range(1, 10)),
    *(f"LPT{i}" for i in range(1, 10)),
}


def _platform_lib_names() -> List[str]:
    if sys.platform == "win32":
        return ["kofu_core.dll", "kofu_native.dll"]
    if sys.platform == "darwin":
        return ["libkofu_core.dylib", "libkofu_native.dylib"]
    return ["libkofu_core.so", "libkofu_native.so"]


def _candidate_library_paths() -> List[Path]:
    lib_names = _platform_lib_names()
    dirs: List[Path] = []
    try:
        import paths as _paths  # type: ignore

        native_dir = getattr(_paths, "NATIVE_DIR", None)
        exec_dir = getattr(_paths, "EXEC_DIR", None)
        if native_dir is not None:
            dirs.append(Path(native_dir))
        if exec_dir is not None:
            dirs.append(Path(exec_dir) / "native")
            dirs.append(Path(exec_dir))
    except ImportError:
        pass

    repo_root = Path(__file__).resolve().parent.parent.parent
    dirs.append(repo_root / "rust" / "target" / "release")
    dirs.append(repo_root / "rust" / "target" / "debug")
    dirs.append(repo_root / "native")

    unique_paths: List[Path] = []
    seen = set()
    for d in dirs:
        try:
            key = str(d.resolve())
        except OSError:
            key = str(d)
        if key not in seen:
            seen.add(key)
            for lib_name in lib_names:
                unique_paths.append(d / lib_name)
    return unique_paths


def _load_native_library() -> Optional[ctypes.CDLL]:
    for lib_path in _candidate_library_paths():
        if not lib_path.is_file():
            continue
        try:
            lib = ctypes.CDLL(str(lib_path))
            lib.kofu_free_string.argtypes = [ctypes.c_void_p]
            lib.kofu_free_string.restype = None

            for fn_name in (
                "kofu_strip_think_tags",
                "kofu_extract_json",
                "kofu_clean_text",
                "kofu_sanitize_filename",
            ):
                fn = getattr(lib, fn_name)
                fn.argtypes = [ctypes.c_char_p]
                fn.restype = ctypes.c_void_p

            return lib
        except (OSError, AttributeError):
            continue
    return None


_lib: Optional[ctypes.CDLL] = _load_native_library()


def is_native_loaded() -> bool:
    return _lib is not None


def _call_native_str(fn: Callable[[bytes], Optional[int]], value: str) -> Optional[str]:
    if _lib is None:
        return None
    ptr = fn(value.encode("utf-8", errors="replace"))
    if not ptr:
        return None
    try:
        raw_bytes = ctypes.cast(ptr, ctypes.c_char_p).value
        if raw_bytes is None:
            return ""
        return raw_bytes.decode("utf-8", errors="replace")
    finally:
        _lib.kofu_free_string(ctypes.c_void_p(ptr))


# ---------------------------------------------------------------------------
# Pure-Python fallbacks
# ---------------------------------------------------------------------------

def _py_strip_think_tags(text: str) -> str:
    if not text:
        return ""
    cleaned = re.sub(r"<think>.*?</think>", "", str(text), flags=re.IGNORECASE | re.DOTALL)
    cleaned = re.sub(r"<think>.*$", "", cleaned, flags=re.IGNORECASE | re.DOTALL)
    return cleaned.strip()


def _py_find_balanced_json(s: str, start_from: int = 0) -> Optional[str]:
    n = len(s)
    for i in range(start_from, n):
        if s[i] not in "{[":
            continue
        stack: List[str] = []
        in_string = False
        escaped = False
        valid = True
        for j in range(i, n):
            ch = s[j]
            if in_string:
                if escaped:
                    escaped = False
                elif ch == "\\":
                    escaped = True
                elif ch == '"':
                    in_string = False
                continue
            if ch == '"':
                in_string = True
            elif ch in "{[":
                stack.append(ch)
            elif ch in "}]":
                if not stack:
                    valid = False
                    break
                top = stack[-1]
                if (ch == "}" and top != "{") or (ch == "]" and top != "["):
                    valid = False
                    break
                stack.pop()
                if not stack:
                    return s[i : j + 1]
        if not valid:
            continue
    return None


def _py_extract_json(raw: str) -> str:
    if not raw:
        return ""
    stripped = _py_strip_think_tags(raw)
    if not stripped:
        return ""

    starts_with_json = stripped[0] in "{["
    fence_pos = stripped.find("```")
    if fence_pos != -1 and (not starts_with_json or fence_pos == 0):
        pos = fence_pos + 3
        if stripped[pos : pos + 4].lower() == "json" and (
            pos + 4 == len(stripped) or not stripped[pos + 4].isalnum()
        ):
            pos += 4
        while pos < len(stripped) and stripped[pos].isspace():
            pos += 1
        balanced = _py_find_balanced_json(stripped, pos)
        if balanced is not None:
            return balanced
        close_fence = stripped.find("```", pos)
        if close_fence != -1:
            return stripped[pos:close_fence].strip()

    balanced = _py_find_balanced_json(stripped, 0)
    if balanced is not None:
        return balanced
    return stripped


def _py_clean_text(text: str) -> str:
    if not text:
        return ""
    cleaned = re.sub(r"[\x00-\x08\x0B\x0C\x0E-\x1F\x7F-\x9F]", "", str(text))
    cleaned = re.sub(r"[ \t]+", " ", cleaned)
    return cleaned.strip()


def _py_sanitize_filename(name: Optional[str]) -> str:
    if not name or not isinstance(name, str):
        return "documento_kofu"
    idx_slash = name.rfind("/")
    idx_backslash = name.rfind("\\")
    last_sep = max(idx_slash, idx_backslash)
    base = name if last_sep == -1 else name[last_sep + 1 :]
    limpio = re.sub(r'[<>:"/\\|?*\x00-\x1F]', "_", base)
    limpio = limpio.strip(" .")
    if not limpio:
        return "documento_kofu"
    dot_pos = limpio.rfind(".")
    stem = (limpio if dot_pos == -1 else limpio[:dot_pos]).upper()
    if stem in _WINDOWS_RESERVED_NAMES:
        limpio = f"_{limpio}"
    encoded = limpio.encode("utf-8", errors="replace")
    if len(encoded) > 255:
        encoded = encoded[:255]
        limpio = encoded.decode("utf-8", errors="ignore")
        if not limpio:
            return "documento_kofu"
    return limpio


# ---------------------------------------------------------------------------
# Public API
# ---------------------------------------------------------------------------

def strip_think_tags(text: str) -> str:
    if not text:
        return ""
    text_str = str(text)
    if _lib is not None:
        res = _call_native_str(_lib.kofu_strip_think_tags, text_str.replace("\x00", ""))
        if res is not None:
            return res
    return _py_strip_think_tags(text_str)


def extract_json(raw: str) -> str:
    if not raw:
        return ""
    raw_str = str(raw)
    if _lib is not None:
        res = _call_native_str(_lib.kofu_extract_json, raw_str.replace("\x00", ""))
        if res is not None:
            return res
    return _py_extract_json(raw_str)


def clean_text(text: str) -> str:
    if not text:
        return ""
    text_str = str(text)
    if _lib is not None:
        res = _call_native_str(_lib.kofu_clean_text, text_str.replace("\x00", ""))
        if res is not None:
            return res
    return _py_clean_text(text_str)


def sanitize_filename(name: Optional[str]) -> str:
    if not name or not isinstance(name, str):
        return "documento_kofu"
    if _lib is not None:
        res = _call_native_str(_lib.kofu_sanitize_filename, name.replace("\x00", "_"))
        if res is not None:
            return res
    return _py_sanitize_filename(name)
