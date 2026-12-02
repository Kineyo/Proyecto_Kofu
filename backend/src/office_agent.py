# -*- coding: utf-8 -*-
"""
OfficeAgent para Kofu v1.5
Generación nativa y offline de documentos Word (.docx) y presentaciones PowerPoint (.pptx).
No requiere Microsoft Office ni LibreOffice instalado.
"""
import io
import os
import re
import shutil
from datetime import datetime
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple
import zipfile

from paths import BASE_DIR, ARCHIVOS_DIR, OUTPUT_DIR, TEMPLATES_DIR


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
    shutil.copy2(src_path, dest)
    return str(dest.resolve())


class OfficeAgent:
    PPT_THEMES = {
        "professional": {"background": (245, 248, 252), "accent": (0, 102, 204), "text": (30, 30, 30)},
        "modern": {"background": (20, 24, 33), "accent": (0, 230, 180), "text": (240, 240, 245)},
        "vibrant": {"background": (255, 252, 245), "accent": (235, 87, 51), "text": (35, 35, 40)},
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

        ext = ext_from.lower()
        replacements = self._CONTENT_TYPE_REPLACEMENTS.get(ext, ())
        out_stream = io.BytesIO()

        try:
            with zipfile.ZipFile(abs_path, "r") as zip_in:
                with zipfile.ZipFile(out_stream, "w", zipfile.ZIP_DEFLATED) as zip_out:
                    for info in zip_in.infolist():
                        if not self._is_safe_zip_member(info.filename):
                            continue
                        data = zip_in.read(info.filename)
                        if info.filename == "[Content_Types].xml" and replacements:
                            content = data.decode("utf-8", errors="replace")
                            for old_ct, new_ct in replacements:
                                content = content.replace(old_ct, new_ct)
                            data = content.encode("utf-8")
                        zip_out.writestr(info.filename, data)
            out_stream.seek(0)
            return out_stream
        except Exception:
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

    def create_powerpoint(
        self,
        output_path: str,
        slides_data: List[Dict[str, Any]],
        template_path: Optional[str] = None,
        theme: str = "professional",
        save_backup: bool = True,
    ) -> Dict[str, Any]:
        from pptx import Presentation
        from pptx.util import Inches, Pt
        from pptx.dml.color import RGBColor
        from pptx.enum.shapes import PP_PLACEHOLDER

        _ensure_dirs()
        has_template = False

        if template_path and os.path.exists(template_path):
            ext = Path(template_path).suffix.lower()
            source: Any = template_path
            if ext in (".potx", ".potm", ".pptm"):
                converted = self._convert_office_template(template_path, ext, ".pptx")
                if converted is not None:
                    source = converted
            try:
                presentation = Presentation(source)
                self._clear_pptx_slides(presentation)
                has_template = True
            except Exception:
                presentation = Presentation()
                has_template = False
        else:
            presentation = Presentation()

        colors = self.PPT_THEMES.get(theme, self.PPT_THEMES["professional"])

        # Expandir diapositivas con desbordamiento de texto
        expanded_slides: List[Dict[str, Any]] = []
        for s in slides_data:
            body_text = s.get("text", "") or ""
            title = s.get("title", "") or ""
            if body_text and int(s.get("layout", 1)) != 0:
                chunks = self._split_slide_text(title, body_text)
                for idx, (chunk_title, chunk_body) in enumerate(chunks):
                    item = dict(s)
                    item["title"] = chunk_title
                    item["text"] = chunk_body
                    if idx > 0:
                        item.pop("subtitle", None)
                        item.pop("notes", None)
                    expanded_slides.append(item)
            else:
                expanded_slides.append(s)

        for slide_data in expanded_slides:
            max_layout = len(presentation.slide_layouts) - 1
            if max_layout < 0:
                continue
            raw_layout = int(slide_data.get("layout", 1))
            layout = presentation.slide_layouts[max(0, min(raw_layout, max_layout))]
            slide = presentation.slides.add_slide(layout)

            # Solo aplicar fondo sólido del tema si no hay plantilla (o si se fuerza explícitamente)
            if (not has_template and slide_data.get("background")) or slide_data.get("force_theme"):
                try:
                    fill = slide.background.fill
                    fill.solid()
                    fill.fore_color.rgb = RGBColor(*colors["background"])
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

            # 2. Subtítulo por tipo de placeholder
            subtitle_text = slide_data.get("subtitle", "")
            subtitle_shape = None
            if subtitle_text:
                for ph in slide.placeholders:
                    if ph == title_shape:
                        continue
                    if ph.placeholder_format.type == PP_PLACEHOLDER.SUBTITLE:
                        subtitle_shape = ph
                        break
                if subtitle_shape is not None and hasattr(subtitle_shape, "text_frame"):
                    subtitle_shape.text = subtitle_text

            # 3. Cuerpo por tipo de placeholder (ignorando DATE, FOOTER, SLIDE_NUMBER)
            body_text = slide_data.get("text", "")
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
                    self._write_pptx_formatted_lines(body_shape.text_frame, lines, font_pt, text_rgb)
                else:
                    sw = presentation.slide_width or Inches(10)
                    sh = presentation.slide_height or Inches(7.5)
                    tx_box = slide.shapes.add_textbox(
                        int(sw * 0.08),
                        int(sh * 0.24),
                        int(sw * 0.84),
                        int(sh * 0.68),
                    )
                    self._write_pptx_formatted_lines(tx_box.text_frame, lines, font_pt, text_rgb)

            # 4. Notas del orador opcionales
            notes_text = slide_data.get("notes", "")
            if notes_text:
                try:
                    slide.notes_slide.notes_text_frame.text = str(notes_text)
                except Exception:
                    pass

        output_path = os.path.abspath(output_path)
        presentation.save(output_path)

        backup_path = _save_backup(output_path) if save_backup else None
        return {"file_path": output_path, "backup_path": backup_path}

    @staticmethod
    def _has_style(document: Any, style_name: str) -> bool:
        try:
            _ = document.styles[style_name]
            return True
        except Exception:
            return False

    @classmethod
    def _add_styled_paragraph(cls, document: Any, text: str = "", candidate_styles: Sequence[str] = ()) -> Any:
        for st in candidate_styles:
            if cls._has_style(document, st):
                try:
                    return document.add_paragraph(text, style=st)
                except Exception:
                    continue
        return document.add_paragraph(text)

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
        from docx.shared import RGBColor

        if not rows:
            return
        max_cols = max((len(r) for r in rows), default=0)
        if max_cols <= 0:
            return

        table = document.add_table(rows=len(rows), cols=max_cols)
        if cls._has_style(document, "Table Grid"):
            try:
                table.style = "Table Grid"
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
                try:
                    heading = document.add_heading(clean_text, level=level)
                except Exception:
                    heading = document.add_paragraph(clean_text)
                    for r in heading.runs:
                        r.bold = True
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
                p = self._add_styled_paragraph(document, "", ("List Bullet", "Lista con viñetas"))
                if not any(self._has_style(document, st) for st in ("List Bullet", "Lista con viñetas")):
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
                p = self._add_styled_paragraph(document, "", ("List Number", "Lista numerada"))
                if not any(self._has_style(document, st) for st in ("List Number", "Lista numerada")):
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

    def create_word_document(
        self,
        output_path: str,
        content_data: List[Dict[str, Any]],
        template_path: Optional[str] = None,
        style: str = "professional",
        save_backup: bool = True,
    ) -> Dict[str, Any]:
        from docx import Document
        from docx.shared import Inches, Pt, RGBColor
        from docx.enum.text import WD_ALIGN_PARAGRAPH

        _ensure_dirs()
        has_template = False

        if template_path and os.path.exists(template_path):
            ext = Path(template_path).suffix.lower()
            source: Any = template_path
            if ext in (".dotx", ".docm"):
                converted = self._convert_office_template(template_path, ext, ".docx")
                if converted is not None:
                    source = converted
            try:
                document = Document(source)
                self._clear_docx_body(document)
                has_template = True
            except Exception:
                document = Document()
                has_template = False
        else:
            document = Document()

        doc_style = self.DOC_STYLES.get(style, self.DOC_STYLES["professional"])

        for content in content_data:
            ctype = content.get("type", "paragraph")
            text = content.get("text", "")

            if ctype == "document_title":
                clean_title = text.replace("**", "").replace("*", "").replace("#", "").strip()
                try:
                    heading = document.add_heading(clean_title, level=0)
                except Exception:
                    heading = self._add_styled_paragraph(document, clean_title, ("Title", "Título"))
                if not has_template:
                    for run in heading.runs:
                        run.font.name = doc_style["heading_font"]
                        run.font.color.rgb = RGBColor(*doc_style["heading_color"])

            elif ctype == "document_subtitle":
                clean_sub = text.replace("**", "").replace("*", "").replace("#", "").strip()
                p = self._add_styled_paragraph(document, clean_sub, ("Subtitle", "Subtítulo"))
                if not has_template:
                    for run in p.runs:
                        run.font.name = doc_style["heading_font"]
                        run.font.color.rgb = RGBColor(*doc_style["heading_color"])

            elif ctype == "heading":
                level = max(1, min(int(content.get("level", 1)), 4))
                try:
                    heading = document.add_heading(text, level=level)
                except Exception:
                    heading = document.add_paragraph(text)
                    for r in heading.runs:
                        r.bold = True
                if not has_template:
                    for run in heading.runs:
                        run.font.name = doc_style["heading_font"]
                        run.font.color.rgb = RGBColor(*doc_style["heading_color"])
                        run.font.size = Pt({1: 22, 2: 17, 3: 14}.get(level, 12))

            elif ctype == "paragraph":
                alignment = content.get("alignment", WD_ALIGN_PARAGRAPH.JUSTIFY)
                self._append_markdown_block(document, text, has_template, doc_style, alignment)

            elif ctype == "table":
                data = content.get("data", [])
                if data and isinstance(data, list) and isinstance(data[0], list):
                    self._add_table_to_doc(
                        document,
                        data,
                        None if has_template else doc_style["body_font"],
                        None if has_template else doc_style["heading_color"],
                    )

            elif ctype == "image" and os.path.exists(content.get("path", "")):
                try:
                    document.add_picture(content["path"], width=Inches(content.get("width", 5.5)))
                except Exception:
                    pass

        output_path = os.path.abspath(output_path)
        document.save(output_path)

        backup_path = _save_backup(output_path) if save_backup else None
        return {"file_path": output_path, "backup_path": backup_path}
