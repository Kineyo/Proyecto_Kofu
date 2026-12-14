# -*- coding: utf-8 -*-
"""
OfficeAgent para Kofu v1.5
Generación nativa y offline de documentos Word (.docx) y presentaciones PowerPoint (.pptx).
No requiere Microsoft Office ni LibreOffice instalado.
"""
from collections import OrderedDict
import io
import logging
import math
import os
from pathlib import Path, PurePosixPath, PureWindowsPath
import re
import shutil
import tempfile
import textwrap
import threading
from datetime import datetime
from typing import Any, Callable, Dict, List, Optional, Sequence, Tuple
import zipfile

from paths import ARCHIVOS_DIR, OUTPUT_DIR

logger = logging.getLogger(__name__)

MAX_TEMPLATE_ZIP_ENTRIES = 1000
MAX_TEMPLATE_DECOMPRESSED_BYTES = 50 * 1024 * 1024  # 50 MB
MAX_TEMPLATE_CACHE_ENTRIES = 16
MAX_TEMPLATE_CACHE_BYTES = 24 * 1024 * 1024  # 24 MB
ALLOWED_IMAGE_EXTENSIONS = frozenset({".png", ".jpg", ".jpeg", ".webp"})
MAX_IMAGE_BYTES = 15 * 1024 * 1024  # 15 MB

_DEFAULT_SLIDE_WIDTH_INCHES = 13.333
_DEFAULT_SLIDE_HEIGHT_INCHES = 7.5

_XML_INVALID_RE = re.compile(r"[\x00-\x08\x0B\x0C\x0E-\x1F\x7F]")
_INLINE_MD_RE = re.compile(
    r"(\*\*\*(?!\s)(?:[^*\n]|`[^`\n]+`)+?(?<!\s)\*\*\*"
    r"|\*\*(?!\s)(?:[^*\n]|`[^`\n]+`|\*(?!\*))+?(?<!\s)\*\*"
    r"|\*(?!\s)(?:[^*\n]|`[^`\n]+`)+?(?<!\s)\*"
    r"|`[^`\n]+`)"
)
_INLINE_CODE_RE = re.compile(r"(`[^`\n]+`)")


def _ensure_dirs():
    ARCHIVOS_DIR.mkdir(parents=True, exist_ok=True)
    OUTPUT_DIR.mkdir(parents=True, exist_ok=True)


def _save_backup(src_path: str) -> str:
    _ensure_dirs()
    src = Path(src_path)
    dest = ARCHIVOS_DIR / src.name
    if dest.exists() and dest.resolve() != src.resolve():
        stamp = datetime.now().strftime("%Y%m%d_%H%M%S")
        candidate = ARCHIVOS_DIR / f"{src.stem}_{stamp}{src.suffix}"
        counter = 1
        while candidate.exists():
            candidate = ARCHIVOS_DIR / f"{src.stem}_{stamp}_{counter}{src.suffix}"
            counter += 1
        dest = candidate
    if dest.exists() and dest.resolve() == src.resolve():
        return str(dest.resolve())
    shutil.copy2(src_path, dest)
    return str(dest.resolve())


def _atomic_save(save_fn: Callable[[str], None], output_path: str) -> str:
    abs_out = Path(os.path.abspath(output_path))
    abs_out.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(
        dir=str(abs_out.parent),
        prefix=f".{abs_out.stem}.",
        suffix=f"{abs_out.suffix}.tmp",
    )
    os.close(fd)
    try:
        save_fn(tmp_name)
        os.replace(tmp_name, str(abs_out))
    except Exception:
        try:
            if os.path.exists(tmp_name):
                os.unlink(tmp_name)
        except OSError:
            pass
        raise
    return str(abs_out)


