# -*- coding: utf-8 -*-
"""
AIAssistant para Kofu v1.5
Orquestación central: Razonamiento, ingesta offline de documentos y generación ofimática.
"""
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
import os
import re
import tempfile
import threading
import zipfile
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional, Tuple

from pydantic import BaseModel, Field

from file_processor import FileProcessor
from knowledge_base import KnowledgeBase
from office_agent import OfficeAgent, OUTPUT_DIR, ARCHIVOS_DIR, TEMPLATES_DIR
from ollama_client import GenerationCancelledError, NoModelAvailableError
from paths import CACHE_DIR, PACKAGES_DIR
from reasoning import ChainOfThought, HybridReasoningEngine, ReasoningStep, query_external_llm_fallback
from sanitization import SanitizadorEntrada, TypoCorrector

ProgressCallback = Optional[Callable[[str, int, str], None]]


class DocumentSectionPlan(BaseModel):
    heading: str
    key_points: List[str] = Field(default_factory=list)
    include_table: bool = False


class DocumentOutline(BaseModel):
    title: str
    subtitle: str = "Informe y Análisis Detallado"
    sections: List[DocumentSectionPlan] = Field(min_length=1)


class SlideItemPlan(BaseModel):
    title: str
    layout: int = 1
    subtitle: str = ""
    bullets: List[str] = Field(default_factory=list)
    text: str = ""
    notes: str = ""


class PresentationOutline(BaseModel):
    slides: List[SlideItemPlan] = Field(min_length=1)


