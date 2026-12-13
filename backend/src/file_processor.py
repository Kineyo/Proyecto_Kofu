# -*- coding: utf-8 -*-
"""
FileProcessor para Kofu v1.5
Basado en el motor de ingesta de Document-Offline.
Extracción 100% offline, validación estricta de Magic Numbers y soporte multiplataforma.
"""
import logging
import os
from pathlib import Path
import threading
from typing import Any, Dict, List, Optional
import zipfile

logger = logging.getLogger(__name__)
DEFAULT_MAX_OCR_PAGES = 50

MAGIC_NUMBERS = {
    ".pdf": [b"%PDF"],
    ".docx": [b"PK\x03\x04"],
    ".pptx": [b"PK\x03\x04"],
    ".xlsx": [b"PK\x03\x04"],
    ".xls": [b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1"],
    ".png": [b"\x89PNG\r\n\x1a\n"],
    ".jpg": [b"\xff\xd8\xff"],
    ".jpeg": [b"\xff\xd8\xff"],
    ".gif": [b"GIF87a", b"GIF89a"],
    ".bmp": [b"BM"],
    ".tiff": [b"II*\x00", b"MM\x00*"],
    ".webp": [b"RIFF"],
}

OOXML_REQUIRED_ENTRIES = {
    ".docx": "word/document.xml",
    ".pptx": "ppt/presentation.xml",
    ".xlsx": "xl/workbook.xml",
}

TEXT_EXTENSIONS = (
    ".txt", ".md", ".csv", ".json", ".xml", ".html", ".htm", ".yaml", ".yml", ".rtf"
)

SUPPORTED_EXTENSIONS = {
    ".pdf", ".docx", ".pptx", ".xlsx", ".xls", ".csv", ".txt", ".md",
    ".html", ".htm", ".xml", ".json", ".yaml", ".yml", ".rtf",
    ".jpg", ".jpeg", ".png", ".gif", ".bmp", ".tiff", ".webp",
}


class FileExtractionError(RuntimeError):
    """Error explícito durante la extracción de contenido de un archivo."""


class FileProcessor:
    SUPPORTED_EXTENSIONS = SUPPORTED_EXTENSIONS
    _rapidocr_lock = threading.Lock()
    _rapidocr_instance: Optional[Any] = None

    def __init__(self, vision_model: Optional[str] = None):
        self.vision_model = vision_model or "local_ingester"

    @classmethod
    def _get_rapidocr(cls) -> Any:
        with cls._rapidocr_lock:
            if cls._rapidocr_instance is None:
                from rapidocr_onnxruntime import RapidOCR
                cls._rapidocr_instance = RapidOCR()
            return cls._rapidocr_instance

    @property
    def available(self) -> bool:
        return True

    def reinit_with_model(self, vision_model: str):
        self.vision_model = vision_model

    @staticmethod
    def verify_magic_number(file_path: str, ext: str) -> bool:
        ext = ext.lower()
        if ext in MAGIC_NUMBERS:
            try:
                with open(file_path, "rb") as f:
                    header = f.read(12)
                if ext == ".webp":
                    return len(header) >= 12 and header.startswith(b"RIFF") and header[8:12] == b"WEBP"
                matched = any(header.startswith(magic) for magic in MAGIC_NUMBERS[ext])
                if not matched:
                    return False
                required_entry = OOXML_REQUIRED_ENTRIES.get(ext)
                if required_entry:
                    with zipfile.ZipFile(file_path, "r") as zf:
                        names = set(zf.namelist())
                        return required_entry in names
                return True
            except Exception:
                return False

        if ext in TEXT_EXTENSIONS:
            try:
                with open(file_path, "rb") as f:
                    chunk = f.read(2048)
                return b"\x00" not in chunk
            except Exception:
                return False

        return False

    @classmethod
    def _ocr_image_bytes(cls, image_bytes: bytes) -> str:
        try:
            ocr = cls._get_rapidocr()
            result, _ = ocr(image_bytes)
            if result:
                return "\n".join(line[1] for line in result if len(line) > 1)
            return ""
        except ImportError:
            pass
        except Exception:
            pass

        try:
            import io
            import pytesseract
            from PIL import Image
            img = Image.open(io.BytesIO(image_bytes))
            return pytesseract.image_to_string(img).strip()
        except Exception:
            return ""

    @classmethod
    def extract_text_from_pdf(cls, file_path: str) -> str:
        text_parts: List[str] = []
        fitz_err: Optional[Exception] = None
        try:
            max_ocr_pages = max(1, int(os.getenv("KOFU_MAX_OCR_PAGES", str(DEFAULT_MAX_OCR_PAGES))))
        except ValueError:
            max_ocr_pages = DEFAULT_MAX_OCR_PAGES

        # 1. Intentar PyMuPDF (fitz) si está instalado
        try:
            import fitz
            with fitz.open(file_path) as doc:
                for page in doc:
                    page_text = page.get_text() or ""
                    if page_text.strip():
                        text_parts.append(page_text.strip())
                if text_parts:
                    return "\n\n".join(text_parts)

                # PDF escaneado / sin capa de texto: intentar OCR por página (con límite configurable)
                ocr_pages: List[str] = []
                for idx, page in enumerate(doc):
                    if idx >= max_ocr_pages:
                        logger.warning(
                            "OCR de PDF '%s' limitado a %d páginas (KOFU_MAX_OCR_PAGES).",
                            file_path,
                            max_ocr_pages,
                        )
                        break
                    pix = page.get_pixmap(dpi=150)
                    ocr_text = cls._ocr_image_bytes(pix.tobytes("png"))
                    if ocr_text.strip():
                        ocr_pages.append(f"--- Página {idx + 1} (OCR) ---\n{ocr_text.strip()}")
                if ocr_pages:
                    return "\n\n".join(ocr_pages)
        except ImportError:
            pass
        except Exception as e:
            fitz_err = e
            logger.warning("PyMuPDF falló al procesar '%s'; intentando fallback con pypdf: %s", file_path, e)

        # 2. Fallback a pypdf
        try:
            import pypdf
            reader = pypdf.PdfReader(file_path)
            for page in reader.pages:
                t = page.extract_text()
                if t and t.strip():
                    text_parts.append(t.strip())
            return "\n\n".join(text_parts)
        except Exception as e:
            if fitz_err is not None:
                raise FileExtractionError(
                    f"Error al extraer PDF con PyMuPDF ({fitz_err}) y pypdf ({e})."
                ) from e
            raise FileExtractionError(f"Error al extraer PDF: {e}") from e

    @staticmethod
    def extract_text_from_docx(file_path: str) -> str:
        try:
            import docx
            doc = docx.Document(file_path)
            blocks: List[str] = []
            seen_hf = set()

            for section in doc.sections:
                for container in (section.header, section.footer):
                    if container is None:
                        continue
                    for p in container.paragraphs:
                        t = p.text.strip()
                        if t and t not in seen_hf:
                            seen_hf.add(t)
                            blocks.append(t)
                    for table in container.tables:
                        for row in table.rows:
                            row_text = " | ".join(c.text.strip() for c in row.cells if c.text.strip())
                            if row_text and row_text not in seen_hf:
                                seen_hf.add(row_text)
                                blocks.append(row_text)

            for p in doc.paragraphs:
                if p.text.strip():
                    blocks.append(p.text.strip())

            for table in doc.tables:
                for row in table.rows:
                    row_text = " | ".join(c.text.strip() for c in row.cells if c.text.strip())
                    if row_text:
                        blocks.append(row_text)

            return "\n\n".join(blocks)
        except Exception as e:
            raise FileExtractionError(f"Error al extraer DOCX: {e}") from e

    @classmethod
    def _extract_pptx_shape_text(cls, shape: Any, out: List[str]) -> None:
        if getattr(shape, "has_text_frame", False):
            for paragraph in shape.text_frame.paragraphs:
                t = paragraph.text.strip()
                if t:
                    out.append(t)

        if getattr(shape, "has_table", False):
            for row in shape.table.rows:
                row_text = " | ".join(c.text.strip() for c in row.cells if c.text.strip())
                if row_text:
                    out.append(row_text)

        if hasattr(shape, "shapes"):
            for child in shape.shapes:
                cls._extract_pptx_shape_text(child, out)

    @classmethod
    def extract_text_from_pptx(cls, file_path: str) -> str:
        try:
            from pptx import Presentation
            prs = Presentation(file_path)
            slides_text: List[str] = []
            for idx, slide in enumerate(prs.slides, start=1):
                slide_content: List[str] = []
                for shape in slide.shapes:
                    cls._extract_pptx_shape_text(shape, slide_content)

                if getattr(slide, "has_notes_slide", False) and slide.notes_slide.notes_text_frame:
                    notes = slide.notes_slide.notes_text_frame.text.strip()
                    if notes:
                        slide_content.append(f"[Notas del orador]: {notes}")

                if slide_content:
                    slides_text.append(f"--- Diapositiva {idx} ---\n" + "\n".join(slide_content))
            return "\n\n".join(slides_text)
        except Exception as e:
            raise FileExtractionError(f"Error al extraer PPTX: {e}") from e

    @staticmethod
    def extract_text_from_excel(file_path: str) -> str:
        try:
            import openpyxl
            wb = openpyxl.load_workbook(file_path, read_only=True, data_only=True)
            try:
                lines: List[str] = []
                for sheetname in wb.sheetnames:
                    ws = wb[sheetname]
                    lines.append(f"--- Hoja: {sheetname} ---")
                    for row in ws.iter_rows(values_only=True):
                        row_vals = [str(cell) for cell in row if cell is not None]
                        if row_vals:
                            lines.append(" | ".join(row_vals))
                return "\n".join(lines)
            finally:
                wb.close()
        except Exception as openpyxl_exc:
            try:
                import pandas as pd
                excel_data = pd.read_excel(file_path, sheet_name=None)
                lines = []
                for sheet, df in excel_data.items():
                    lines.append(f"--- Hoja: {sheet} ---\n" + df.to_string())
                return "\n\n".join(lines)
            except ImportError as e:
                if Path(file_path).suffix.lower() == ".xls":
                    raise FileExtractionError(
                        "No se pudo leer el archivo .xls porque 'pandas' y 'xlrd' no están instalados. "
                        "Instala pandas y xlrd o convierte el archivo a .xlsx o .csv."
                    ) from e
                raise FileExtractionError(
                    f"Error al extraer Excel ({openpyxl_exc}). Instala 'pandas'/'xlrd' para .xls o convierte a .xlsx/.csv."
                ) from e
            except Exception as e:
                raise FileExtractionError(f"Error al extraer Excel: {e}") from e

    @classmethod
    def extract_text_from_image(cls, file_path: str) -> str:
        try:
            ocr = cls._get_rapidocr()
            result, _ = ocr(file_path)
            if result:
                return "\n".join(line[1] for line in result if len(line) > 1)
            return "[Imagen procesada sin texto detectable]"
        except ImportError:
            pass
        except Exception as e:
            raise FileExtractionError(f"Error en OCR (RapidOCR): {e}") from e

        try:
            import pytesseract
            from PIL import Image
            with Image.open(file_path) as img:
                text = pytesseract.image_to_string(img)
            return text.strip() or "[Imagen procesada sin texto detectable]"
        except ImportError as e:
            raise FileExtractionError(
                f"Imagen {Path(file_path).name}: OCR no instalado localmente (instala rapidocr_onnxruntime o pytesseract)."
            ) from e
        except Exception as e:
            raise FileExtractionError(f"Error en OCR de imagen: {e}") from e

    @staticmethod
    def extract_text_from_txt(file_path: str) -> str:
        raw = Path(file_path).read_bytes()
        for enc in ("utf-8", "utf-8-sig", "cp1252", "latin-1"):
            try:
                return raw.decode(enc)
            except UnicodeDecodeError:
                continue
        return raw.decode("utf-8", errors="replace")

    def process_local_file(self, file_path: str) -> Dict[str, Any]:
        path = Path(file_path)
        if not path.exists():
            return {"success": False, "error": f"Archivo no encontrado: {path.name}", "filename": path.name}

        ext = path.suffix.lower()
        if ext not in self.SUPPORTED_EXTENSIONS:
            return {
                "success": False,
                "error": f"Extensión no soportada: {ext or '(sin extensión)'}",
                "filename": path.name,
            }

        if not self.verify_magic_number(str(path), ext):
            return {
                "success": False,
                "error": f"El archivo '{path.name}' fue rechazado porque su contenido real no coincide con la extensión {ext}.",
                "filename": path.name,
            }

        try:
            if ext == ".pdf":
                content = self.extract_text_from_pdf(str(path))
            elif ext == ".docx":
                content = self.extract_text_from_docx(str(path))
            elif ext == ".pptx":
                content = self.extract_text_from_pptx(str(path))
            elif ext in (".xlsx", ".xls"):
                content = self.extract_text_from_excel(str(path))
            elif ext in (".png", ".jpg", ".jpeg", ".bmp", ".tiff", ".webp", ".gif"):
                content = self.extract_text_from_image(str(path))
            elif ext in TEXT_EXTENSIONS:
                content = self.extract_text_from_txt(str(path))
            else:
                content = self.extract_text_from_txt(str(path))

            return {
                "success": True,
                "text_content": content,
                "filename": path.name,
                "file_type": ext.lstrip(".") or "unknown",
            }
        except Exception as e:
            return {"success": False, "error": str(e), "filename": path.name}

    @classmethod
    def is_supported_file(cls, filename: str) -> bool:
        return Path(filename).suffix.lower() in cls.SUPPORTED_EXTENSIONS
