# -*- coding: utf-8 -*-
"""
Motor de razonamiento para Kofu v1.5+
Híbrido: Detección de contexto + Ollama local (streaming/sync) + Fallback online seguro.
"""
import atexit
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import re
import tempfile
import threading
import time
from typing import Any, Callable, Dict, List, Optional, Tuple
import weakref

import requests
from requests.adapters import HTTPAdapter

from config import CONTEXT_EXPIRATION_HOURS
from paths import CACHE_DIR
from ollama_client import OllamaEngine, NoModelAvailableError

_ORIG_REQUESTS_POST = requests.post
_EXTERNAL_THREAD_LOCAL = threading.local()


def _get_external_session() -> requests.Session:
    sess = getattr(_EXTERNAL_THREAD_LOCAL, "session", None)
    if sess is None:
        sess = requests.Session()
        adapter = HTTPAdapter(pool_connections=4, pool_maxsize=8)
        sess.mount("https://", adapter)
        sess.mount("http://", adapter)
        sess.headers.update({"Connection": "keep-alive"})
        _EXTERNAL_THREAD_LOCAL.session = sess
    return sess


def _external_post(url: str, **kwargs: Any) -> requests.Response:
    if requests.post is not _ORIG_REQUESTS_POST:
        return requests.post(url, **kwargs)
    return _get_external_session().post(url, **kwargs)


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


def _call_openai_fallback(prompt: str, key: str, system_prompt: Optional[str], temperature: float) -> Optional[str]:
    messages = []
    if system_prompt:
        messages.append({"role": "system", "content": system_prompt})
    messages.append({"role": "user", "content": prompt})
    try:
        resp = _external_post(
            "https://api.openai.com/v1/chat/completions",
            headers={"Authorization": f"Bearer {key}", "Content-Type": "application/json"},
            json={
                "model": "gpt-4o-mini",
                "messages": messages,
                "temperature": temperature,
            },
            timeout=(3.0, 45),
        )
        if resp.status_code == 200:
            return resp.json()["choices"][0]["message"]["content"].strip()
    except Exception:
        pass
    return None


def _call_gemini_fallback(prompt: str, key: str, system_prompt: Optional[str], temperature: float) -> Optional[str]:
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
        resp = _external_post(url, headers=headers, json=payload, timeout=(3.0, 45))
        if resp.status_code == 200:
            data = resp.json()
            return data["candidates"][0]["content"]["parts"][0]["text"].strip()
    except Exception:
        pass
    return None


def query_external_llm_fallback(
    prompt: str,
    api_key: Optional[str] = None,
    system_prompt: Optional[str] = None,
    temperature: float = 0.7,
) -> Optional[str]:
    """Fallback seguro a LLMs en la nube cuando se especifica en modo online."""
    key = (api_key or "").strip()

    if key:
        # Si se provee clave explícita, llamar únicamente al proveedor correspondiente (sin fallthrough a env)
        if key.startswith("sk-"):
            return _call_openai_fallback(prompt, key, system_prompt, temperature)
        return _call_gemini_fallback(prompt, key, system_prompt, temperature)

    env_openai = (os.getenv("OPENAI_API_KEY") or "").strip()
    if env_openai:
        return _call_openai_fallback(prompt, env_openai, system_prompt, temperature)

    env_gemini = (os.getenv("GEMINI_API_KEY") or "").strip()
    if env_gemini:
        return _call_gemini_fallback(prompt, env_gemini, system_prompt, temperature)

    return None


class ReasoningEngine:
    """Utilidades base de análisis de intención para Kofu."""

    def _extract_topic(self, text: str) -> str:
        for pattern in (
            r"(?:sobre|acerca de|de|del tema)\s+(.+?)(?:\?|$|,|\.)",
            r"(?:crear|hacer|generar|elaborar)\s+(?:un\s+|una\s+)?(?:documento|presentaci[oó]n|texto|informe)\s+(?:de|sobre)?\s*(.+?)(?:\?|$|,|\.)",
        ):
            match = re.search(pattern, text, re.IGNORECASE)
            if match:
                return match.group(1).strip()
        return text.strip()


def _shutdown_engine_ref(ref: "weakref.ref[HybridReasoningEngine]") -> None:
    inst = ref()
    if inst is not None:
        inst.shutdown(wait=True)