class OfficeAgent:
    PPT_THEMES = {
        "professional": {"background": (245, 248, 252), "accent": (0, 102, 204), "text": (30, 30, 30), "muted": (100, 116, 139)},
        "modern": {"background": (20, 24, 33), "accent": (0, 230, 180), "text": (240, 240, 245), "muted": (148, 163, 184)},
        "vibrant": {"background": (255, 252, 245), "accent": (235, 87, 51), "text": (35, 35, 40), "muted": (120, 113, 108)},
        "executive": {"background": (15, 23, 42), "accent": (212, 175, 55), "text": (241, 245, 249), "muted": (148, 163, 184)},
    }
    DOC_STYLES = {
        "professional": {
            "heading_font": "Arial",
            "body_font": "Calibri",
            "heading_color": (0, 102, 204),
            "body_color": (35, 35, 35),
        },
        "modern": {
            "heading_font": "Segoe UI",
            "body_font": "Segoe UI",
            "heading_color": (0, 180, 140),
            "body_color": (40, 40, 40),
        },
        "executive": {
            "heading_font": "Georgia",
            "body_font": "Calibri",
            "heading_color": (15, 23, 42),
            "body_color": (30, 41, 59),
        },
    }

    _CONTENT_TYPE_REPLACEMENTS = {
        ".dotx": (
            (
                "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
            ),
        ),
        ".docm": (
            (
                "application/vnd.openxmlformats-officedocument.wordprocessingml.template.macroEnabled.main+xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
            ),
            (
                "application/vnd.ms-word.document.macroEnabled.main+xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
            ),
        ),
        ".potx": (
            (
                "application/vnd.openxmlformats-officedocument.presentationml.template.main+xml",
                "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
            ),
        ),
        ".potm": (
            (
                "application/vnd.ms-powerpoint.template.macroEnabled.main+xml",
                "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
            ),
            (
                "application/vnd.openxmlformats-officedocument.presentationml.template.main+xml",
                "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
            ),
        ),
        ".pptm": (
            (
                "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml",
                "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
            ),
        ),
    }

    def __init__(self):
        self._template_cache_lock = threading.Lock()
        self._template_cache: OrderedDict[Tuple[str, int], bytes] = OrderedDict()
        self._template_cache_bytes: int = 0

    @staticmethod
    def _sanitize_xml_text(val: Any) -> str:
        if val is None:
            return ""
        return _XML_INVALID_RE.sub("", str(val))

    @staticmethod
    def _parse_int_level(val: Any, default: int = 1, min_val: int = 1, max_val: int = 4) -> int:
        if val is None or isinstance(val, bool):
            return default
        try:
            fval = float(val)
            if not math.isfinite(fval):
                return default
            return max(min_val, min(int(fval), max_val))
        except (TypeError, ValueError, OverflowError):
            return default

    @staticmethod
    def _is_safe_zip_member(name: str) -> bool:
        if not name or "\x00" in name or name.startswith(("/", "\\")):
            return False
        norm = name.replace("\\", "/")
        if PureWindowsPath(name).drive or PurePosixPath(norm).is_absolute():
            return False
        parts = PurePosixPath(norm).parts
        return ".." not in parts

    @classmethod
    def _validate_zip_archive(cls, source: Any, label: str = "") -> bool:
        try:
            with zipfile.ZipFile(source, "r") as zf:
                infos = zf.infolist()
                if len(infos) > MAX_TEMPLATE_ZIP_ENTRIES:
                    logger.warning(
                        "Plantilla rechazada por exceder el máximo de entradas ZIP (%d > %d): %s",
                        len(infos),
                        MAX_TEMPLATE_ZIP_ENTRIES,
                        label,
                    )
                    return False

                total_decompressed = 0
                for info in infos:
                    if not cls._is_safe_zip_member(info.filename):
                        logger.warning("Entrada ZIP insegura rechazada (%s): %s", info.filename, label)
                        return False
                    if info.file_size > MAX_TEMPLATE_DECOMPRESSED_BYTES:
                        logger.warning("Entrada ZIP excede el límite descomprimido: %s", info.filename)
                        return False
                    with zf.open(info, "r") as member_stream:
                        while True:
                            chunk = member_stream.read(65536)
                            if not chunk:
                                break
                            total_decompressed += len(chunk)
                            if total_decompressed > MAX_TEMPLATE_DECOMPRESSED_BYTES:
                                logger.warning(
                                    "Plantilla excede límite de descompresión (%d bytes): %s",
                                    MAX_TEMPLATE_DECOMPRESSED_BYTES,
                                    label,
                                )
                                return False
            return True
        except Exception as exc:
            logger.warning("Archivo ZIP de plantilla inválido '%s': %s", label, exc)
            return False

    def _evict_template_cache_locked(self) -> None:
        while self._template_cache and (
            len(self._template_cache) > MAX_TEMPLATE_CACHE_ENTRIES
            or self._template_cache_bytes > MAX_TEMPLATE_CACHE_BYTES
        ):
            _, evicted = self._template_cache.popitem(last=False)
            self._template_cache_bytes = max(0, self._template_cache_bytes - len(evicted))

    def _convert_office_template(self, template_path: str, ext_from: str, ext_to: str) -> Optional[io.BytesIO]:
        """Convierte en memoria una plantilla (.dotx/.potx/.docm/.potm/.pptm) a flujo editable BytesIO."""
        abs_path = os.path.abspath(template_path)
        if not os.path.isfile(abs_path):
            return None

        try:
            mtime_ns = os.stat(abs_path).st_mtime_ns
        except OSError:
            return None

        cache_key = (abs_path, mtime_ns)
        with self._template_cache_lock:
            cached_bytes = self._template_cache.get(cache_key)
            if cached_bytes is not None:
                self._template_cache.move_to_end(cache_key)
                return io.BytesIO(cached_bytes)

        ext = ext_from.lower()
        replacements = self._CONTENT_TYPE_REPLACEMENTS.get(ext, ())
        out_stream = io.BytesIO()

        try:
            with zipfile.ZipFile(abs_path, "r") as zip_in:
                infos = zip_in.infolist()
                if len(infos) > MAX_TEMPLATE_ZIP_ENTRIES:
                    logger.warning(
                        "Plantilla rechazada por exceder el máximo de entradas ZIP (%d > %d): %s",
                        len(infos),
                        MAX_TEMPLATE_ZIP_ENTRIES,
                        abs_path,
                    )
                    return None

                total_decompressed = 0
                with zipfile.ZipFile(out_stream, "w", zipfile.ZIP_DEFLATED) as zip_out:
                    for info in infos:
                        if not self._is_safe_zip_member(info.filename):
                            logger.warning("Entrada ZIP insegura rechazada (%s): %s", info.filename, abs_path)
                            return None
                        if info.file_size > MAX_TEMPLATE_DECOMPRESSED_BYTES:
                            logger.warning("Entrada ZIP excede el límite descomprimido: %s", info.filename)
                            return None

                        buf = bytearray()
                        with zip_in.open(info, "r") as member_stream:
                            while True:
                                chunk = member_stream.read(65536)
                                if not chunk:
                                    break
                                total_decompressed += len(chunk)
                                if total_decompressed > MAX_TEMPLATE_DECOMPRESSED_BYTES:
                                    logger.warning(
                                        "Plantilla excede límite de descompresión (%d bytes): %s",
                                        MAX_TEMPLATE_DECOMPRESSED_BYTES,
                                        abs_path,
                                    )
                                    return None
                                buf.extend(chunk)

                        data = bytes(buf)
                        if info.filename == "[Content_Types].xml" and replacements:
                            content = data.decode("utf-8", errors="replace")
                            for old_ct, new_ct in replacements:
                                content = content.replace(old_ct, new_ct)
                            data = content.encode("utf-8")
                        zip_out.writestr(info.filename, data)

            raw_bytes = out_stream.getvalue()
            if len(raw_bytes) <= MAX_TEMPLATE_CACHE_BYTES:
                with self._template_cache_lock:
                    old = self._template_cache.pop(cache_key, None)
                    if old is not None:
                        self._template_cache_bytes -= len(old)
                    self._template_cache[cache_key] = raw_bytes
                    self._template_cache_bytes += len(raw_bytes)
                    self._evict_template_cache_locked()
            return io.BytesIO(raw_bytes)
        except Exception as exc:
            logger.warning("No se pudo convertir plantilla '%s': %s", abs_path, exc)
            return None

    @staticmethod
    def _clear_pptx_slides(presentation: Any) -> None:
        sld_id_lst = presentation.slides._sldIdLst
        for sld_id in list(sld_id_lst):
            r_id = sld_id.rId
            presentation.part.drop_rel(r_id)
            sld_id_lst.remove(sld_id)

    @staticmethod
    def _clear_docx_body(document: Any) -> None:
        body = document.element.body
        for child in list(body):
            if not child.tag.endswith("sectPr"):
                body.remove(child)

        r_embed = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}embed"
        r_id = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}id"
        r_link = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}link"
        referenced_rids = set()

        def _collect_rids(elem: Any) -> None:
            if elem is None:
                return
            for node in elem.iter():
                for attr in (r_embed, r_id, r_link):
                    val = node.get(attr)
                    if val:
                        referenced_rids.add(val)

        _collect_rids(body)
        for section in getattr(document, "sections", ()):
            for hf_attr in (
                "header",
                "first_page_header",
                "even_page_header",
                "footer",
                "first_page_footer",
                "even_page_footer",
            ):
                hf = getattr(section, hf_attr, None)
                if hf is not None and not getattr(hf, "is_linked_to_previous", True):
                    _collect_rids(getattr(hf, "_element", None))

        for rid, rel in list(document.part.rels.items()):
            reltype = getattr(rel, "reltype", "") or ""
            if "relationships/image" in reltype and rid not in referenced_rids:
                del document.part.rels[rid]

    @staticmethod
    def _split_slide_text(title: str, body_text: str, max_lines: int = 8, max_chars: int = 650) -> List[Tuple[str, str]]:
        raw_lines: List[str] = []
        for raw_line in body_text.split("\n"):
            line = raw_line.rstrip()
            if not line.strip():
                continue
            if len(line) > max_chars:
                wrapped = textwrap.wrap(
                    line,
                    width=max_chars,
                    break_long_words=True,
                    break_on_hyphens=False,
                )
                raw_lines.extend(wrapped if wrapped else [line[:max_chars]])
            else:
                raw_lines.append(line)

        if not raw_lines:
            return [(title, "")]
        if len(raw_lines) <= max_lines and sum(len(l) for l in raw_lines) + len(raw_lines) - 1 <= max_chars:
            return [(title, "\n".join(raw_lines))]

        chunks: List[Tuple[str, str]] = []
        current: List[str] = []
        current_chars = 0
        for line in raw_lines:
            if current and (len(current) >= max_lines or current_chars + len(line) > max_chars):
                part_title = title if not chunks else f"{title} (cont.)"
                chunks.append((part_title, "\n".join(current)))
                current = [line]
                current_chars = len(line)
            else:
                current.append(line)
                current_chars += len(line) + 1
        if current:
            part_title = title if not chunks else f"{title} (cont.)"
            chunks.append((part_title, "\n".join(current)))
        return chunks

    @classmethod
    def _append_pptx_inline_runs(
        cls,
        p: Any,
        clean_line: str,
        font_size_pt: Optional[int],
        text_rgb: Optional[Tuple[int, int, int]],
    ) -> None:
        from pptx.util import Pt
        from pptx.dml.color import RGBColor

        def _emit_run(txt: str, bold: bool = False, italic: bool = False, is_code: bool = False) -> None:
            if not txt:
                return
            run = p.add_run()
            run.text = cls._sanitize_xml_text(txt)
            if bold:
                run.font.bold = True
            if italic:
                run.font.italic = True
            if is_code:
                run.font.name = "Consolas"
            if font_size_pt is not None:
                run.font.size = Pt(font_size_pt)
            if text_rgb is not None:
                run.font.color.rgb = RGBColor(*text_rgb)

        parts = _INLINE_MD_RE.split(clean_line)
        for part in parts:
            if not part:
                continue
            if part.startswith("***") and part.endswith("***") and len(part) > 6:
                for sub in _INLINE_CODE_RE.split(part[3:-3]):
                    if not sub:
                        continue
                    if sub.startswith("`") and sub.endswith("`") and len(sub) > 2:
                        _emit_run(sub[1:-1], bold=True, italic=True, is_code=True)
                    else:
                        _emit_run(sub, bold=True, italic=True)
            elif part.startswith("**") and part.endswith("**") and len(part) > 4:
                for sub in _INLINE_CODE_RE.split(part[2:-2]):
                    if not sub:
                        continue
                    if sub.startswith("`") and sub.endswith("`") and len(sub) > 2:
                        _emit_run(sub[1:-1], bold=True, is_code=True)
                    else:
                        _emit_run(sub, bold=True)
            elif part.startswith("*") and part.endswith("*") and len(part) > 2:
                for sub in _INLINE_CODE_RE.split(part[1:-1]):
                    if not sub:
                        continue
                    if sub.startswith("`") and sub.endswith("`") and len(sub) > 2:
                        _emit_run(sub[1:-1], italic=True, is_code=True)
                    else:
                        _emit_run(sub, italic=True)
            elif part.startswith("`") and part.endswith("`") and len(part) > 2:
                _emit_run(part[1:-1], is_code=True)
            else:
                _emit_run(part)

    @classmethod
    def _write_pptx_formatted_lines(
        cls,
        tf: Any,
        lines: Sequence[str],
        font_size_pt: Optional[int],
        text_rgb: Optional[Tuple[int, int, int]],
    ) -> None:
        tf.word_wrap = True
        tf.text = ""
        first = True
        for raw_line in lines:
            sanitized_raw = cls._sanitize_xml_text(raw_line)
            stripped = sanitized_raw.strip()
            if not stripped:
                continue
            p = tf.paragraphs[0] if first else tf.add_paragraph()
            first = False

            expanded = sanitized_raw.expandtabs(2)
            indent = len(expanded) - len(expanded.lstrip(" "))

            # Detectar viñetas markdown (incluyendo + y sub-viñetas indentadas)
            bullet_match = re.match(r"^([-*+•])\s+(.+)$", stripped)
            if bullet_match:
                clean_line = "• " + bullet_match.group(2).strip()
                p.level = min(indent // 2, 4) if indent > 0 else 0
            else:
                clean_line = stripped

            cls._append_pptx_inline_runs(p, clean_line, font_size_pt, text_rgb)

    @staticmethod
    def validate_image_path(raw_path: Any) -> Path:
        """Valida que la ruta de imagen local sea segura, regular, permitida y <= 15 MB."""
        if raw_path is None or isinstance(raw_path, bool) or not isinstance(raw_path, (str, os.PathLike)):
            raise ValueError("Invalid image_path: expected a non-empty file path string")
        path_str = os.fspath(raw_path)
        if not isinstance(path_str, str) or not path_str.strip():
            raise ValueError("Invalid image_path: path must not be empty")
        if "\x00" in path_str:
            raise ValueError("Invalid image_path: null bytes are not allowed")

        candidate = Path(path_str).expanduser()
        ext = candidate.suffix.lower()
        if ext not in ALLOWED_IMAGE_EXTENSIONS:
            raise ValueError(
                f"Unsupported image extension '{ext}'. Allowed: {sorted(ALLOWED_IMAGE_EXTENSIONS)}"
            )

        if not candidate.exists():
            raise ValueError(f"Image file does not exist: {candidate}")
        resolved = candidate.resolve()
        if not resolved.is_file():
            raise ValueError(f"Image path is not a regular file: {candidate}")

        size = resolved.stat().st_size
        if size <= 0:
            raise ValueError(f"Image file is empty: {candidate}")
        if size > MAX_IMAGE_BYTES:
            raise ValueError(
                f"Image file exceeds 15 MB limit ({size} bytes > {MAX_IMAGE_BYTES}): {candidate}"
            )
        return resolved

    @staticmethod
    def _prepare_office_image(img_path: Path) -> Tuple[Any, Optional[Tuple[int, int]]]:
        """Devuelve fuente compatible con python-docx/python-pptx y dimensiones (w, h) en px."""
        ext = img_path.suffix.lower()
        dims: Optional[Tuple[int, int]] = None
        try:
            from PIL import Image

            with Image.open(img_path) as im:
                dims = im.size
                if ext == ".webp":
                    buf = io.BytesIO()
                    converted = im.convert("RGBA") if im.mode in ("P", "LA") else im
                    converted.save(buf, format="PNG")
                    buf.seek(0)
                    return buf, dims
        except ImportError:
            if ext == ".webp":
                raise ValueError("Pillow is required to embed .webp images")
        except Exception as exc:
            raise ValueError(f"Invalid or unreadable image file '{img_path}': {exc}") from exc

        return str(img_path), dims

    @staticmethod
    def _resolve_slide_layout(slide_data: Dict[str, Any]) -> int:
        raw = slide_data.get("layout")
        if raw is not None and not isinstance(raw, bool):
            try:
                fval = float(raw)
                if math.isfinite(fval):
                    return int(fval)
            except (TypeError, ValueError, OverflowError):
                if isinstance(raw, str):
                    low = raw.strip().lower()
                    if low in ("title", "cover", "portada"):
                        return 0
                    if low in ("content", "title_and_content", "body"):
                        return 1
        return 0 if slide_data.get("type") == "title" else 1

    @classmethod
    def _resolve_slide_body(cls, slide_data: Dict[str, Any]) -> str:
        raw_body = slide_data.get("text")
        if raw_body is None or raw_body == "":
            raw_body = slide_data.get("content")
        if raw_body is None or raw_body == "":
            raw_body = slide_data.get("body")
        if raw_body is None or raw_body == "":
            bullets = slide_data.get("bullets")
            if isinstance(bullets, (list, tuple)):
                raw_body = "\n".join(
                    f"- {cls._sanitize_xml_text(b).strip()}"
                    for b in bullets
                    if cls._sanitize_xml_text(b).strip()
                )
            elif bullets is not None:
                raw_body = cls._sanitize_xml_text(bullets)
        if raw_body is None:
            return ""
        if isinstance(raw_body, (list, tuple)):
            return "\n".join(
                f"- {cls._sanitize_xml_text(b).strip()}"
                for b in raw_body
                if cls._sanitize_xml_text(b).strip()
            )
        return cls._sanitize_xml_text(raw_body)

    def _resolve_template_source(
        self,
        template_path: Any,
        template_exts: Tuple[str, ...],
        ext_to: str,
    ) -> Optional[Any]:
        if template_path is None:
            return None
        if hasattr(template_path, "read"):
            if hasattr(template_path, "seek"):
                template_path.seek(0)
            if not self._validate_zip_archive(template_path, "<stream>"):
                return None
            if hasattr(template_path, "seek"):
                template_path.seek(0)
            return template_path
        path_str = os.fspath(template_path)
        if not path_str or not os.path.isfile(path_str):
            return None
        ext = Path(path_str).suffix.lower()
        if ext in template_exts:
            return self._convert_office_template(path_str, ext, ext_to)
        if ext == ext_to:
            if not self._validate_zip_archive(path_str, path_str):
                return None
            return path_str
        return None

    def create_powerpoint(
        self,
        output_path: str,
        slides_data: List[Dict[str, Any]],
        template_path: Optional[Any] = None,
        theme: str = "professional",
        save_backup: bool = True,
        auto_split: bool = True,
    ) -> Dict[str, Any]:
        from pptx import Presentation
        from pptx.util import Inches, Pt
        from pptx.dml.color import RGBColor
        from pptx.enum.shapes import MSO_SHAPE, PP_PLACEHOLDER
        from pptx.enum.text import PP_ALIGN

        _ensure_dirs()
        has_template = False

        source = self._resolve_template_source(template_path, (".potx", ".potm", ".pptm"), ".pptx")
        if source is not None:
            try:
                presentation = Presentation(source)
                self._clear_pptx_slides(presentation)
                has_template = True
            except Exception as exc:
                logger.warning("No se pudo abrir plantilla PowerPoint '%s'; usando presentación por defecto: %s", template_path, exc)
                presentation = Presentation()
                has_template = False
        else:
            presentation = Presentation()

        if not has_template:
            presentation.slide_width = Inches(_DEFAULT_SLIDE_WIDTH_INCHES)
            presentation.slide_height = Inches(_DEFAULT_SLIDE_HEIGHT_INCHES)

        colors = self.PPT_THEMES.get(theme, self.PPT_THEMES["professional"])

        # Coerción defensiva de slides y expansión opcional por desbordamiento
        expanded_slides: List[Dict[str, Any]] = []
        for raw_slide in (slides_data or []):
            if isinstance(raw_slide, str):
                if not raw_slide.strip():
                    continue
                s: Dict[str, Any] = {"title": "", "text": raw_slide}
            elif isinstance(raw_slide, dict):
                s = raw_slide
            else:
                continue

            layout_idx = self._resolve_slide_layout(s)
            body_text = self._resolve_slide_body(s)
            title = self._sanitize_xml_text(s.get("title") or "")
            if auto_split and body_text and layout_idx != 0:
                chunks = self._split_slide_text(title, body_text)
                for idx, (chunk_title, chunk_body) in enumerate(chunks):
                    item = dict(s)
                    item["_resolved_layout"] = layout_idx
                    item["_resolved_body"] = chunk_body
                    item["title"] = chunk_title
                    if idx > 0:
                        item.pop("subtitle", None)
                        item.pop("notes", None)
                        item.pop("image_path", None)
                        item.pop("image_position", None)
                    expanded_slides.append(item)
            else:
                item = dict(s)
                item["_resolved_layout"] = layout_idx
                item["_resolved_body"] = body_text
                item["title"] = title
                expanded_slides.append(item)

        for slide_idx, slide_data in enumerate(expanded_slides):
            raw_img = slide_data.get("image_path")
            has_image = raw_img is not None and str(raw_img).strip() != ""
            validated_img_path = self.validate_image_path(raw_img) if has_image else None

            max_layout = len(presentation.slide_layouts) - 1
            if max_layout < 0:
                continue
            raw_layout = slide_data["_resolved_layout"]
            if raw_layout < 0:
                clamped_layout = 0
            elif raw_layout > max_layout:
                clamped_layout = min(1, max_layout)
            else:
                clamped_layout = raw_layout
            layout = presentation.slide_layouts[clamped_layout]
            slide = presentation.slides.add_slide(layout)

            sw = presentation.slide_width or Inches(_DEFAULT_SLIDE_WIDTH_INCHES)
            sh = presentation.slide_height or Inches(_DEFAULT_SLIDE_HEIGHT_INCHES)

            # Solo aplicar fondo sólido del tema si no hay plantilla (o si se fuerza explícitamente)
            if not has_template or slide_data.get("force_theme"):
                try:
                    fill = slide.background.fill
                    fill.solid()
                    fill.fore_color.rgb = RGBColor(*colors["background"])
                except Exception:
                    pass

            if not has_template:
                try:
                    bar = slide.shapes.add_shape(MSO_SHAPE.RECTANGLE, 0, 0, sw, Inches(0.12))
                    bar.fill.solid()
                    bar.fill.fore_color.rgb = RGBColor(*colors["accent"])
                    bar.line.fill.background()
                except Exception:
                    pass

            # 1. Título
            title_shape = slide.shapes.title
            title_text = slide_data["title"]
            if title_text and title_shape:
                title_shape.text = title_text
                if not has_template:
                    try:
                        for p in title_shape.text_frame.paragraphs:
                            for run in p.runs:
                                run.font.size = Pt(32)
                                run.font.bold = True
                                run.font.color.rgb = RGBColor(*colors["accent"])
                    except Exception:
                        pass

            # 2. Subtítulo por tipo de placeholder (con fallback en layout == 0)
            subtitle_text = self._sanitize_xml_text(slide_data.get("subtitle") or "")
            subtitle_shape = None
            non_body_ph_types = {
                PP_PLACEHOLDER.DATE,
                PP_PLACEHOLDER.FOOTER,
                PP_PLACEHOLDER.SLIDE_NUMBER,
                PP_PLACEHOLDER.TITLE,
                PP_PLACEHOLDER.CENTER_TITLE,
            }
            if subtitle_text:
                for ph in slide.placeholders:
                    if ph == title_shape:
                        continue
                    if ph.placeholder_format.type == PP_PLACEHOLDER.SUBTITLE:
                        subtitle_shape = ph
                        break
                if subtitle_shape is None and raw_layout == 0:
                    for ph in slide.placeholders:
                        if ph == title_shape or not hasattr(ph, "text_frame"):
                            continue
                        if ph.placeholder_format.type not in non_body_ph_types:
                            subtitle_shape = ph
                            break
                if subtitle_shape is not None and hasattr(subtitle_shape, "text_frame"):
                    subtitle_shape.text = subtitle_text
                    if not has_template and raw_layout == 0:
                        try:
                            sub_rgb = colors.get("muted", colors["text"])
                            for p in subtitle_shape.text_frame.paragraphs:
                                for run in p.runs:
                                    run.font.size = Pt(20)
                                    run.font.color.rgb = RGBColor(*sub_rgb)
                        except Exception:
                            pass

            # 3. Cuerpo por tipo de placeholder (ignorando DATE, FOOTER, SLIDE_NUMBER)
            body_text = slide_data["_resolved_body"]
            if raw_layout == 0 and not subtitle_text and body_text and not has_image:
                sub_ph = None
                has_dedicated_body = any(
                    ph not in (title_shape,)
                    and ph.placeholder_format.type in {PP_PLACEHOLDER.BODY, PP_PLACEHOLDER.OBJECT}
                    for ph in slide.placeholders
                )
                if not has_dedicated_body:
                    for ph in slide.placeholders:
                        if ph != title_shape and ph.placeholder_format.type == PP_PLACEHOLDER.SUBTITLE:
                            sub_ph = ph
                            break
                    if sub_ph is not None and hasattr(sub_ph, "text_frame"):
                        sub_ph.text = body_text
                        if not has_template:
                            try:
                                sub_rgb = colors.get("muted", colors["text"])
                                for p in sub_ph.text_frame.paragraphs:
                                    for run in p.runs:
                                        run.font.size = Pt(20)
                                        run.font.color.rgb = RGBColor(*sub_rgb)
                            except Exception:
                                pass
                        body_text = ""

            pos = str(slide_data.get("image_position") or "right").strip().lower()
            if pos not in ("left", "right", "center"):
                pos = "right"

            body_bottom_for_center = int(sh * 0.44)
            if body_text:
                body_shape = None
                preferred_types = {PP_PLACEHOLDER.BODY, PP_PLACEHOLDER.OBJECT}
                ignored_types = {
                    PP_PLACEHOLDER.DATE,
                    PP_PLACEHOLDER.FOOTER,
                    PP_PLACEHOLDER.SLIDE_NUMBER,
                    PP_PLACEHOLDER.TITLE,
                    PP_PLACEHOLDER.CENTER_TITLE,
                    PP_PLACEHOLDER.SUBTITLE,
                }
                for ph in slide.placeholders:
                    if ph in (title_shape, subtitle_shape):
                        continue
                    if ph.placeholder_format.type in preferred_types:
                        body_shape = ph
                        break
                if body_shape is None:
                    for ph in slide.placeholders:
                        if ph in (title_shape, subtitle_shape):
                            continue
                        if ph.placeholder_format.type not in ignored_types:
                            body_shape = ph
                            break

                lines = body_text.split("\n")
                font_pt = None if has_template else 18
                text_rgb = None if has_template else colors["text"]

                if body_shape is not None and hasattr(body_shape, "text_frame"):
                    if has_image:
                        orig_left = body_shape.left
                        orig_top = body_shape.top
                        orig_width = body_shape.width
                        orig_height = body_shape.height
                        left_val = orig_left if orig_left is not None else int(sw * 0.06)
                        top_val = orig_top if orig_top is not None else int(sh * 0.22)
                        height_val = orig_height if orig_height is not None else int(sh * 0.64)
                        width_val = orig_width if orig_width is not None else int(sw * 0.84)

                        if pos == "left":
                            min_left = int(sw * 0.52)
                            max_right = int(sw * 0.94)
                            if left_val < min_left:
                                left_val = min_left
                            if left_val + width_val > max_right:
                                width_val = max(int(sw * 0.20), max_right - left_val)
                        elif pos == "center":
                            max_right = int(sw * 0.94)
                            if left_val + width_val > max_right:
                                width_val = max(int(sw * 0.30), max_right - left_val)
                            top_val = orig_top if orig_top is not None else int(sh * 0.18)
                            height_val = min(height_val, int(sh * 0.25))
                            body_bottom_for_center = top_val + height_val
                        else:
                            # pos == "right": imagen a la derecha (>= 0.52*sw), texto a la izquierda (<= 0.49*sw).
                            # Preservar orig_left en plantillas con barra lateral (como Madison *.potx) cuando 0.15*sw <= orig_left <= 0.30*sw.
                            max_right = int(sw * 0.49)
                            has_sidebar_margin = orig_left is not None and int(sw * 0.15) <= orig_left <= int(sw * 0.30)
                            if has_sidebar_margin:
                                left_val = orig_left
                                if left_val + width_val > max_right:
                                    width_val = max(int(sw * 0.18), max_right - left_val)
                            else:
                                if left_val + int(sw * 0.32) > max_right:
                                    left_val = int(sw * 0.06)
                                if left_val + width_val > max_right:
                                    width_val = max(int(sw * 0.25), max_right - left_val)

                        # Set all four geometry attributes so layout-inherited heights are not zeroed.
                        body_shape.left = left_val
                        body_shape.top = top_val
                        body_shape.width = width_val
                        body_shape.height = height_val
                    self._write_pptx_formatted_lines(body_shape.text_frame, lines, font_pt, text_rgb)
                else:
                    if has_image and pos == "left":
                        box_left = int(sw * 0.52)
                        box_top = int(sh * 0.24)
                        box_width = int(sw * 0.42)
                        box_height = int(sh * 0.66)
                    elif has_image and pos == "center":
                        box_left = int(sw * 0.08)
                        box_top = int(sh * 0.18)
                        box_width = int(sw * 0.84)
                        box_height = int(sh * 0.25)
                        body_bottom_for_center = box_top + box_height
                    elif has_image:
                        box_left = int(sw * 0.06)
                        box_top = int(sh * 0.24)
                        box_width = int(sw * 0.43)
                        box_height = int(sh * 0.66)
                    else:
                        box_left = int(sw * 0.08)
                        box_top = int(sh * 0.24)
                        box_width = int(sw * 0.84)
                        box_height = int(sh * 0.66)
                    tx_box = slide.shapes.add_textbox(box_left, box_top, box_width, box_height)
                    self._write_pptx_formatted_lines(tx_box.text_frame, lines, font_pt, text_rgb)

            # 3b. Imagen local segura posicionada según image_position ("left", "right", "center")
            if validated_img_path is not None:
                if pos == "center" and not body_text:
                    area_left = int(sw * 0.15)
                    area_width = int(sw * 0.70)
                    area_top = int(sh * 0.22)
                    area_height = int(sh * 0.64)
                elif pos == "center":
                    area_left = int(sw * 0.20)
                    area_width = int(sw * 0.60)
                    area_top = body_bottom_for_center + int(sh * 0.03)
                    area_height = max(int(sh * 0.28), int(sh * 0.90) - area_top)
                elif pos == "left":
                    area_left = int(sw * 0.06)
                    area_width = int(sw * 0.42)
                    area_top = int(sh * 0.22)
                    area_height = int(sh * 0.64)
                else:
                    area_left = int(sw * 0.52)
                    area_width = int(sw * 0.42)
                    area_top = int(sh * 0.22)
                    area_height = int(sh * 0.64)

                pic_source, dims = self._prepare_office_image(validated_img_path)
                if dims and dims[0] > 0 and dims[1] > 0:
                    px_w, px_h = dims
                    scale = min(area_width / px_w, area_height / px_h)
                    pic_w = max(1, int(px_w * scale))
                    pic_h = max(1, int(px_h * scale))
                    pic_left = area_left + (area_width - pic_w) // 2
                    pic_top = area_top + (area_height - pic_h) // 2
                    slide.shapes.add_picture(pic_source, pic_left, pic_top, width=pic_w, height=pic_h)
                else:
                    slide.shapes.add_picture(pic_source, area_left, area_top, width=area_width)

            # 4. Notas del orador opcionales
            notes_text = self._sanitize_xml_text(slide_data.get("notes") or "")
            if notes_text:
                try:
                    slide.notes_slide.notes_text_frame.text = notes_text
                except Exception:
                    pass

            if not has_template and slide_idx > 0:
                try:
                    footer_box = slide.shapes.add_textbox(
                        Inches(0.6),
                        sh - Inches(0.45),
                        sw - Inches(1.2),
                        Inches(0.32),
                    )
                    tf = footer_box.text_frame
                    tf.word_wrap = False
                    p = tf.paragraphs[0]
                    p.alignment = PP_ALIGN.RIGHT
                    run = p.add_run()
                    run.text = f"Kofu AI  |  {slide_idx + 1} / {len(expanded_slides)}"
                    run.font.size = Pt(10)
                    run.font.color.rgb = RGBColor(*colors.get("muted", colors["text"]))
                except Exception:
                    pass

        abs_output = _atomic_save(presentation.save, output_path)
        backup_path = _save_backup(abs_output) if save_backup else None
        return {"file_path": abs_output, "backup_path": backup_path}

    @classmethod
    def _find_style(cls, document: Any, candidate_styles: Sequence[str], style_type: Any = None) -> Optional[Any]:
        cache: Optional[Dict[Any, Dict[str, Any]]] = getattr(document, "_kofu_style_cache", None)
        if cache is None:
            cache = {}
            try:
                setattr(document, "_kofu_style_cache", cache)
            except Exception:
                cache = None

        by_name = cache.get(style_type) if cache is not None else None
        if by_name is None:
            by_name = {}
            for st in document.styles:
                if style_type is not None and getattr(st, "type", None) != style_type:
                    continue
                raw_names = (
                    getattr(st, "name", None),
                    getattr(getattr(st, "_element", None), "name_val", None),
                )
                for raw in raw_names:
                    if raw:
                        key = str(raw).strip().lower()
                        by_name.setdefault(key, st)
            if cache is not None:
                cache[style_type] = by_name

        for cand in candidate_styles:
            if not cand:
                continue
            key = str(cand).strip().lower()
            if key in by_name:
                return by_name[key]
            try:
                st = document.styles[cand]
                if style_type is None or getattr(st, "type", None) == style_type:
                    by_name[key] = st
                    return st
            except Exception:
                continue
        return None

    @classmethod
    def _has_style(cls, document: Any, style_name: str, style_type: Any = None) -> bool:
        return cls._find_style(document, (style_name,), style_type=style_type) is not None

    @classmethod
    def _add_styled_paragraph(cls, document: Any, text: str = "", candidate_styles: Sequence[str] = ()) -> Any:
        from docx.enum.style import WD_STYLE_TYPE

        matched = cls._find_style(document, candidate_styles, style_type=WD_STYLE_TYPE.PARAGRAPH)
        p = document.add_paragraph(cls._sanitize_xml_text(text))
        if matched is not None:
            try:
                p.style = matched
            except Exception:
                pass
        return p

    @classmethod
    def _add_heading_paragraph(cls, document: Any, text: str, level: int) -> Tuple[Any, bool]:
        from docx.enum.style import WD_STYLE_TYPE
        from docx.shared import Pt

        if level <= 0:
            candidates: Tuple[str, ...] = ("Title", "Título", "Heading 0", "Heading 1", "heading 1", "Título 1")
        else:
            candidates = (
                f"Heading {level}",
                f"heading {level}",
                f"Título {level}",
                f"Titulo {level}",
            )

        matched = cls._find_style(document, candidates, style_type=WD_STYLE_TYPE.PARAGRAPH)
        p = document.add_paragraph(cls._sanitize_xml_text(text))
        if matched is not None:
            try:
                p.style = matched
                return p, True
            except Exception:
                pass

        for run in p.runs:
            run.bold = True
            run.font.size = Pt({0: 24, 1: 22, 2: 17, 3: 14}.get(level, 12))
        return p, False

    @classmethod
    def _append_inline_runs(
        cls,
        paragraph: Any,
        text: str,
        font_name: Optional[str] = None,
        font_size_pt: Optional[int] = None,
        color_rgb: Optional[Tuple[int, int, int]] = None,
    ) -> None:
        from docx.shared import Pt, RGBColor

        clean = cls._sanitize_xml_text(text)

        def _emit_run(txt: str, bold: bool = False, italic: bool = False, is_code: bool = False) -> None:
            if not txt:
                return
            run = paragraph.add_run()
            run.text = txt
            if bold:
                run.bold = True
            if italic:
                run.italic = True
            if is_code:
                run.font.name = "Consolas"
            elif font_name:
                run.font.name = font_name
            if font_size_pt is not None:
                run.font.size = Pt(font_size_pt)
            if color_rgb is not None:
                run.font.color.rgb = RGBColor(*color_rgb)

        parts = _INLINE_MD_RE.split(clean)
        for part in parts:
            if not part:
                continue
            if part.startswith("***") and part.endswith("***") and len(part) > 6:
                for sub in _INLINE_CODE_RE.split(part[3:-3]):
                    if not sub:
                        continue
                    if sub.startswith("`") and sub.endswith("`") and len(sub) > 2:
                        _emit_run(sub[1:-1], bold=True, italic=True, is_code=True)
                    else:
                        _emit_run(sub, bold=True, italic=True)
            elif part.startswith("**") and part.endswith("**") and len(part) > 4:
                for sub in _INLINE_CODE_RE.split(part[2:-2]):
                    if not sub:
                        continue
                    if sub.startswith("`") and sub.endswith("`") and len(sub) > 2:
                        _emit_run(sub[1:-1], bold=True, is_code=True)
                    else:
                        _emit_run(sub, bold=True)
            elif part.startswith("*") and part.endswith("*") and len(part) > 2:
                for sub in _INLINE_CODE_RE.split(part[1:-1]):
                    if not sub:
                        continue
                    if sub.startswith("`") and sub.endswith("`") and len(sub) > 2:
                        _emit_run(sub[1:-1], italic=True, is_code=True)
                    else:
                        _emit_run(sub, italic=True)
            elif part.startswith("`") and part.endswith("`") and len(part) > 2:
                _emit_run(part[1:-1], is_code=True)
            else:
                _emit_run(part)

    @classmethod
    def _apply_fallback_table_borders(cls, table: Any) -> None:
        from docx.oxml import OxmlElement
        from docx.oxml.ns import qn

        tblPr = table._tbl.tblPr
        if tblPr is None:
            tblPr = OxmlElement("w:tblPr")
            table._tbl.insert(0, tblPr)
        existing = tblPr.find(qn("w:tblBorders"))
        if existing is not None:
            tblPr.remove(existing)
        borders = OxmlElement("w:tblBorders")
        for edge in ("top", "left", "bottom", "right", "insideH", "insideV"):
            el = OxmlElement(f"w:{edge}")
            el.set(qn("w:val"), "single")
            el.set(qn("w:sz"), "4")
            el.set(qn("w:space"), "0")
            el.set(qn("w:color"), "CBD5E1")
            borders.append(el)
        tblPr.append(borders)

    @classmethod
    def _add_table_to_doc(
        cls,
        document: Any,
        rows: List[List[str]],
        body_font: Optional[str],
        heading_color: Optional[Tuple[int, int, int]],
    ) -> None:
        from docx.enum.style import WD_STYLE_TYPE

        if not rows:
            return
        max_cols = max((len(r) for r in rows), default=0)
        if max_cols <= 0:
            return

        table = document.add_table(rows=len(rows), cols=max_cols)
        table_style = cls._find_style(document, ("Table Grid",), style_type=WD_STYLE_TYPE.TABLE)
        applied_style = False
        if table_style is not None:
            try:
                table.style = table_style
                applied_style = True
            except Exception:
                applied_style = False
        if not applied_style:
            cls._apply_fallback_table_borders(table)

        for i, row in enumerate(rows):
            for j in range(max_cols):
                raw_cell = row[j] if j < len(row) else ""
                val = "" if raw_cell is None else cls._sanitize_xml_text(raw_cell)
                cell = table.rows[i].cells[j]
                cell.text = ""
                p = cell.paragraphs[0]
                cls._append_inline_runs(
                    p,
                    val,
                    font_name=body_font,
                    font_size_pt=10 if body_font else None,
                    color_rgb=heading_color if (i == 0 and heading_color) else None,
                )
                if i == 0:
                    for r in p.runs:
                        r.bold = True

    @staticmethod
    def _parse_md_table_row(line: str) -> List[str]:
        stripped = line.strip()
        stripped = re.sub(r"^\|", "", stripped)
        stripped = re.sub(r"(?<!\\)\|$", "", stripped)
        cells = re.split(r"(?<!\\)\|", stripped)
        return [cell.replace("\\|", "|").strip() for cell in cells]

    @staticmethod
    def _is_md_table_sep(line: str) -> bool:
        stripped = line.strip()
        if "|" not in stripped:
            return False
        return bool(re.match(r"^\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?$", stripped))

    def _append_markdown_block(
        self,
        document: Any,
        text: str,
        has_template: bool,
        doc_style: Dict[str, Any],
        alignment: Any,
    ) -> None:
        from docx.enum.style import WD_STYLE_TYPE
        from docx.shared import Inches, Pt, RGBColor

        h_font = None if has_template else doc_style["heading_font"]
        b_font = None if has_template else doc_style["body_font"]
        h_color = None if has_template else doc_style["heading_color"]
        b_color = None if has_template else doc_style["body_color"]

        lines = self._sanitize_xml_text(text).splitlines()
        i = 0
        while i < len(lines):
            raw = lines[i]
            stripped = raw.strip()

            if not stripped:
                i += 1
                continue

            # 1. Bloque de código ```
            if stripped.startswith("```"):
                code_lines: List[str] = []
                i += 1
                while i < len(lines) and not lines[i].strip().startswith("```"):
                    code_lines.append(lines[i])
                    i += 1
                i += 1  # cerrar ```
                p = document.add_paragraph()
                p.paragraph_format.left_indent = Inches(0.3)
                run = p.add_run(self._sanitize_xml_text("\n".join(code_lines)))
                run.font.name = "Consolas"
                run.font.size = Pt(9.5)
                continue

            # 2. Tabla Markdown (incluyendo 1 columna)
            if "|" in stripped and i + 1 < len(lines) and self._is_md_table_sep(lines[i + 1]):
                table_rows = [self._parse_md_table_row(stripped)]
                i += 2  # saltar header + separador
                while i < len(lines) and "|" in lines[i].strip() and lines[i].strip():
                    table_rows.append(self._parse_md_table_row(lines[i]))
                    i += 1
                self._add_table_to_doc(document, table_rows, b_font, h_color)
                continue

            # 3. Encabezados # (requiere espacio tras los #)
            heading_match = re.match(r"^(#{1,4})\s+(.+)$", stripped)
            if heading_match:
                level = len(heading_match.group(1))
                clean_text = heading_match.group(2).strip()
                heading, _ = self._add_heading_paragraph(document, clean_text, level)
                if not has_template:
                    for run in heading.runs:
                        run.font.name = h_font
                        run.font.color.rgb = RGBColor(*h_color)
                i += 1
                continue

            # 4. Cita / Blockquote >
            if stripped.startswith(">"):
                quote_text = stripped.lstrip(">").strip()
                p = self._add_styled_paragraph(document, "", ("Quote", "Intense Quote"))
                p.paragraph_format.left_indent = Inches(0.35)
                self._append_inline_runs(
                    p,
                    quote_text,
                    font_name=b_font,
                    font_size_pt=10.5 if not has_template else None,
                    color_rgb=b_color,
                )
                for r in p.runs:
                    r.italic = True
                i += 1
                continue

            # 5. Lista con viñetas
            bullet_match = re.match(r"^[-*+•]\s+(.*)$", stripped)
            if bullet_match:
                item_text = bullet_match.group(1).strip()
                bullet_style = self._find_style(
                    document, ("List Bullet", "Lista con viñetas"), style_type=WD_STYLE_TYPE.PARAGRAPH
                )
                p = document.add_paragraph("")
                if bullet_style is not None:
                    p.style = bullet_style
                else:
                    item_text = f"• {item_text}"
                    p.paragraph_format.left_indent = Inches(0.25)
                self._append_inline_runs(
                    p,
                    item_text,
                    font_name=b_font,
                    font_size_pt=11 if not has_template else None,
                    color_rgb=b_color,
                )
                i += 1
                continue

            # 6. Lista numerada
            num_match = re.match(r"^(\d+)[.)]\s+(.*)$", stripped)
            if num_match:
                num_prefix, item_text = num_match.group(1), num_match.group(2).strip()
                num_style = self._find_style(
                    document, ("List Number", "Lista numerada"), style_type=WD_STYLE_TYPE.PARAGRAPH
                )
                p = document.add_paragraph("")
                if num_style is not None:
                    p.style = num_style
                else:
                    item_text = f"{num_prefix}. {item_text}"
                    p.paragraph_format.left_indent = Inches(0.25)
                self._append_inline_runs(
                    p,
                    item_text,
                    font_name=b_font,
                    font_size_pt=11 if not has_template else None,
                    color_rgb=b_color,
                )
                i += 1
                continue

            # 7. Párrafo normal
            p = document.add_paragraph()
            p.alignment = alignment
            self._append_inline_runs(
                p,
                stripped,
                font_name=b_font,
                font_size_pt=11 if not has_template else None,
                color_rgb=b_color,
            )
            i += 1

    def _add_docx_image_block(
        self,
        document: Any,
        raw_img_path: Any,
        caption: Any,
        width_inches: Any,
        has_template: bool,
        doc_style: Dict[str, Any],
    ) -> None:
        from docx.shared import Inches, Pt, RGBColor
        from docx.enum.text import WD_ALIGN_PARAGRAPH

        img_path = self.validate_image_path(raw_img_path)
        pic_source, _ = self._prepare_office_image(img_path)
        try:
            if width_inches is not None and not isinstance(width_inches, bool):
                w = float(width_inches)
            else:
                w = 5.5
        except (TypeError, ValueError):
            w = 5.5
        if not math.isfinite(w):
            w = 5.5
        w = max(0.5, min(w, 7.0))

        document.add_picture(pic_source, width=Inches(w))
        if document.paragraphs:
            document.paragraphs[-1].alignment = WD_ALIGN_PARAGRAPH.CENTER

        clean_caption = self._sanitize_xml_text(caption).strip()
        if clean_caption:
            cap_p = document.add_paragraph()
            cap_p.alignment = WD_ALIGN_PARAGRAPH.CENTER
            cap_run = cap_p.add_run(clean_caption)
            cap_run.italic = True
            if not has_template:
                cap_run.font.name = doc_style["body_font"]
                cap_run.font.size = Pt(9.5)
                cap_run.font.color.rgb = RGBColor(100, 116, 139)

    @staticmethod
    def _resolve_alignment(raw_align: Any) -> Any:
        from docx.enum.text import WD_ALIGN_PARAGRAPH

        align_map = {
            "left": WD_ALIGN_PARAGRAPH.LEFT,
            "center": WD_ALIGN_PARAGRAPH.CENTER,
            "centre": WD_ALIGN_PARAGRAPH.CENTER,
            "right": WD_ALIGN_PARAGRAPH.RIGHT,
            "justify": WD_ALIGN_PARAGRAPH.JUSTIFY,
            "justified": WD_ALIGN_PARAGRAPH.JUSTIFY,
        }
        if isinstance(raw_align, str):
            return align_map.get(raw_align.strip().lower(), WD_ALIGN_PARAGRAPH.JUSTIFY)
        if isinstance(raw_align, WD_ALIGN_PARAGRAPH):
            return raw_align
        if isinstance(raw_align, int) and not isinstance(raw_align, bool):
            try:
                return WD_ALIGN_PARAGRAPH(raw_align)
            except ValueError:
                pass
        return WD_ALIGN_PARAGRAPH.JUSTIFY

    def create_word_document(
        self,
        output_path: str,
        content_data: List[Dict[str, Any]],
        template_path: Optional[Any] = None,
        style: str = "professional",
        save_backup: bool = True,
    ) -> Dict[str, Any]:
        from docx import Document
        from docx.enum.style import WD_STYLE_TYPE
        from docx.oxml import OxmlElement
        from docx.oxml.ns import qn
        from docx.shared import Inches, Pt, RGBColor
        from docx.enum.text import WD_ALIGN_PARAGRAPH

        _ensure_dirs()
        has_template = False

        source = self._resolve_template_source(template_path, (".dotx", ".docm"), ".docx")
        if source is not None:
            try:
                document = Document(source)
                self._clear_docx_body(document)
                has_template = True
            except Exception as exc:
                logger.warning("No se pudo abrir plantilla Word '%s'; usando documento por defecto: %s", template_path, exc)
                document = Document()
                has_template = False
        else:
            document = Document()

        doc_style = self.DOC_STYLES.get(style, self.DOC_STYLES["professional"])

        if not has_template:
            for section in document.sections:
                section.top_margin = Inches(0.9)
                section.bottom_margin = Inches(0.9)
                section.left_margin = Inches(0.9)
                section.right_margin = Inches(0.9)
            try:
                normal_style = document.styles["Normal"]
                normal_style.font.name = doc_style["body_font"]
                normal_style.font.size = Pt(11)
                normal_style.paragraph_format.line_spacing = 1.15
                normal_style.paragraph_format.space_after = Pt(6)
            except Exception:
                pass
            try:
                for section in document.sections:
                    footer = section.footer
                    fp = footer.paragraphs[0] if footer.paragraphs else footer.add_paragraph()
                    fp.alignment = WD_ALIGN_PARAGRAPH.RIGHT
                    frun = fp.add_run("Generado con Kofu AI")
                    frun.font.name = doc_style["body_font"]
                    frun.font.size = Pt(9)
                    frun.font.color.rgb = RGBColor(148, 163, 184)
            except Exception:
                pass

        for raw_content in (content_data or []):
            if isinstance(raw_content, str):
                if not raw_content.strip():
                    continue
                content: Dict[str, Any] = {"type": "paragraph", "text": raw_content}
            elif isinstance(raw_content, dict):
                content = raw_content
            else:
                continue

            ctype = str(content.get("type") or content.get("kind") or "paragraph").strip().lower()
            raw_text = content.get("text")
            if raw_text is None:
                raw_text = content.get("content") if content.get("content") is not None else content.get("body")
            text = self._sanitize_xml_text(raw_text)

            if ctype == "document_title":
                clean_title = text.replace("**", "").replace("*", "").replace("#", "").strip()
                heading, _ = self._add_heading_paragraph(document, clean_title, 0)
                if not has_template:
                    for run in heading.runs:
                        run.font.name = doc_style["heading_font"]
                        run.font.color.rgb = RGBColor(*doc_style["heading_color"])
                    try:
                        pPr = heading._p.get_or_add_pPr()
                        existing_bdr = pPr.find(qn("w:pBdr"))
                        if existing_bdr is not None:
                            pPr.remove(existing_bdr)
                        pBdr = OxmlElement("w:pBdr")
                        bottom = OxmlElement("w:bottom")
                        hex_color = "{:02X}{:02X}{:02X}".format(*doc_style["heading_color"])
                        bottom.set(qn("w:val"), "single")
                        bottom.set(qn("w:sz"), "12")
                        bottom.set(qn("w:space"), "4")
                        bottom.set(qn("w:color"), hex_color)
                        pBdr.append(bottom)
                        pPr.append(pBdr)
                    except Exception:
                        pass

            elif ctype == "document_subtitle":
                clean_sub = text.replace("**", "").replace("*", "").replace("#", "").strip()
                p = self._add_styled_paragraph(document, clean_sub, ("Subtitle", "Subtítulo"))
                if not has_template:
                    for run in p.runs:
                        run.font.name = doc_style["heading_font"]
                        run.font.color.rgb = RGBColor(*doc_style["heading_color"])

            elif ctype == "heading":
                level = self._parse_int_level(content.get("level"), default=1, min_val=1, max_val=4)
                heading, _ = self._add_heading_paragraph(document, text, level)
                if not has_template:
                    for run in heading.runs:
                        run.font.name = doc_style["heading_font"]
                        run.font.color.rgb = RGBColor(*doc_style["heading_color"])
                        run.font.size = Pt({1: 22, 2: 17, 3: 14}.get(level, 12))

            elif ctype == "paragraph":
                alignment = self._resolve_alignment(content.get("alignment"))
                if text:
                    self._append_markdown_block(document, text, has_template, doc_style, alignment)

            elif ctype == "bullets":
                items = content.get("items") or content.get("bullets") or content.get("text") or []
                if isinstance(items, str):
                    items = [l.strip() for l in items.splitlines() if l.strip()]
                if not isinstance(items, (list, tuple)):
                    items = [items]
                b_font = None if has_template else doc_style["body_font"]
                b_color = None if has_template else doc_style["body_color"]
                bullet_style = self._find_style(
                    document, ("List Bullet", "Lista con viñetas"), style_type=WD_STYLE_TYPE.PARAGRAPH
                )
                for item in items:
                    item_text = re.sub(r"^[-*+•]\s+", "", self._sanitize_xml_text(item).strip())
                    if not item_text:
                        continue
                    p = document.add_paragraph("")
                    if bullet_style is not None:
                        p.style = bullet_style
                    else:
                        item_text = f"• {item_text}"
                        p.paragraph_format.left_indent = Inches(0.25)
                    self._append_inline_runs(
                        p,
                        item_text,
                        font_name=b_font,
                        font_size_pt=11 if not has_template else None,
                        color_rgb=b_color,
                    )

            elif ctype == "numbered_list":
                items = content.get("items") or content.get("text") or []
                if isinstance(items, str):
                    items = [l.strip() for l in items.splitlines() if l.strip()]
                if not isinstance(items, (list, tuple)):
                    items = [items]
                b_font = None if has_template else doc_style["body_font"]
                b_color = None if has_template else doc_style["body_color"]
                num_style = self._find_style(
                    document, ("List Number", "Lista numerada"), style_type=WD_STYLE_TYPE.PARAGRAPH
                )
                for idx, item in enumerate(items, start=1):
                    item_text = re.sub(r"^\d+[.)]\s+", "", self._sanitize_xml_text(item).strip())
                    if not item_text:
                        continue
                    p = document.add_paragraph("")
                    if num_style is not None:
                        p.style = num_style
                    else:
                        item_text = f"{idx}. {item_text}"
                        p.paragraph_format.left_indent = Inches(0.25)
                    self._append_inline_runs(
                        p,
                        item_text,
                        font_name=b_font,
                        font_size_pt=11 if not has_template else None,
                        color_rgb=b_color,
                    )

            elif ctype == "quote":
                b_font = None if has_template else doc_style["body_font"]
                b_color = None if has_template else doc_style["body_color"]
                quote_text = text.lstrip(">").strip()
                if quote_text:
                    p = self._add_styled_paragraph(document, "", ("Quote", "Intense Quote", "Cita"))
                    p.paragraph_format.left_indent = Inches(0.35)
                    self._append_inline_runs(
                        p,
                        quote_text,
                        font_name=b_font,
                        font_size_pt=10.5 if not has_template else None,
                        color_rgb=b_color,
                    )
                    for r in p.runs:
                        r.italic = True

            elif ctype == "code":
                if text:
                    p = document.add_paragraph()
                    p.paragraph_format.left_indent = Inches(0.3)
                    run = p.add_run(text)
                    run.font.name = "Consolas"
                    run.font.size = Pt(9.5)

            elif ctype == "table":
                data = content.get("data") if content.get("data") is not None else content.get("rows", [])
                normalized_rows: List[List[str]] = []
                if isinstance(data, (list, tuple)):
                    for row in data:
                        if isinstance(row, (list, tuple)):
                            normalized_rows.append(["" if c is None else self._sanitize_xml_text(c) for c in row])
                        elif isinstance(row, dict):
                            normalized_rows.append(["" if c is None else self._sanitize_xml_text(c) for c in row.values()])
                        elif row is not None:
                            normalized_rows.append([self._sanitize_xml_text(row)])
                if normalized_rows:
                    self._add_table_to_doc(
                        document,
                        normalized_rows,
                        None if has_template else doc_style["body_font"],
                        None if has_template else doc_style["heading_color"],
                    )

            elif ctype == "image":
                raw_img = content.get("image_path") if content.get("image_path") is not None else content.get("path")
                if raw_img is not None and str(raw_img).strip() != "":
                    self._add_docx_image_block(
                        document,
                        raw_img,
                        content.get("caption"),
                        content.get("width", 5.5),
                        has_template,
                        doc_style,
                    )

            else:
                # Tipo de bloque desconocido: respaldo seguro como párrafo si trae texto
                if text.strip():
                    alignment = self._resolve_alignment(content.get("alignment"))
                    self._append_markdown_block(document, text, has_template, doc_style, alignment)

            if ctype != "image" and content.get("image_path") is not None and str(content.get("image_path")).strip() != "":
                self._add_docx_image_block(
                    document,
                    content.get("image_path"),
                    content.get("caption"),
                    content.get("width", 5.5),
                    has_template,
                    doc_style,
                )

        abs_output = _atomic_save(document.save, output_path)
        backup_path = _save_backup(abs_output) if save_backup else None
        return {"file_path": abs_output, "backup_path": backup_path}
