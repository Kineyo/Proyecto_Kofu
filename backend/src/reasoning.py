# -*- coding: utf-8 -*-
"""
Motor de razonamiento para Kofu v1.5
Híbrido: Detección inteligente de intenciones + Ollama local + Fallback online seguro.
"""
from concurrent.futures import ThreadPoolExecutor
import os
import re
import threading
import time
from typing import Any, Dict, List, Optional, Tuple

import requests
from config import CONTEXT_EXPIRATION_HOURS
from paths import CACHE_DIR
from ollama_client import OllamaEngine, NoModelAvailableError


class ReasoningStep:
    def __init__(self, step_num: int, thought: str, evidence: str = ""):
        self.step_num = step_num
        self.thought = thought
        self.evidence = evidence

    def __str__(self):
        return f"Paso {self.step_num}: {self.thought}" + (f" ({self.evidence})" if self.evidence else "")


class ChainOfThought:
    def __init__(self):
        self.steps: List[str] = []

    def add_step(self, step: str):
        self.steps.append(step)

    def get_chain(self) -> str:
        return "\n".join(f"{i + 1}. {s}" for i, s in enumerate(self.steps))

    def explain(self) -> str:
        return f"Proceso de razonamiento:\n{self.get_chain()}\n\nConclusión generada."


def query_external_llm_fallback(
    prompt: str,
    api_key: Optional[str] = None,
    system_prompt: Optional[str] = None,
    temperature: float = 0.7,
) -> Optional[str]:
    """Fallback seguro a LLMs en la nube cuando se especifica en modo online."""
    key = (api_key or "").strip()

    if key:
        # 1. Keys OpenAI (sk-...) se envían únicamente a OpenAI
        if key.startswith("sk-"):
            messages = []
            if system_prompt:
                messages.append({"role": "system", "content": system_prompt})
            messages.append({"role": "user", "content": prompt})
            try:
                resp = requests.post(
                    "https://api.openai.com/v1/chat/completions",
                    headers={"Authorization": f"Bearer {key}", "Content-Type": "application/json"},
                    json={
                        "model": "gpt-4o-mini",
                        "messages": messages,
                        "temperature": temperature,
                    },
                    timeout=45,
                )
                if resp.status_code == 200:
                    return resp.json()["choices"][0]["message"]["content"].strip()
            except Exception:
                pass
            return None

        # 2. Keys no-sk (ej. Google Gemini AIza...) se envían a Gemini
        try:
            url = "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.0-flash:generateContent"
            headers = {
                "Content-Type": "application/json",
                "x-goog-api-key": key,
            }
            full_text = f"{system_prompt}\n\n{prompt}" if system_prompt else prompt
            payload = {
                "contents": [{"parts": [{"text": full_text}]}],
                "generationConfig": {"temperature": temperature},
            }
            resp = requests.post(url, headers=headers, json=payload, timeout=45)
            if resp.status_code == 200:
                data = resp.json()
                return data["candidates"][0]["content"]["parts"][0]["text"].strip()
        except Exception:
            pass

    env_api_key = (os.getenv("OPENAI_API_KEY") or "").strip()
    if env_api_key:
        messages = []
        if system_prompt:
            messages.append({"role": "system", "content": system_prompt})
        messages.append({"role": "user", "content": prompt})
        try:
            resp = requests.post(
                "https://api.openai.com/v1/chat/completions",
                headers={"Authorization": f"Bearer {env_api_key}", "Content-Type": "application/json"},
                json={
                    "model": "gpt-4o-mini",
                    "messages": messages,
                    "temperature": temperature,
                },
                timeout=45,
            )
            if resp.status_code == 200:
                return resp.json()["choices"][0]["message"]["content"].strip()
        except Exception:
            pass

    return None


class ReasoningEngine:
    """Motor de intenciones y respuestas base para Kofu."""

    def _extract_topic(self, text: str) -> str:
        for pattern in (
            r"(?:sobre|acerca de|de|del tema)\s+(.+?)(?:\?|$|,|\.)",
            r"(?:crear|hacer|generar|elaborar)\s+(?:un\s+|una\s+)?(?:documento|presentaci[oó]n|texto|informe)\s+(?:de|sobre)?\s*(.+?)(?:\?|$|,|\.)",
        ):
            match = re.search(pattern, text, re.IGNORECASE)
            if match:
                return match.group(1).strip()
        return text.strip()

    def reason(self, user_input: str) -> Tuple[str, List[ReasoningStep]]:
        steps = [ReasoningStep(1, "Analizando intención del usuario", user_input)]
        topic = self._extract_topic(user_input)
        if topic and topic != user_input:
            steps.append(ReasoningStep(2, f"Tema identificado: {topic}"))

        low = user_input.lower()
        if any(w in low for w in ("powerpoint", "presentación", "presentacion", "diapositivas", "ppt")):
            return (
                f"Puedo crear una presentación en PowerPoint sobre '{topic}'. "
                "Selecciona una plantilla en el menú desplegable si deseas un diseño específico y pulsa Enviar.",
                steps,
            )
        if any(w in low for w in ("word", "documento", "informe", "ensayo", "docx")):
            return (
                f"Puedo generar un documento Word completo sobre '{topic}'. "
                "Puedes elegir una plantilla en el menú superior para aplicar estilos profesionales.",
                steps,
            )
        return (
            "Hola, soy Kofu. Puedo ayudarte a:\n"
            "• Redactar y estructurar documentos Word (.docx)\n"
            "• Crear presentaciones PowerPoint automáticas (.pptx)\n"
            "• Procesar y resumir archivos y documentos offline\n"
            "¿Sobre qué tema deseas trabajar hoy?",
            steps,
        )


