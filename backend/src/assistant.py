# -*- coding: utf-8 -*-
"""
AIAssistant para Kofu v1.5
Orquestación central: Razonamiento, ingesta offline de documentos y generación ofimática.
"""
import json
import os
import re
import zipfile
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional, Tuple

from pydantic import BaseModel, Field

from file_processor import FileProcessor
from knowledge_base import KnowledgeBase
from office_agent import OfficeAgent, OUTPUT_DIR, ARCHIVOS_DIR, TEMPLATES_DIR
from ollama_client import NoModelAvailableError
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
    ) -> str:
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
                )
                self.reasoning_engine._set_last_model(modelo)
                return texto.strip()
            except NoModelAvailableError:
                if not self._permite_internet(modo):
                    raise
            except Exception:
                if not self._permite_internet(modo):
                    raise

        if self._permite_internet(modo):
            online_res = query_external_llm_fallback(
                prompt,
                api_key=api_key,
                system_prompt=eff_system,
                temperature=float(opts.get("temperature", 0.7)),
            )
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
    ) -> str:
        chunks = self._chunk_text(source_content, chunk_size=5000, overlap=300)
        if len(chunks) == 1:
            return source_content

        summaries: List[str] = []
        for idx, chunk in enumerate(chunks, start=1):
            pct = 10 + int(15 * (idx / len(chunks)))
            self._emit_progress(progress_cb, "map", pct, f"Analizando fragmento {idx}/{len(chunks)} del documento fuente...")
            prompt = (
                f"Extrae los datos clave, hechos, cifras y conceptos relevantes sobre '{focus}' "
                f"del siguiente fragmento ({idx}/{len(chunks)}). Sé preciso y conciso.\n\n"
                f"FRAGMENTO:\n{chunk}"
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
            )
            summaries.append(f"[Parte {idx}]\n{summary}")

        return "\n\n".join(summaries)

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
    ) -> str:
        """
        Genera el contenido para el documento o presentación.
        Si se provee source_content extenso, aplica Map-Reduce antes de sintetizar.
        """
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
            )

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
            options=options,
            default_num_predict=3072,
            default_num_ctx=8192,
        )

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

        # Buscar en paquetes ZIP de templates/packages/*.zip y extraer bajo demanda a CACHE_DIR
        if PACKAGES_DIR.exists():
            cand_lowers = {c.lower() for c in candidates}
            cache_dir = (CACHE_DIR / "templates" / folder).resolve()
            cache_dir.mkdir(parents=True, exist_ok=True)
            for zip_path in sorted(PACKAGES_DIR.glob("*.zip")):
                try:
                    with zipfile.ZipFile(zip_path, "r") as zf:
                        for member in zf.namelist():
                            member_base = os.path.basename(member.replace("\\", "/"))
                            if not member_base or ".." in Path(member.replace("\\", "/")).parts:
                                continue
                            if member_base.lower() in cand_lowers:
                                dest = (cache_dir / member_base).resolve()
                                if not dest.is_relative_to(cache_dir):
                                    continue
                                if not dest.exists():
                                    dest.write_bytes(zf.read(member))
                                return str(dest)
                except Exception:
                    continue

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
    ) -> List[Dict[str, Any]]:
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
                    num_ctx=8192,
                    max_retries=2,
                    options=options,
                )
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
            except NoModelAvailableError:
                if not self._permite_internet(modo):
                    raise
            except Exception:
                if not self._permite_internet(modo):
                    pass

        # Fallback estructurado desde texto/online
        if not context_text.strip():
            context_text = self.research_topic(
                topic, modo=modo, model=model, api_key=api_key, style=theme, options=options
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
    ) -> Dict[str, Any]:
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
            )

        self._emit_progress(progress_cb, "planning", 55, "Estructurando diapositivas...")
        slides = self._plan_presentation_slides(
            topic=topic,
            context_text=context_text,
            theme=theme,
            modo=modo,
            model=model,
            api_key=api_key,
            options=options,
        )

        safe_filename = self.sanitizador.sanitizar_nombre_archivo(
            filename or f"presentacion_{topic[:30].replace(' ', '_')}.pptx"
        )
        if not safe_filename.endswith(".pptx"):
            safe_filename += ".pptx"

        out = output_path or str(OUTPUT_DIR / safe_filename)
        Path(out).resolve().parent.mkdir(parents=True, exist_ok=True)

        template_path = self._resolve_template_path("powerpoint", template, [".potx", ".pptx", ".potm", ".pptm"])
        if not template_path:
            for s in slides:
                s.setdefault("background", True)

        self._emit_progress(progress_cb, "building", 85, "Construyendo archivo PowerPoint (.pptx)...")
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
    ) -> Optional[DocumentOutline]:
        ollama = self.reasoning_engine.ollama_engine
        if ollama is None:
            return None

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
                num_ctx=8192,
                max_retries=2,
                options=options,
            )
            self.reasoning_engine._set_last_model(modelo)
            return outline
        except NoModelAvailableError:
            if not self._permite_internet(modo):
                raise
            return None
        except Exception:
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
    ) -> Dict[str, Any]:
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
            )

        self._emit_progress(progress_cb, "outline", 25, "Diseñando esquema del documento...")
        outline = self._plan_document_outline(
            topic=topic,
            source_summary=prepared_source,
            style=style,
            modo=modo,
            model=model,
            options=options,
        )

        content: List[Dict[str, Any]] = []
        if outline is not None:
            content.append({"type": "document_title", "text": outline.title or topic})
            content.append({"type": "document_subtitle", "text": outline.subtitle or "Informe y Análisis"})

            prev_summary = ""
            total_sec = len(outline.sections)
            for idx, sec in enumerate(outline.sections, start=1):
                pct = 30 + int(55 * (idx / max(1, total_sec)))
                self._emit_progress(progress_cb, "writing", pct, f"Redactando sección {idx}/{total_sec}: {sec.heading}")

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
                sec_body = self._call_llm_text(
                    sec_prompt,
                    modo=modo,
                    model=model,
                    api_key=api_key,
                    options=options,
                    default_num_predict=2048,
                    default_num_ctx=8192,
                )
                content.append({"type": "heading", "text": sec.heading, "level": 2})
                content.append({"type": "paragraph", "text": sec_body})
                prev_summary = f"{sec.heading}: " + ", ".join(sec.key_points[:3])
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

        safe_filename = self.sanitizador.sanitizar_nombre_archivo(
            filename or f"documento_{topic[:30].replace(' ', '_')}.docx"
        )
        if not safe_filename.endswith(".docx"):
            safe_filename += ".docx"

        out = output_path or str(OUTPUT_DIR / safe_filename)
        Path(out).resolve().parent.mkdir(parents=True, exist_ok=True)

        template_path = self._resolve_template_path("word", template, [".dotx", ".docx", ".docm"])

        self._emit_progress(progress_cb, "building", 90, "Construyendo archivo Word (.docx)...")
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