class HybridReasoningEngine(ReasoningEngine):
    def __init__(self, use_ollama: bool = True):
        super().__init__()
        self.ollama_engine = OllamaEngine() if use_ollama else None
        self.last_model_used: Optional[str] = None
        self.context_file = CACHE_DIR / "contexto_activo.txt"
        self._lock = threading.RLock()
        self._model_lock = threading.Lock()
        self._context_executor = ThreadPoolExecutor(max_workers=1, thread_name_prefix="kofu-ctx")
        self._shutdown_lock = threading.Lock()
        self._shutdown_done = False
        self._cached_context: Optional[str] = None
        self._cached_context_ts: float = 0.0
        self._context_dirty: bool = False
        atexit.register(_shutdown_engine_ref, weakref.ref(self))

    def shutdown(self, wait: bool = True) -> None:
        with self._shutdown_lock:
            if self._shutdown_done:
                return
            self._shutdown_done = True
            executor = self._context_executor
        try:
            executor.shutdown(wait=wait)
        except Exception:
            pass

    def _set_last_model(self, model_name: Optional[str]) -> None:
        if model_name:
            with self._model_lock:
                self.last_model_used = model_name

    def _leer_contexto(self) -> str:
        with self._lock:
            now = time.time()
            if self._cached_context is not None:
                if CONTEXT_EXPIRATION_HOURS > 0 and self._cached_context_ts > 0:
                    edad_mem = (now - self._cached_context_ts) / 3600.0
                    if edad_mem > CONTEXT_EXPIRATION_HOURS:
                        self._cached_context = ""
                        self._cached_context_ts = 0.0
                        self._context_dirty = False
                        try:
                            self.context_file.unlink(missing_ok=True)
                        except Exception:
                            pass
                        return ""
                if not self._context_dirty and self.context_file.exists():
                    try:
                        mtime = self.context_file.stat().st_mtime
                        if CONTEXT_EXPIRATION_HOURS > 0:
                            edad_disk = (now - mtime) / 3600.0
                            if edad_disk > CONTEXT_EXPIRATION_HOURS:
                                self.context_file.unlink(missing_ok=True)
                                self._cached_context = ""
                                self._cached_context_ts = 0.0
                                return ""
                    except Exception:
                        pass
                return self._cached_context

            if not self.context_file.exists():
                self._cached_context = ""
                self._cached_context_ts = now
                return ""
            try:
                mtime = self.context_file.stat().st_mtime
                if CONTEXT_EXPIRATION_HOURS > 0:
                    edad_horas = (now - mtime) / 3600.0
                    if edad_horas > CONTEXT_EXPIRATION_HOURS:
                        self.context_file.unlink(missing_ok=True)
                        self._cached_context = ""
                        self._cached_context_ts = 0.0
                        return ""
                text = self.context_file.read_text(encoding="utf-8").strip()
                self._cached_context = text
                self._cached_context_ts = mtime
                return text
            except Exception:
                self._cached_context = ""
                self._cached_context_ts = 0.0
                return ""

    @staticmethod
    def _build_rolling_context(previous_context: str, prompt: str, respuesta: str) -> str:
        clean_prompt = " ".join((prompt or "").split())[:180]
        clean_resp = " ".join((respuesta or "").split())[:220]
        entry = f"U: {clean_prompt} | A: {clean_resp}"
        if not previous_context:
            return entry[:600]
        parts_prev = previous_context.split(" || ")
        if parts_prev and parts_prev[-1] == entry:
            return previous_context[:600]
        combined = f"{previous_context} || {entry}"
        if len(combined) <= 600:
            return combined
        parts = combined.split(" || ")
        kept: List[str] = []
        total = 0
        for part in reversed(parts):
            cost = len(part) + (4 if kept else 0)
            if total + cost > 600 and kept:
                break
            kept.append(part)
            total += cost
        return " || ".join(reversed(kept))[:600]

    def _guardar_contexto_async(self, prompt: str, respuesta: str, model: Optional[str] = None) -> None:
        if not prompt and not respuesta:
            return
        with self._lock:
            previo = self._leer_contexto()
            resumen = self._build_rolling_context(previo, prompt, respuesta)
            self._cached_context = resumen
            self._cached_context_ts = time.time()
            self._context_dirty = True

        def tarea() -> None:
            try:
                with self._lock:
                    text_to_write = self._cached_context if self._cached_context is not None else resumen
                    self.context_file.parent.mkdir(parents=True, exist_ok=True)
                    fd, tmp_name = tempfile.mkstemp(
                        prefix=".ctx_",
                        suffix=".tmp",
                        dir=str(self.context_file.parent),
                    )
                    tmp_path = Path(tmp_name)
                    try:
                        with os.fdopen(fd, "w", encoding="utf-8") as tmp_file:
                            tmp_file.write(text_to_write)
                        os.replace(str(tmp_path), str(self.context_file))
                    except Exception:
                        tmp_path.unlink(missing_ok=True)
                        raise
                    self._cached_context_ts = self.context_file.stat().st_mtime
                    self._context_dirty = False
            except Exception:
                pass

        with self._shutdown_lock:
            if self._shutdown_done:
                return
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
        stream: bool = False,
        stream_cb: Optional[Callable[[str], None]] = None,
        cancel_event: Optional[threading.Event] = None,
    ) -> Tuple[Optional[str], Optional[str]]:
        opts = dict(options or {})
        eff_system = system_prompt or opts.get("system_prompt")
        contexto_previo = self._leer_contexto()
        prompt_con_contexto = (
            f"Contexto de la conversación previa: {contexto_previo}\n\nPregunta: {prompt}"
            if contexto_previo else prompt
        )

        if self.ollama_engine:
            try:
                respuesta, modelo_usado = self.ollama_engine.razonar(
                    prompt_con_contexto,
                    model=model,
                    system_prompt=eff_system,
                    options=opts,
                    stream=stream,
                    stream_cb=stream_cb,
                    cancel_event=cancel_event,
                )
                if cancel_event is not None and cancel_event.is_set():
                    return respuesta, modelo_usado
                self._set_last_model(modelo_usado)
                if respuesta:
                    self._guardar_contexto_async(prompt, respuesta, model=modelo_usado)
                return respuesta, modelo_usado
            except NoModelAvailableError:
                if not allow_external:
                    raise
            except Exception:
                if not allow_external:
                    raise

        if allow_external:
            if cancel_event is not None and cancel_event.is_set():
                return "", None
            eff_temp = float(opts.get("temperature") if opts.get("temperature") is not None else 0.7)
            ext_res = query_external_llm_fallback(
                prompt_con_contexto,
                api_key=api_key,
                system_prompt=eff_system,
                temperature=eff_temp,
            )
            if ext_res:
                raw_key = (api_key or "").strip()
                if raw_key:
                    ext_model = "openai:gpt-4o-mini" if raw_key.startswith("sk-") else "gemini-2.0-flash"
                elif (os.getenv("OPENAI_API_KEY") or "").strip():
                    ext_model = "openai:gpt-4o-mini"
                else:
                    ext_model = "gemini-2.0-flash"
                if stream and stream_cb is not None and not (cancel_event is not None and cancel_event.is_set()):
                    stream_cb(ext_res)
                self._set_last_model(ext_model)
                self._guardar_contexto_async(prompt, ext_res, model=ext_model)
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
        steps = [ReasoningStep(1, "Analizando consulta", user_input)]
        topic = self._extract_topic(user_input)
        if topic and topic != user_input:
            steps.append(ReasoningStep(2, f"Tema identificado: {topic}"))

        respuesta_ia, modelo_usado = self._respuesta_con_ollama(
            user_input,
            allow_external=allow_external,
            model=model,
            api_key=api_key,
            options=options,
        )
        if respuesta_ia:
            steps.append(ReasoningStep(len(steps) + 1, f"Generado con {modelo_usado or 'Ollama'}"))
            return respuesta_ia, steps, modelo_usado

        raise NoModelAvailableError()

    def stream_reason(
        self,
        user_input: str,
        allow_external: bool = False,
        model: Optional[str] = None,
        api_key: Optional[str] = None,
        options: Optional[Dict[str, Any]] = None,
        stream_cb: Optional[Callable[[str], None]] = None,
        cancel_event: Optional[threading.Event] = None,
    ) -> Tuple[str, List[ReasoningStep], Optional[str]]:
        steps = [ReasoningStep(1, "Analizando consulta en streaming", user_input)]
        respuesta_ia, modelo_usado = self._respuesta_con_ollama(
            user_input,
            allow_external=allow_external,
            model=model,
            api_key=api_key,
            options=options,
            stream=True,
            stream_cb=stream_cb,
            cancel_event=cancel_event,
        )
        if cancel_event is not None and cancel_event.is_set():
            return respuesta_ia or "", steps, modelo_usado
        if respuesta_ia:
            steps.append(ReasoningStep(2, f"Generado con {modelo_usado or 'Ollama'}"))
            return respuesta_ia, steps, modelo_usado

        raise NoModelAvailableError()

    def stream_direct_reason(
        self,
        user_input: str,
        allow_external: bool = False,
        model: Optional[str] = None,
        api_key: Optional[str] = None,
        options: Optional[Dict[str, Any]] = None,
        stream_cb: Optional[Callable[[str], None]] = None,
        cancel_event: Optional[threading.Event] = None,
    ) -> Tuple[str, List[ReasoningStep], Optional[str]]:
        steps = [ReasoningStep(1, "Procesamiento directo en streaming")]
        eff_system = (options or {}).get("system_prompt") or (
            "Eres Kofu, un asistente de IA técnico, preciso y directo. Responde con claridad y excelente formato."
        )
        respuesta_ia, modelo_usado = self._respuesta_con_ollama(
            user_input,
            system_prompt=eff_system,
            allow_external=allow_external,
            model=model,
            api_key=api_key,
            options=options,
            stream=True,
            stream_cb=stream_cb,
            cancel_event=cancel_event,
        )
        if cancel_event is not None and cancel_event.is_set():
            return respuesta_ia or "", steps, modelo_usado
        if respuesta_ia:
            steps.append(ReasoningStep(2, f"Respuesta generada con {modelo_usado or 'IA'}"))
            return respuesta_ia, steps, modelo_usado

        raise NoModelAvailableError()