class HybridReasoningEngine(ReasoningEngine):
    def __init__(self, use_ollama: bool = True):
        super().__init__()
        self.ollama_engine = OllamaEngine() if use_ollama else None
        self.last_model_used: Optional[str] = None
        self.context_file = CACHE_DIR / "contexto_activo.txt"
        self._lock = threading.Lock()
        self._model_lock = threading.Lock()
        self._context_executor = ThreadPoolExecutor(max_workers=1, thread_name_prefix="kofu-ctx")

    def _set_last_model(self, model_name: Optional[str]) -> None:
        if model_name:
            with self._model_lock:
                self.last_model_used = model_name

    def _leer_contexto(self) -> str:
        with self._lock:
            if not self.context_file.exists():
                return ""
            try:
                if CONTEXT_EXPIRATION_HOURS > 0:
                    edad_horas = (time.time() - self.context_file.stat().st_mtime) / 3600.0
                    if edad_horas > CONTEXT_EXPIRATION_HOURS:
                        self.context_file.unlink(missing_ok=True)
                        return ""
                return self.context_file.read_text(encoding="utf-8").strip()
            except Exception:
                return ""

    def _guardar_contexto_async(self, prompt: str, respuesta: str, model: Optional[str]):
        if not self.ollama_engine:
            return

        def tarea():
            try:
                contexto_previo = self._leer_contexto()
                instruccion = (
                    "Resume la interacción en una sola oración breve (máx 20 palabras) para recordar el tema de conversación.\n"
                    f"Contexto previo: {contexto_previo}\n"
                    f"Usuario: {prompt[:300]}\n"
                    f"Asistente: {respuesta[:300]}\n"
                    "Resumen:"
                )
                resumen, _ = self.ollama_engine.razonar(
                    instruccion,
                    model=model,
                    system_prompt="Eres un memorizador conciso.",
                    temperature=0.2,
                    num_predict=128,
                )
                if resumen:
                    with self._lock:
                        self.context_file.write_text(resumen.strip(), encoding="utf-8")
            except Exception:
                pass

        try:
            self._context_executor.submit(tarea)
        except Exception:
            pass

    def _respuesta_con_ollama(
        self,
        prompt: str,
        system_prompt: Optional[str] = None,
        allow_external: bool = False,
        model: Optional[str] = None,
        api_key: Optional[str] = None,
        options: Optional[Dict[str, Any]] = None,
    ) -> Tuple[Optional[str], Optional[str]]:
        opts = dict(options or {})
        eff_system = system_prompt or opts.get("system_prompt")

        if self.ollama_engine:
            try:
                contexto_previo = self._leer_contexto()
                prompt_con_contexto = (
                    f"Contexto de la conversación previa: {contexto_previo}\n\nPregunta: {prompt}"
                    if contexto_previo else prompt
                )
                respuesta, modelo_usado = self.ollama_engine.razonar(
                    prompt_con_contexto,
                    model=model,
                    system_prompt=eff_system,
                    options=opts,
                )
                self._set_last_model(modelo_usado)
                self._guardar_contexto_async(prompt, respuesta, model=modelo_usado)
                return respuesta, modelo_usado
            except NoModelAvailableError:
                if not allow_external:
                    raise
            except Exception:
                if not allow_external:
                    raise

        if allow_external:
            ext_res = query_external_llm_fallback(
                prompt,
                api_key=api_key,
                system_prompt=eff_system,
                temperature=float(opts.get("temperature", 0.7)),
            )
            if ext_res:
                ext_model = "openai:gpt-4o-mini" if (api_key or "").strip().startswith("sk-") else "gemini-2.0-flash"
                self._set_last_model(ext_model)
                return ext_res, ext_model
        return None, None

    def direct_reason(
        self,
        user_input: str,
        allow_external: bool = False,
        model: Optional[str] = None,
        api_key: Optional[str] = None,
        options: Optional[Dict[str, Any]] = None,
    ) -> Tuple[str, List[ReasoningStep], Optional[str]]:
        steps = [ReasoningStep(1, "Procesamiento directo")]
        eff_system = (options or {}).get("system_prompt") or (
            "Eres Kofu, un asistente de IA técnico, preciso y directo. Responde con claridad y excelente formato."
        )
        respuesta, modelo_usado = self._respuesta_con_ollama(
            user_input,
            system_prompt=eff_system,
            allow_external=allow_external,
            model=model,
            api_key=api_key,
            options=options,
        )
        if respuesta:
            steps.append(ReasoningStep(2, f"Respuesta generada con {modelo_usado or 'IA'}"))
            return respuesta, steps, modelo_usado

        raise NoModelAvailableError()

    def reason(
        self,
        user_input: str,
        allow_external: bool = False,
        model: Optional[str] = None,
        api_key: Optional[str] = None,
        options: Optional[Dict[str, Any]] = None,
    ) -> Tuple[str, List[ReasoningStep], Optional[str]]:
        respuesta_reglas, pasos = super().reason(user_input)
        try:
            respuesta_ia, modelo_usado = self._respuesta_con_ollama(
                user_input,
                allow_external=allow_external,
                model=model,
                api_key=api_key,
                options=options,
            )
            if respuesta_ia:
                pasos.append(ReasoningStep(len(pasos) + 1, f"Generado con {modelo_usado or 'Ollama'}"))
                return respuesta_ia, pasos, modelo_usado
        except NoModelAvailableError:
            raise
        except Exception:
            pass

        return respuesta_reglas, pasos, None
