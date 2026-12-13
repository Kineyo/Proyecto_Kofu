# -*- coding: utf-8 -*-
"""
OfficeAgent para Kofu v1.5
Generación nativa y offline de documentos Word (.docx) y presentaciones PowerPoint (.pptx).
No requiere Microsoft Office ni LibreOffice instalado.
"""
from collections import OrderedDict
import io
import logging
import os
import re
import shutil
import threading
from datetime import datetime
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple
import zipfile

from paths import ARCHIVOS_DIR, OUTPUT_DIR

logger = logging.getLogger(__name__)

MAX_TEMPLATE_ZIP_ENTRIES = 1000
MAX_TEMPLATE_DECOMPRESSED_BYTES = 50 * 1024 * 1024  # 50 MB
MAX_TEMPLATE_CACHE_ENTRIES = 16
ALLOWED_IMAGE_EXTENSIONS = frozenset({".png", ".jpg", ".jpeg", ".webp"})
MAX_IMAGE_BYTES = 15 * 1024 * 1024  # 15 MB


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

    TEMPLATE_SCHEMAS = {
        "Coleccion Cuadratica": {
            "slides": [
                {"title": "{topic}", "layout": 0, "subtitle": "Presentación generada por Kofu"},
                {"title": "Introducción", "layout": 1, "text": "{intro}"},
                {"title": "Desarrollo", "layout": 1, "text": "{body}"},
                {"title": "Conclusiones", "layout": 1, "text": "{conclusion}"},
            ]
        },
        "Fibras Tejidas": {
            "slides": [
                {"title": "{topic}", "layout": 0, "subtitle": "Elaborado con Kofu"},
                {"title": "Contenido Principal", "layout": 1, "text": "{body}"},
                {"title": "Cierre y Conclusiones", "layout": 1, "text": "{conclusion}"},
            ]
        },
        "default_word": {
            "sections": ["Introducción", "Desarrollo", "Análisis", "Conclusiones", "Referencias"]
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
        self._win32_available = False
        self._template_cache_lock = threading.Lock()
        self._template_cache: OrderedDict[Tuple[str, int], bytes] = OrderedDict()

    @staticmethod
    def _is_safe_zip_member(name: str) -> bool:
        if not name or name.startswith(("/", "\\")):
            return False
        parts = Path(name.replace("\\", "/")).parts
        return ".." not in parts

    def _convert_office_template(self, template_path: str, ext_from: str, ext_to: str) -> Optional[io.BytesIO]:
        """Convierte en memoria una plantilla (.dotx/.potx/.docm/.potm/.pptm) a flujo editable BytesIO."""
        abs_path = os.path.abspath(template_path)
        if not os.path.exists(abs_path):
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
                            continue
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
            with self._template_cache_lock:
                self._template_cache[cache_key] = raw_bytes
                self._template_cache.move_to_end(cache_key)
                while len(self._template_cache) > MAX_TEMPLATE_CACHE_ENTRIES:
                    self._template_cache.popitem(last=False)
            return io.BytesIO(raw_bytes)
        except Exception as exc:
            logger.warning("No se pudo convertir plantilla '%s': %s", abs_path, exc)
            return None

    def get_template_schema(self, template_name: str) -> Optional[Dict]:
        if not template_name:
            return None
        base = os.path.splitext(template_name)[0].lower()
        for key in self.TEMPLATE_SCHEMAS:
            if key.lower() in base:
                return self.TEMPLATE_SCHEMAS[key]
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

    @staticmethod
    def _split_slide_text(title: str, body_text: str, max_lines: int = 8, max_chars: int = 650) -> List[Tuple[str, str]]:
        raw_lines = [l.strip() for l in body_text.split("\n") if l.strip()]
        if not raw_lines:
            return [(title, "")]
        if len(raw_lines) <= max_lines and len(body_text) <= max_chars:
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

    @staticmethod
    def _write_pptx_formatted_lines(
        tf: Any,
        lines: Sequence[str],
        font_size_pt: Optional[int],
        text_rgb: Optional[Tuple[int, int, int]],
    ) -> None:
        from pptx.util import Pt
        from pptx.dml.color import RGBColor

        tf.word_wrap = True
        tf.text = ""
        first = True
        for raw_line in lines:
            line = raw_line.strip()
            if not line:
                continue
            p = tf.paragraphs[0] if first else tf.add_paragraph()
            first = False

            # Detectar viñetas markdown
            is_bullet = bool(re.match(r"^[-*•]\s+", line))
            if is_bullet:
                clean_line = "• " + re.sub(r"^[-*•]\s+", "", line)
                p.level = 0
            else:
                clean_line = line

            parts = re.split(r"(\*\*\*.*?\*\*\*|\*\*.*?\*\*|\*[^*]+\*)", clean_line)
            for part in parts:
                if not part:
                    continue
                run = p.add_run()
                if part.startswith("***") and part.endswith("***") and len(part) > 6:
                    run.text = part[3:-3]
                    run.font.bold = True
                    run.font.italic = True
                elif part.startswith("**") and part.endswith("**") and len(part) > 4:
                    run.text = part[2:-2]
                    run.font.bold = True
                elif part.startswith("*") and part.endswith("*") and len(part) > 2:
                    run.text = part[1:-1]
                    run.font.italic = True
                else:
                    run.text = part

                if font_size_pt is not None:
                    run.font.size = Pt(font_size_pt)
                if text_rgb is not None:
                    run.font.color.rgb = RGBColor(*text_rgb)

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
                return int(raw)
            except (TypeError, ValueError):
                if isinstance(raw, str):
                    low = raw.strip().lower()
                    if low in ("title", "cover", "portada"):
                        return 0
                    if low in ("content", "title_and_content", "body"):
                        return 1
        return 0 if slide_data.get("type") == "title" else 1

    @staticmethod
    def _resolve_slide_body(slide_data: Dict[str, Any]) -> str:
        raw_body = slide_data.get("text")
        if raw_body is None or raw_body == "":
            raw_body = slide_data.get("content")
        if raw_body is None or raw_body == "":
            raw_body = slide_data.get("body")
        if raw_body is None or raw_body == "":
            bullets = slide_data.get("bullets")
            if isinstance(bullets, (list, tuple)):
                raw_body = "\n".join(f"- {str(b).strip()}" for b in bullets if str(b).strip())
            elif bullets is not None:
                raw_body = str(bullets)
        if raw_body is None:
            return ""
        if isinstance(raw_body, (list, tuple)):
            return "\n".join(f"- {str(b).strip()}" for b in raw_body if str(b).strip())
        return str(raw_body)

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
            return template_path
        path_str = os.fspath(template_path)
        if not path_str or not os.path.exists(path_str):
            return None
        ext = Path(path_str).suffix.lower()
        if ext in template_exts:
            converted = self._convert_office_template(path_str, ext, ext_to)
            if converted is not None:
                return converted
        return path_str

    def create_powerpoint(
        self,
        output_path: str,
        slides_data: List[Dict[str, Any]],
        template_path: Optional[Any] = None,
        theme: str = "professional",
        save_backup: bool = True,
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
            presentation.slide_width = Inches(13.333)
            presentation.slide_height = Inches(7.5)

        colors = self.PPT_THEMES.get(theme, self.PPT_THEMES["professional"])

        # Expandir diapositivas con desbordamiento de texto
        expanded_slides: List[Dict[str, Any]] = []
        for s in slides_data:
            layout_idx = self._resolve_slide_layout(s)
            body_text = self._resolve_slide_body(s)
            title = s.get("title", "") or ""
            if body_text and layout_idx != 0:
                chunks = self._split_slide_text(title, body_text)
                for idx, (chunk_title, chunk_body) in enumerate(chunks):
                    item = dict(s)
                    item["layout"] = layout_idx
                    item["title"] = chunk_title
                    item["text"] = chunk_body
                    if idx > 0:
                        item.pop("subtitle", None)
                        item.pop("notes", None)
                        item.pop("image_path", None)
                        item.pop("image_position", None)
                    expanded_slides.append(item)
            else:
                item = dict(s)
                item["layout"] = layout_idx
                item["text"] = body_text
                expanded_slides.append(item)

        for slide_idx, slide_data in enumerate(expanded_slides):
            raw_img = slide_data.get("image_path")
            has_image = raw_img is not None and str(raw_img).strip() != ""
            validated_img_path = self.validate_image_path(raw_img) if has_image else None

            max_layout = len(presentation.slide_layouts) - 1
            if max_layout < 0:
                continue
            raw_layout = self._resolve_slide_layout(slide_data)
            layout = presentation.slide_layouts[max(0, min(raw_layout, max_layout))]
            slide = presentation.slides.add_slide(layout)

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
                    sw = presentation.slide_width or Inches(13.333)
                    bar = slide.shapes.add_shape(MSO_SHAPE.RECTANGLE, 0, 0, sw, Inches(0.12))
                    bar.fill.solid()
                    bar.fill.fore_color.rgb = RGBColor(*colors["accent"])
                    bar.line.fill.background()
                except Exception:
                    pass

            # 1. Título
            title_shape = slide.shapes.title
            title_text = slide_data.get("title", "")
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
            subtitle_text = slide_data.get("subtitle", "")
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
                    subtitle_shape.text = str(subtitle_text)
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
            body_text = self._resolve_slide_body(slide_data)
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
                        sw = presentation.slide_width or Inches(13.333)
                        sh = presentation.slide_height or Inches(7.5)
                        orig_left = body_shape.left
                        orig_top = body_shape.top
                        orig_width = body_shape.width
                        orig_height = body_shape.height
                        left_val = orig_left if orig_left is not None else int(sw * 0.06)
                        top_val = orig_top if orig_top is not None else int(sh * 0.22)
                        height_val = orig_height if orig_height is not None else int(sh * 0.64)
                        width_val = orig_width if orig_width is not None else int(sw * 0.84)
                        max_right = int(sw * 0.49)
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
                    sw = presentation.slide_width or Inches(10)
                    sh = presentation.slide_height or Inches(7.5)
                    box_left = int(sw * 0.06) if has_image else int(sw * 0.08)
                    box_width = int(sw * 0.43) if has_image else int(sw * 0.84)
                    tx_box = slide.shapes.add_textbox(
                        box_left,
                        int(sh * 0.24),
                        box_width,
                        int(sh * 0.66),
                    )
                    self._write_pptx_formatted_lines(tx_box.text_frame, lines, font_pt, text_rgb)

            # 3b. Imagen local segura posicionada en la mitad derecha (sin solapar texto)
            if validated_img_path is not None:
                sw = presentation.slide_width or Inches(13.333)
                sh = presentation.slide_height or Inches(7.5)
                pos = str(slide_data.get("image_position") or "right").strip().lower()
                if pos == "center" and not body_text:
                    area_left = int(sw * 0.15)
                    area_width = int(sw * 0.70)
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
            notes_text = slide_data.get("notes", "")
            if notes_text:
                try:
                    slide.notes_slide.notes_text_frame.text = str(notes_text)
                except Exception:
                    pass

            if not has_template and slide_idx > 0:
                try:
                    sw = presentation.slide_width or Inches(13.333)
                    sh = presentation.slide_height or Inches(7.5)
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

        output_path = os.path.abspath(output_path)
        presentation.save(output_path)

        backup_path = _save_backup(output_path) if save_backup else None
        return {"file_path": output_path, "backup_path": backup_path}

    @classmethod
    def _find_style(cls, document: Any, candidate_styles: Sequence[str], style_type: Any = None) -> Optional[Any]:
        by_name: Dict[str, Any] = {}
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

        for cand in candidate_styles:
            if not cand:
                continue
            key = str(cand).strip().lower()
            if key in by_name:
                return by_name[key]
            try:
                st = document.styles[cand]
                if style_type is None or getattr(st, "type", None) == style_type:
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
        p = document.add_paragraph(text)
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
        p = document.add_paragraph(text)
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

    @staticmethod
    def _append_inline_runs(
        paragraph: Any,
        text: str,
        font_name: Optional[str] = None,
        font_size_pt: Optional[int] = None,
        color_rgb: Optional[Tuple[int, int, int]] = None,
    ) -> None:
        from docx.shared import Pt, RGBColor

        parts = re.split(r"(\*\*\*.*?\*\*\*|\*\*.*?\*\*|\*[^*]+\*|`[^`]+`)", text)
        for part in parts:
            if not part:
                continue
            run = paragraph.add_run()
            is_code = False

            if part.startswith("***") and part.endswith("***") and len(part) > 6:
                run.text = part[3:-3]
                run.bold = True
                run.italic = True
            elif part.startswith("**") and part.endswith("**") and len(part) > 4:
                run.text = part[2:-2]
                run.bold = True
            elif part.startswith("*") and part.endswith("*") and len(part) > 2:
                run.text = part[1:-1]
                run.italic = True
            elif part.startswith("`") and part.endswith("`") and len(part) > 2:
                run.text = part[1:-1]
                run.font.name = "Consolas"
                is_code = True
            else:
                run.text = part

            if not is_code and font_name:
                run.font.name = font_name
            if font_size_pt is not None:
                run.font.size = Pt(font_size_pt)
            if color_rgb is not None:
                run.font.color.rgb = RGBColor(*color_rgb)

    @classmethod
    def _add_table_to_doc(
        cls,
        document: Any,
        rows: List[List[str]],
        body_font: Optional[str],
        heading_color: Optional[Tuple[int, int, int]],
    ) -> None:
        from docx.enum.style import WD_STYLE_TYPE
        from docx.shared import RGBColor

        if not rows:
            return
        max_cols = max((len(r) for r in rows), default=0)
        if max_cols <= 0:
            return

        table = document.add_table(rows=len(rows), cols=max_cols)
        table_style = cls._find_style(document, ("Table Grid",), style_type=WD_STYLE_TYPE.TABLE)
        if table_style is not None:
            try:
                table.style = table_style
            except Exception:
                pass

        for i, row in enumerate(rows):
            for j in range(max_cols):
                val = str(row[j]) if j < len(row) else ""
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
        stripped = line.strip().strip("|")
        return [cell.strip() for cell in stripped.split("|")]

    @staticmethod
    def _is_md_table_sep(line: str) -> bool:
        stripped = line.strip()
        return bool(re.match(r"^\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)+\|?$", stripped))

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

        lines = text.splitlines()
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
                run = p.add_run("\n".join(code_lines))
                run.font.name = "Consolas"
                run.font.size = Pt(9.5)
                continue

            # 2. Tabla Markdown
            if "|" in stripped and i + 1 < len(lines) and self._is_md_table_sep(lines[i + 1]):
                table_rows = [self._parse_md_table_row(stripped)]
                i += 2  # saltar header + separador
                while i < len(lines) and "|" in lines[i].strip() and lines[i].strip():
                    table_rows.append(self._parse_md_table_row(lines[i]))
                    i += 1
                self._add_table_to_doc(document, table_rows, b_font, h_color)
                continue

            # 3. Encabezados #
            if stripped.startswith("#"):
                level = min(len(stripped) - len(stripped.lstrip("#")), 4)
                clean_text = stripped.lstrip("#").strip()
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
            w = float(width_inches) if width_inches is not None else 5.5
        except (TypeError, ValueError):
            w = 5.5
        w = max(0.5, min(w, 7.0))

        document.add_picture(pic_source, width=Inches(w))
        if document.paragraphs:
            document.paragraphs[-1].alignment = WD_ALIGN_PARAGRAPH.CENTER

        if caption is not None and str(caption).strip():
            cap_p = document.add_paragraph()
            cap_p.alignment = WD_ALIGN_PARAGRAPH.CENTER
            cap_run = cap_p.add_run(str(caption).strip())
            cap_run.italic = True
            if not has_template:
                cap_run.font.name = doc_style["body_font"]
                cap_run.font.size = Pt(9.5)
                cap_run.font.color.rgb = RGBColor(100, 116, 139)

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

        for content in content_data:
            ctype = str(content.get("type") or content.get("kind") or "paragraph").strip().lower()
            text = content.get("text") or ""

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
                level = max(1, min(int(content.get("level") or 1), 4))
                heading, _ = self._add_heading_paragraph(document, text, level)
                if not has_template:
                    for run in heading.runs:
                        run.font.name = doc_style["heading_font"]
                        run.font.color.rgb = RGBColor(*doc_style["heading_color"])
                        run.font.size = Pt({1: 22, 2: 17, 3: 14}.get(level, 12))

            elif ctype == "paragraph":
                alignment = content.get("alignment", WD_ALIGN_PARAGRAPH.JUSTIFY)
                if text:
                    self._append_markdown_block(document, text, has_template, doc_style, alignment)

            elif ctype == "bullets":
                items = content.get("items") or content.get("bullets") or []
                if isinstance(items, str):
                    items = [l.strip() for l in items.splitlines() if l.strip()]
                b_font = None if has_template else doc_style["body_font"]
                b_color = None if has_template else doc_style["body_color"]
                bullet_style = self._find_style(
                    document, ("List Bullet", "Lista con viñetas"), style_type=WD_STYLE_TYPE.PARAGRAPH
                )
                for item in items:
                    item_text = re.sub(r"^[-*+•]\s+", "", str(item).strip())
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

            elif ctype == "table":
                data = content.get("data") if content.get("data") is not None else content.get("rows", [])
                if data and isinstance(data, list) and isinstance(data[0], list):
                    self._add_table_to_doc(
                        document,
                        data,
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

            if ctype != "image" and content.get("image_path") is not None and str(content.get("image_path")).strip() != "":
                self._add_docx_image_block(
                    document,
                    content.get("image_path"),
                    content.get("caption"),
                    content.get("width", 5.5),
                    has_template,
                    doc_style,
                )

        output_path = os.path.abspath(output_path)
        document.save(output_path)

        backup_path = _save_backup(output_path) if save_backup else None
        return {"file_path": output_path, "backup_path": backup_path}