class AIAssistant:
    def __init__(self, use_ollama: bool = True):
        self.sanitizador = SanitizadorEntrada()
        self.typo_corrector = TypoCorrector()
        self.office_agent = OfficeAgent()
        self.file_processor = FileProcessor()
        self.knowledge_base = KnowledgeBase()
        self.reasoning_engine = HybridReasoningEngine(use_ollama=use_ollama)
        self.chain_of_thought = ChainOfThought()
        self._zip_index_lock = threading.Lock()
        self._zip_template_index: Dict[str, Path] = {}
        self._zip_template_members: Dict[str, str] = {}
        self._zip_index_stamp: Optional[Tuple[Tuple[str, int], ...]] = None

    @staticmethod
    def _check_cancelled(cancel_event: Optional[threading.Event]) -> None:
        if cancel_event is not None and cancel_event.is_set():
            raise GenerationCancelledError("Generación cancelada por el usuario.")

    @staticmethod
    def _ensure_min_ctx_for_source(
        options: Optional[Dict[str, Any]],
        source_text: Optional[str],
        min_ctx: int = 8192,
        threshold: int = 1000,
    ) -> Optional[Dict[str, Any]]:
        if not source_text or len(source_text) <= threshold:
            return options
        opts = dict(options or {})
        try:
            cur = int(opts.get("num_ctx") or 0)
        except (TypeError, ValueError):
            cur = 0
        opts["num_ctx"] = max(cur, min_ctx)
        return opts

    @staticmethod
    def _get_max_workers() -> int:
        try:
            val = int(os.getenv("KOFU_MAX_WORKERS", "1"))
            return max(1, min(val, 8))
        except ValueError:
            return 1

    @staticmethod
    def _permite_internet(modo: str) -> bool:
        return (modo or "").lower() == "online"

    @staticmethod
    def _emit_progress(progress_cb: ProgressCallback, stage: str, percent: int, message: str) -> None:
        if progress_cb is not None:
            try:
                progress_cb(stage, max(0, min(100, int(percent))), message)
            except Exception:
                pass

    def _preparar_entrada(self, user_input: str) -> str:
        limpio = self.sanitizador.limpiar_texto(user_input)
        return self.typo_corrector.correct_text(limpio)

    def get_office_tips(self, software: str) -> List[str]:
        sw = (software or "").strip().lower()
        if any(k in sw for k in ("powerpoint", "ppt", "pptx", "presentacion", "presentación")):
            return list(self.knowledge_base.POWERPOINT_TIPS)
        if any(k in sw for k in ("word", "doc", "docx", "documento")):
            return list(self.knowledge_base.WORD_TIPS)
        return list(self.knowledge_base.WORD_TIPS) + list(self.knowledge_base.POWERPOINT_TIPS)

    def process_request(
        self,
        user_input: str,
        modo: str = "local",
        model: Optional[str] = None,
        api_key: Optional[str] = None,
        options: Optional[Dict[str, Any]] = None,
    ) -> Tuple[str, List[ReasoningStep]]:
        entrada = self._preparar_entrada(user_input)
        response, steps, _ = self.reasoning_engine.reason(
            entrada,
            allow_external=self._permite_internet(modo),
            model=model,
            api_key=api_key,
            options=options,
        )
        return response, steps

    def direct_reason(
        self,
        user_input: str,
        modo: str = "local",
        model: Optional[str] = None,
        api_key: Optional[str] = None,
        options: Optional[Dict[str, Any]] = None,
    ) -> Tuple[str, List[ReasoningStep]]:
        entrada = self._preparar_entrada(user_input)
        response, steps, _ = self.reasoning_engine.direct_reason(
            entrada,
            allow_external=self._permite_internet(modo),
            model=model,
            api_key=api_key,
            options=options,
        )
        return response, steps

    def prepare_stream_model(self, modo: str = "local", model: Optional[str] = None) -> Optional[str]:
        if self._permite_internet(modo):
            return model
        ollama = self.reasoning_engine.ollama_engine
        if ollama is None:
            raise NoModelAvailableError()
        return ollama.resolve_model(model)

    def stream_chat(
        self,
        user_input: str,
        direct: bool = False,
        modo: str = "local",
        model: Optional[str] = None,
        api_key: Optional[str] = None,
        options: Optional[Dict[str, Any]] = None,
        stream_cb: Optional[Callable[[str], None]] = None,
        cancel_event: Optional[threading.Event] = None,
    ) -> Tuple[str, List[ReasoningStep], Optional[str]]:
        entrada = self._preparar_entrada(user_input)
        allow_ext = self._permite_internet(modo)
        if direct:
            return self.reasoning_engine.stream_direct_reason(
                entrada,
                allow_external=allow_ext,
                model=model,
                api_key=api_key,
                options=options,
                stream_cb=stream_cb,
                cancel_event=cancel_event,
            )
        return self.reasoning_engine.stream_reason(
            entrada,
            allow_external=allow_ext,
            model=model,
            api_key=api_key,
            options=options,
            stream_cb=stream_cb,
            cancel_event=cancel_event,
        )

    def _call_llm_text(
        self,
        prompt: str,
        modo: str = "local",
        model: Optional[str] = None,
        api_key: Optional[str] = None,
        system_prompt: Optional[str] = None,
        options: Optional[Dict[str, Any]] = None,
        default_num_predict: int = 2048,
        default_num_ctx: int = 8192,
        cancel_event: Optional[threading.Event] = None,
    ) -> str:
        self._check_cancelled(cancel_event)
        opts = dict(options or {})
        opts.setdefault("num_predict", default_num_predict)
        opts.setdefault("num_ctx", default_num_ctx)
        eff_system = system_prompt or opts.get("system_prompt") or (
            "Eres un redactor académico y profesional de alto nivel. Responde en español con excelente sintaxis."
        )

        ollama = self.reasoning_engine.ollama_engine
        if ollama is not None:
            try:
                texto, modelo = ollama.razonar(
                    prompt,
                    model=model,
                    system_prompt=eff_system,
                    options=opts,
                    cancel_event=cancel_event,
                )
                self._check_cancelled(cancel_event)
                self.reasoning_engine._set_last_model(modelo)
                return texto.strip()
            except GenerationCancelledError:
                raise
            except NoModelAvailableError:
                self._check_cancelled(cancel_event)
                if not self._permite_internet(modo):
                    raise
            except Exception:
                self._check_cancelled(cancel_event)
                if not self._permite_internet(modo):
                    raise

        self._check_cancelled(cancel_event)
        if self._permite_internet(modo):
            online_res = query_external_llm_fallback(
                prompt,
                api_key=api_key,
                system_prompt=eff_system,
                temperature=float(opts.get("temperature") if opts.get("temperature") is not None else 0.7),
            )
            self._check_cancelled(cancel_event)
            if online_res:
                return online_res

        raise NoModelAvailableError()

    @staticmethod
    def _chunk_text(text: str, chunk_size: int = 5000, overlap: int = 300) -> List[str]:
        if len(text) <= chunk_size:
            return [text]
        chunks: List[str] = []
        start = 0
        while start < len(text):
            end = min(len(text), start + chunk_size)
            chunks.append(text[start:end])
            if end >= len(text):
                break
            start = max(start + 1, end - overlap)
        return chunks

    def _summarize_long_source(
        self,
        source_content: str,
        focus: str,
        modo: str = "local",
        model: Optional[str] = None,
        api_key: Optional[str] = None,
        options: Optional[Dict[str, Any]] = None,
        progress_cb: ProgressCallback = None,
        cancel_event: Optional[threading.Event] = None,
    ) -> str:
        self._check_cancelled(cancel_event)
        chunks = self._chunk_text(source_content, chunk_size=5000, overlap=300)
        if len(chunks) == 1:
            return source_content

        total_chunks = len(chunks)
        summaries: List[Optional[str]] = [None] * total_chunks
        progress_lock = threading.Lock()
        completed_count = 0

        def process_chunk(i: int, chunk_text: str) -> Tuple[int, str]:
            nonlocal completed_count
            self._check_cancelled(cancel_event)
            idx = i + 1
            prompt = (
                f"Extrae los datos clave, hechos, cifras y conceptos relevantes sobre '{focus}' "
                f"del siguiente fragmento ({idx}/{total_chunks}). Sé preciso y conciso.\n\n"
                f"FRAGMENTO:\n{chunk_text}"
            )
            summary = self._call_llm_text(
                prompt,
                modo=modo,
                model=model,
                api_key=api_key,
                system_prompt="Eres un analista de síntesis documental. Extrae hechos clave sin inventar datos.",
                options=options,
                default_num_predict=1024,
                default_num_ctx=8192,
                cancel_event=cancel_event,
            )
            self._check_cancelled(cancel_event)
            with progress_lock:
                completed_count += 1
                pct = 10 + int(15 * (completed_count / total_chunks))
                self._emit_progress(
                    progress_cb,
                    "map",
                    pct,
                    f"Analizando fragmento {completed_count}/{total_chunks} del documento fuente...",
                )
            return i, f"[Parte {idx}]\n{summary}"

        max_workers = self._get_max_workers()
        if max_workers > 1 and total_chunks > 1:
            executor = ThreadPoolExecutor(max_workers=min(max_workers, total_chunks), thread_name_prefix="kofu-map")
            futures = [executor.submit(process_chunk, i, ch) for i, ch in enumerate(chunks)]
            try:
                for fut in as_completed(futures):
                    self._check_cancelled(cancel_event)
                    pos, text = fut.result()
                    summaries[pos] = text
            except Exception:
                for fut in futures:
                    fut.cancel()
                executor.shutdown(wait=False, cancel_futures=True)
                raise
            else:
                executor.shutdown(wait=True)
        else:
            for i, ch in enumerate(chunks):
                self._check_cancelled(cancel_event)
                pos, text = process_chunk(i, ch)
                summaries[pos] = text

        self._check_cancelled(cancel_event)
        return "\n\n".join(s for s in summaries if s is not None)

    def research_topic(
        self,
        topic: str,
        modo: str = "local",
        model: Optional[str] = None,
        api_key: Optional[str] = None,
        style: str = "profesional",
        source_content: Optional[str] = None,
        options: Optional[Dict[str, Any]] = None,
        progress_cb: ProgressCallback = None,
        cancel_event: Optional[threading.Event] = None,
    ) -> str:
        """
        Genera el contenido para el documento o presentación.
        Si se provee source_content extenso, aplica Map-Reduce antes de sintetizar.
        """
        self._check_cancelled(cancel_event)
        self._emit_progress(progress_cb, "research", 10, f"Investigando y estructurando '{topic}'...")
        prepared_source = source_content
        if source_content and len(source_content) > 6000:
            prepared_source = self._summarize_long_source(
                source_content,
                focus=topic,
                modo=modo,
                model=model,
                api_key=api_key,
                options=options,
                progress_cb=progress_cb,
                cancel_event=cancel_event,
            )

        self._check_cancelled(cancel_event)
        eff_options = self._ensure_min_ctx_for_source(options, prepared_source)

        if prepared_source:
            prompt = (
                f"Actúa como un redactor profesional con tono {style}. A partir de la siguiente información extraída, "
                f"genera un texto completo, exhaustivo y bien estructurado sobre '{topic}'.\n"
                "Organízalo en subtítulos (usando formato ## Subtítulo), listas con viñetas cuando sea útil y párrafos detallados.\n\n"
                f"INFORMACIÓN BASE:\n{prepared_source}"
            )
        else:
            prompt = (
                f"Actúa como un experto redactor con tono {style}. Escribe un documento detallado, estructurado y profundo sobre '{topic}'.\n"
                "Estructura el contenido con subtítulos (usando ## Nombre de sección), explicaciones profundas, "
                "análisis conceptual, casos prácticos y conclusiones claras."
            )

        return self._call_llm_text(
            prompt,
            modo=modo,
            model=model,
            api_key=api_key,
            options=eff_options,
            default_num_predict=3072,
            default_num_ctx=8192,
            cancel_event=cancel_event,
        )

    def _get_zip_template_index(self) -> Tuple[Dict[str, Path], Dict[str, str]]:
        if not PACKAGES_DIR.exists():
            return {}, {}
        zips = sorted(PACKAGES_DIR.glob("*.zip"))
        stamp = tuple((str(zp), zp.stat().st_mtime_ns) for zp in zips if zp.exists())
        with self._zip_index_lock:
            if self._zip_index_stamp == stamp:
                return self._zip_template_index, self._zip_template_members
            index: Dict[str, Path] = {}
            members: Dict[str, str] = {}
            for zp in zips:
                try:
                    with zipfile.ZipFile(zp, "r") as zf:
                        names = zf.namelist()
                        if len(names) > 1000:
                            continue
                        for member in names:
                            norm = member.replace("\\", "/")
                            member_base = os.path.basename(norm)
                            if not member_base or ".." in Path(norm).parts:
                                continue
                            key = member_base.lower()
                            if key not in index:
                                index[key] = zp
                                members[key] = member
                except Exception:
                    continue
            self._zip_template_index = index
            self._zip_template_members = members
            self._zip_index_stamp = stamp
            return self._zip_template_index, self._zip_template_members

    def _resolve_template_path(self, folder: str, template: Optional[str], default_exts: List[str]) -> Optional[str]:
        if not template:
            return None

        clean_name = os.path.basename(template.replace("\\", "/")).strip()
        if not clean_name or ".." in clean_name:
            return None

        templates_root = TEMPLATES_DIR.resolve()
        folder_dir = (TEMPLATES_DIR / folder).resolve()
        if not folder_dir.is_relative_to(templates_root):
            return None

        candidates = [clean_name]
        stem = Path(clean_name).stem
        for ext in default_exts:
            candidates.append(f"{clean_name}{ext}")
            candidates.append(f"{stem}{ext}")

        for cand_name in candidates:
            cand_path = (folder_dir / cand_name).resolve()
            if cand_path.is_relative_to(folder_dir) and cand_path.exists() and cand_path.is_file():
                return str(cand_path)

        # Buscar en índice O(1) de paquetes ZIP de templates/packages/*.zip y extraer bajo demanda a CACHE_DIR
        if PACKAGES_DIR.exists():
            zip_index, zip_members = self._get_zip_template_index()
            if zip_index:
                cache_dir = (CACHE_DIR / "templates" / folder).resolve()
                cache_dir.mkdir(parents=True, exist_ok=True)
                for cand in candidates:
                    key = cand.lower()
                    if key in zip_index:
                        zip_path = zip_index[key]
                        member = zip_members[key]
                        member_base = os.path.basename(member.replace("\\", "/"))
                        dest = (cache_dir / member_base).resolve()
                        if not dest.is_relative_to(cache_dir):
                            continue
                        with self._zip_index_lock:
                            if not dest.exists():
                                tmp_path = None
                                try:
                                    max_zip_entries = 1000
                                    max_extract_bytes = 50 * 1024 * 1024  # 50 MB
                                    with zipfile.ZipFile(zip_path, "r") as zf:
                                        infos = zf.infolist()
                                        if len(infos) > max_zip_entries:
                                            continue
                                        info = zf.getinfo(member)
                                        if info.file_size > max_extract_bytes:
                                            continue
                                        buf = bytearray()
                                        total_read = 0
                                        with zf.open(info, "r") as member_stream:
                                            while True:
                                                chunk = member_stream.read(65536)
                                                if not chunk:
                                                    break
                                                total_read += len(chunk)
                                                if total_read > max_extract_bytes:
                                                    raise ValueError("ZIP member exceeds decompressed size limit")
                                                buf.extend(chunk)
                                    fd, tmp_name = tempfile.mkstemp(prefix=f".{member_base}.", suffix=".tmp", dir=str(cache_dir))
                                    tmp_path = Path(tmp_name)
                                    with os.fdopen(fd, "wb") as tmp_file:
                                        tmp_file.write(bytes(buf))
                                    os.replace(str(tmp_path), str(dest))
                                    tmp_path = None
                                except Exception:
                                    if tmp_path is not None:
                                        tmp_path.unlink(missing_ok=True)
                                    continue
                        return str(dest)

        return None

    def _plan_presentation_slides(
        self,
        topic: str,
        context_text: str,
        theme: str,
        modo: str,
        model: Optional[str],
        api_key: Optional[str],
        options: Optional[Dict[str, Any]],
        cancel_event: Optional[threading.Event] = None,
    ) -> List[Dict[str, Any]]:
        self._check_cancelled(cancel_event)
        eff_options = self._ensure_min_ctx_for_source(options, context_text)
        prompt_json = (
            f"Diseña una presentación ejecutiva de alta calidad (estilo {theme}) sobre '{topic}'.\n"
            "Devuelve ÚNICAMENTE un objeto JSON válido con la clave 'slides', siendo una lista de 6 a 12 objetos.\n"
            "La primera diapositiva debe tener layout=0 (portada) con 'title' y 'subtitle'.\n"
            "Las siguientes diapositivas deben tener layout=1 (contenido) con:\n"
            "- 'title': título conciso\n"
            "- 'bullets': lista de 3 a 6 puntos clave claros y sustanciales\n"
            "- 'notes': notas breves del orador\n\n"
            f"MATERIAL DE REFERENCIA:\n{context_text[:10000]}"
        )

        ollama = self.reasoning_engine.ollama_engine
        if ollama is not None:
            try:
                outline, modelo = ollama.generate_json(
                    prompt_json,
                    schema_model=PresentationOutline,
                    model=model,
                    system_prompt="Eres un diseñador de presentaciones ejecutivas. Devuelve únicamente JSON válido.",
                    num_predict=3072,
                    num_ctx=4096,
                    max_retries=2,
                    options=eff_options,
                    cancel_event=cancel_event,
                )
                self._check_cancelled(cancel_event)
                self.reasoning_engine._set_last_model(modelo)
                slides_out: List[Dict[str, Any]] = []
                for idx, s in enumerate(outline.slides):
                    text_body = "\n".join(f"- {b}" for b in s.bullets if b.strip()) if s.bullets else s.text
                    slides_out.append({
                        "title": s.title,
                        "layout": 0 if idx == 0 else s.layout,
                        "subtitle": s.subtitle,
                        "text": text_body,
                        "notes": s.notes,
                    })
                return slides_out
            except (NoModelAvailableError, GenerationCancelledError) as exc:
                if isinstance(exc, GenerationCancelledError):
                    raise
                if not self._permite_internet(modo):
                    raise
            except Exception:
                self._check_cancelled(cancel_event)
                if not self._permite_internet(modo):
                    pass

        # Fallback estructurado desde texto/online
        self._check_cancelled(cancel_event)
        if not context_text.strip():
            context_text = self.research_topic(
                topic,
                modo=modo,
                model=model,
                api_key=api_key,
                style=theme,
                options=eff_options,
                cancel_event=cancel_event,
            )

        slides: List[Dict[str, Any]] = [
            {"title": topic, "layout": 0, "subtitle": "Presentación elaborada con Kofu AI"}
        ]
        sections = re.split(r"\n(?=##?\s+)", context_text)
        for i, sec in enumerate(sections[:10]):
            lines = [l.strip() for l in sec.split("\n") if l.strip()]
            if lines:
                sec_title = lines[0].lstrip("#").strip() or f"Punto Clave {i + 1}"
                sec_body = "\n".join(lines[1:])
                slides.append({"title": sec_title, "layout": 1, "text": sec_body})
        return slides

    def create_presentation(
        self,
        topic: str,
        output_path: Optional[str] = None,
        theme: str = "professional",
        modo: str = "local",
        filename: Optional[str] = None,
        template: Optional[str] = None,
        model: Optional[str] = None,
        api_key: Optional[str] = None,
        source_content: Optional[str] = None,
        options: Optional[Dict[str, Any]] = None,
        progress_cb: ProgressCallback = None,
        cancel_event: Optional[threading.Event] = None,
    ) -> Dict[str, Any]:
        self._check_cancelled(cancel_event)
        self._emit_progress(progress_cb, "init", 5, f"Iniciando presentación sobre '{topic}'...")

        context_text = ""
        if source_content:
            context_text = self._summarize_long_source(
                source_content,
                focus=topic,
                modo=modo,
                model=model,
                api_key=api_key,
                options=options,
                progress_cb=progress_cb,
                cancel_event=cancel_event,
            )
        else:
            context_text = self.research_topic(
                topic,
                modo=modo,
                model=model,
                api_key=api_key,
                style=theme,
                options=options,
                progress_cb=progress_cb,
                cancel_event=cancel_event,
            )

        self._check_cancelled(cancel_event)
        self._emit_progress(progress_cb, "planning", 55, "Estructurando diapositivas...")
        slides = self._plan_presentation_slides(
            topic=topic,
            context_text=context_text,
            theme=theme,
            modo=modo,
            model=model,
            api_key=api_key,
            options=options,
            cancel_event=cancel_event,
        )

        self._check_cancelled(cancel_event)
        safe_filename = self.sanitizador.sanitizar_nombre_archivo(
            filename or f"presentacion_{topic[:30].replace(' ', '_')}.pptx"
        )
        if not safe_filename.lower().endswith(".pptx"):
            safe_filename += ".pptx"

        out = output_path or str(OUTPUT_DIR / safe_filename)
        template_path = self._resolve_template_path("powerpoint", template, [".potx", ".pptx", ".potm", ".pptm"])
        if not template_path:
            for s in slides:
                s.setdefault("background", True)

        self._check_cancelled(cancel_event)
        Path(out).resolve().parent.mkdir(parents=True, exist_ok=True)
        self._emit_progress(progress_cb, "building", 85, "Construyendo archivo PowerPoint (.pptx)...")
        self._check_cancelled(cancel_event)
        result = self.office_agent.create_powerpoint(out, slides, template_path=template_path, theme=theme)
        result["filename"] = Path(out).name
        self._emit_progress(progress_cb, "done", 100, "Presentación completada.")
        return result

    def _plan_document_outline(
        self,
        topic: str,
        source_summary: Optional[str],
        style: str,
        modo: str,
        model: Optional[str],
        options: Optional[Dict[str, Any]],
        cancel_event: Optional[threading.Event] = None,
    ) -> Optional[DocumentOutline]:
        self._check_cancelled(cancel_event)
        ollama = self.reasoning_engine.ollama_engine
        if ollama is None:
            return None

        eff_options = self._ensure_min_ctx_for_source(options, source_summary)
        ref_block = f"\n\nMATERIAL DE REFERENCIA:\n{source_summary[:8000]}" if source_summary else ""
        prompt = (
            f"Diseña la estructura de un documento profesional (tono {style}) sobre '{topic}'.\n"
            "Devuelve ÚNICAMENTE un objeto JSON válido con:\n"
            "- 'title': título formal del documento\n"
            "- 'subtitle': subtítulo descriptivo\n"
            "- 'sections': lista de 4 a 7 secciones, cada una con:\n"
            "  - 'heading': título de la sección\n"
            "  - 'key_points': lista de 3 a 5 puntos clave a desarrollar\n"
            "  - 'include_table': boolean (true en 1 sección si conviene una tabla comparativa o de resumen)"
            f"{ref_block}"
        )
        try:
            outline, modelo = ollama.generate_json(
                prompt,
                schema_model=DocumentOutline,
                model=model,
                system_prompt="Eres un arquitecto editorial. Devuelve únicamente JSON válido.",
                num_predict=1536,
                num_ctx=4096,
                max_retries=2,
                options=eff_options,
                cancel_event=cancel_event,
            )
            self._check_cancelled(cancel_event)
            self.reasoning_engine._set_last_model(modelo)
            return outline
        except (NoModelAvailableError, GenerationCancelledError) as exc:
            if isinstance(exc, GenerationCancelledError):
                raise
            if not self._permite_internet(modo):
                raise
            return None
        except Exception:
            self._check_cancelled(cancel_event)
            return None

    def create_document(
        self,
        topic: str,
        output_path: Optional[str] = None,
        style: str = "professional",
        modo: str = "local",
        filename: Optional[str] = None,
        template: Optional[str] = None,
        model: Optional[str] = None,
        api_key: Optional[str] = None,
        source_content: Optional[str] = None,
        options: Optional[Dict[str, Any]] = None,
        progress_cb: ProgressCallback = None,
        cancel_event: Optional[threading.Event] = None,
    ) -> Dict[str, Any]:
        self._check_cancelled(cancel_event)
        self._emit_progress(progress_cb, "init", 5, f"Iniciando documento sobre '{topic}'...")

        prepared_source: Optional[str] = None
        if source_content:
            prepared_source = self._summarize_long_source(
                source_content,
                focus=topic,
                modo=modo,
                model=model,
                api_key=api_key,
                options=options,
                progress_cb=progress_cb,
                cancel_event=cancel_event,
            )

        self._check_cancelled(cancel_event)
        self._emit_progress(progress_cb, "outline", 25, "Diseñando esquema del documento...")
        outline = self._plan_document_outline(
            topic=topic,
            source_summary=prepared_source,
            style=style,
            modo=modo,
            model=model,
            options=options,
            cancel_event=cancel_event,
        )

        self._check_cancelled(cancel_event)
        content: List[Dict[str, Any]] = []
        if outline is not None:
            content.append({"type": "document_title", "text": outline.title or topic})
            content.append({"type": "document_subtitle", "text": outline.subtitle or "Informe y Análisis"})

            total_sec = len(outline.sections)
            section_bodies: List[Optional[str]] = [None] * total_sec
            progress_lock = threading.Lock()
            completed_count = 0

            def write_section(i: int, sec: DocumentSectionPlan) -> Tuple[int, str]:
                nonlocal completed_count
                self._check_cancelled(cancel_event)
                prev_summary = ""
                if i > 0:
                    prev_sec = outline.sections[i - 1]
                    prev_summary = f"{prev_sec.heading}: " + ", ".join(prev_sec.key_points[:3])

                points_str = "\n".join(f"- {p}" for p in sec.key_points)
                table_hint = (
                    "Incluye una tabla en formato Markdown (| Col1 | Col2 |) que sintetice datos o comparativas clave."
                    if sec.include_table
                    else ""
                )
                ref_ctx = f"\n\nINFORMACIÓN DE REFERENCIA:\n{prepared_source[:6000]}" if prepared_source else ""
                prev_ctx = f"\nResumen de lo ya cubierto previamente: {prev_summary}" if prev_summary else ""

                sec_prompt = (
                    f"Redacta la sección '{sec.heading}' para el documento '{outline.title}' (tono {style}).\n"
                    f"Puntos clave a cubrir en profundidad:\n{points_str}\n"
                    f"{table_hint}{prev_ctx}{ref_ctx}\n\n"
                    "Usa Markdown limpio (párrafos desarrollados, subencabezados ### si aplica, listas con viñetas - ). "
                    "No repitas el título principal de la sección al inicio."
                )
                sec_options = self._ensure_min_ctx_for_source(options, prepared_source)
                sec_body = self._call_llm_text(
                    sec_prompt,
                    modo=modo,
                    model=model,
                    api_key=api_key,
                    options=sec_options,
                    default_num_predict=2048,
                    default_num_ctx=8192,
                    cancel_event=cancel_event,
                )
                self._check_cancelled(cancel_event)
                with progress_lock:
                    completed_count += 1
                    pct = 30 + int(55 * (completed_count / max(1, total_sec)))
                    self._emit_progress(
                        progress_cb,
                        "writing",
                        pct,
                        f"Redactando sección {completed_count}/{total_sec}: {sec.heading}",
                    )
                return i, sec_body

            max_workers = self._get_max_workers()
            if max_workers > 1 and total_sec > 1:
                executor = ThreadPoolExecutor(max_workers=min(max_workers, total_sec), thread_name_prefix="kofu-doc")
                futures = [executor.submit(write_section, i, sec) for i, sec in enumerate(outline.sections)]
                try:
                    for fut in as_completed(futures):
                        self._check_cancelled(cancel_event)
                        pos, body = fut.result()
                        section_bodies[pos] = body
                except Exception:
                    for fut in futures:
                        fut.cancel()
                    executor.shutdown(wait=False, cancel_futures=True)
                    raise
                else:
                    executor.shutdown(wait=True)
            else:
                for i, sec in enumerate(outline.sections):
                    self._check_cancelled(cancel_event)
                    pos, body = write_section(i, sec)
                    section_bodies[pos] = body

            for i, sec in enumerate(outline.sections):
                content.append({"type": "heading", "text": sec.heading, "level": 2})
                content.append({"type": "paragraph", "text": section_bodies[i] or ""})
        else:
            research = self.research_topic(
                topic,
                modo=modo,
                model=model,
                api_key=api_key,
                style=style,
                source_content=prepared_source,
                options=options,
                progress_cb=progress_cb,
                cancel_event=cancel_event,
            )
            content = [
                {"type": "document_title", "text": topic},
                {"type": "document_subtitle", "text": "Informe y Análisis Exhaustivo"},
            ]
            sections = re.split(r"\n(?=##?\s+)", research)
            for sec in sections:
                lines = [l for l in sec.split("\n") if l.strip()]
                if not lines:
                    continue
                if lines[0].startswith("#"):
                    heading_text = lines[0].lstrip("#").strip()
                    content.append({"type": "heading", "text": heading_text, "level": 2})
                    body = "\n".join(lines[1:])
                    if body.strip():
                        content.append({"type": "paragraph", "text": body})
                else:
                    content.append({"type": "paragraph", "text": sec})

        self._check_cancelled(cancel_event)
        safe_filename = self.sanitizador.sanitizar_nombre_archivo(
            filename or f"documento_{topic[:30].replace(' ', '_')}.docx"
        )
        if not safe_filename.lower().endswith(".docx"):
            safe_filename += ".docx"

        out = output_path or str(OUTPUT_DIR / safe_filename)
        template_path = self._resolve_template_path("word", template, [".dotx", ".docx", ".docm"])

        self._check_cancelled(cancel_event)
        Path(out).resolve().parent.mkdir(parents=True, exist_ok=True)
        self._emit_progress(progress_cb, "building", 90, "Construyendo archivo Word (.docx)...")
        self._check_cancelled(cancel_event)
        result = self.office_agent.create_word_document(out, content, template_path=template_path, style=style)
        result["filename"] = Path(out).name
        self._emit_progress(progress_cb, "done", 100, "Documento completado.")
        return result

    def digest_file(
        self,
        file_path: str,
        output_path: Optional[str] = None,
        instrucciones: Optional[str] = None,
        model: Optional[str] = None,
        api_key: Optional[str] = None,
        modo: str = "local",
        options: Optional[Dict[str, Any]] = None,
    ) -> Dict[str, Any]:
        extraido = self.file_processor.process_local_file(file_path)
        if not extraido.get("success"):
            return extraido

        texto_crudo = extraido.get("text_content", "")
        prompt_instruccion = instrucciones or "Resume y organiza los puntos más relevantes del siguiente documento:"

        if len(texto_crudo) > 6000:
            texto_preparado = self._summarize_long_source(
                texto_crudo,
                focus=prompt_instruccion,
                modo=modo,
                model=model,
                api_key=api_key,
                options=options,
            )
        else:
            texto_preparado = texto_crudo

        prompt = f"{prompt_instruccion}\n\nCONTENIDO:\n{texto_preparado}"
        digestion = self._call_llm_text(
            prompt,
            modo=modo,
            model=model,
            api_key=api_key,
            options=options,
            default_num_predict=2048,
            default_num_ctx=8192,
        )

        resultado = {"success": True, "filename": extraido.get("filename", ""), "digestion": digestion}

        if output_path:
            out_p = Path(output_path).resolve()
            out_p.parent.mkdir(parents=True, exist_ok=True)
            out_p.write_text(digestion, encoding="utf-8")
            resultado["output_path"] = str(out_p)

        return resultado
