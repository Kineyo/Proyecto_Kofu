# -*- coding: utf-8 -*-
import json
import re
import threading
import time
from typing import Any, Callable, Dict, List, Optional, Tuple, Type, TypeVar

import requests

from config import (
    DEFAULT_OLLAMA_URL,
    DEFAULT_OLLAMA_MODELS,
    OLLAMA_TIMEOUT_CHECK,
    OLLAMA_TIMEOUT_GENERATE,
    NO_MODEL_ERROR_MESSAGE,
)

T = TypeVar("T")


class NoModelAvailableError(RuntimeError):
    def __init__(self, message: str = NO_MODEL_ERROR_MESSAGE):
        self.message = message
        super().__init__(message)


class OllamaEngine:
    def __init__(self, base_url: Optional[str] = None, timeout: int = OLLAMA_TIMEOUT_CHECK):
        self.base_url = (base_url or DEFAULT_OLLAMA_URL).rstrip("/")
        if self.base_url and not self.base_url.startswith(("http://", "https://")):
            self.base_url = f"http://{self.base_url}"
        self.timeout = timeout
        self._cached_models: List[str] = []
        self._last_model_check: float = 0.0
        self._cache_ttl = 4.0  # seconds
        self._cache_lock = threading.Lock()

    @property
    def available(self) -> bool:
        return bool(self.listar_modelos())

    def _fetch_available_models(self, force: bool = False) -> List[str]:
        now = time.time()
        with self._cache_lock:
            if not force and self._cached_models and (now - self._last_model_check) < self._cache_ttl:
                return list(self._cached_models)

        try:
            resp = requests.get(f"{self.base_url}/api/tags", timeout=self.timeout)
            if resp.status_code == 200:
                models = [m.get("name", "") for m in resp.json().get("models", []) if m.get("name")]
                with self._cache_lock:
                    self._cached_models = models
                    self._last_model_check = time.time()
                return list(models)
        except Exception:
            pass

        with self._cache_lock:
            self._cached_models = []
            self._last_model_check = 0.0
        return []

    def listar_modelos(self, force: bool = False) -> List[str]:
        return self._fetch_available_models(force=force)

    def resolve_model(self, requested_model: Optional[str] = None) -> str:
        available_models = self._fetch_available_models()
        if not available_models:
            raise NoModelAvailableError()

        req = (requested_model or "").strip()
        if req:
            # 1. Coincidencia exacta
            if req in available_models:
                return req
            # 2. Coincidencia exacta insensible a mayúsculas
            req_low = req.lower()
            for m in available_models:
                if m.lower() == req_low:
                    return m
            # 3. Coincidencia exacta por nombre base (ej. "qwen2.5:7b" o "qwen2.5" -> "qwen2.5:latest")
            req_base = req_low.split(":")[0]
            for m in available_models:
                if m.lower().split(":")[0] == req_base:
                    return m
            # 4. Coincidencia parcial
            for m in available_models:
                if req_low in m.lower():
                    return m

        # Prioridad 1: coincidencia exacta de tag en DEFAULT_OLLAMA_MODELS
        for candidato in DEFAULT_OLLAMA_MODELS:
            cand_low = candidato.lower()
            for m in available_models:
                if m.lower() == cand_low:
                    return m

        # Prioridad 2: coincidencia exacta de nombre base en DEFAULT_OLLAMA_MODELS
        for candidato in DEFAULT_OLLAMA_MODELS:
            cand_base = candidato.lower().split(":")[0]
            for m in available_models:
                if m.lower().split(":")[0] == cand_base:
                    return m

        # Fallback: primer modelo disponible
        return available_models[0]

    def _generate(
        self,
        prompt: str,
        model: str,
        temperature: float = 0.7,
        num_predict: int = 2048,
        num_ctx: Optional[int] = None,
        top_p: Optional[float] = None,
        top_k: Optional[int] = None,
        repeat_penalty: Optional[float] = None,
        timeout: int = OLLAMA_TIMEOUT_GENERATE,
        system_prompt: Optional[str] = None,
        format: Optional[Any] = None,
        stream: bool = False,
        stream_cb: Optional[Callable[[str], None]] = None,
    ) -> str:
        options: Dict[str, Any] = {
            "temperature": temperature,
            "num_predict": num_predict,
        }
        if num_ctx is not None:
            options["num_ctx"] = num_ctx
        if top_p is not None:
            options["top_p"] = top_p
        if top_k is not None:
            options["top_k"] = top_k
        if repeat_penalty is not None:
            options["repeat_penalty"] = repeat_penalty

        payload: Dict[str, Any] = {
            "model": model,
            "prompt": prompt,
            "stream": bool(stream and stream_cb is not None),
            "options": options,
        }
        if system_prompt:
            payload["system"] = system_prompt
        if format is not None:
            payload["format"] = format

        try:
            if payload["stream"]:
                chunks: List[str] = []
                with requests.post(
                    f"{self.base_url}/api/generate",
                    json=payload,
                    timeout=timeout,
                    stream=True,
                ) as resp:
                    if resp.status_code >= 400:
                        raise RuntimeError(f"Ollama devolvió estado HTTP {resp.status_code}.")
                    for line in resp.iter_lines(decode_unicode=True):
                        if not line:
                            continue
                        try:
                            data = json.loads(line)
                        except json.JSONDecodeError:
                            continue
                        piece = data.get("response", "")
                        if piece:
                            chunks.append(piece)
                            if stream_cb:
                                stream_cb(piece)
                        if data.get("done"):
                            break
                return "".join(chunks).strip()

            resp = requests.post(f"{self.base_url}/api/generate", json=payload, timeout=timeout)
            if resp.status_code >= 400:
                raise RuntimeError(f"Ollama devolvió estado HTTP {resp.status_code}.")
            data = resp.json()
            return data.get("response", "").strip()
        except requests.exceptions.ConnectionError as e:
            raise RuntimeError("Ollama no responde. Verifica que el servicio esté iniciado (ollama serve).") from e
        except requests.exceptions.Timeout as e:
            raise RuntimeError(f"Tiempo de espera agotado tras {timeout}s en Ollama.") from e
        except RuntimeError:
            raise
        except (KeyError, json.JSONDecodeError) as e:
            raise RuntimeError(f"Respuesta inesperada de Ollama: {e}") from e

    def razonar(
        self,
        prompt: str,
        model: Optional[str] = None,
        system_prompt: Optional[str] = None,
        temperature: float = 0.7,
        num_predict: int = 2048,
        num_ctx: Optional[int] = None,
        top_p: Optional[float] = None,
        top_k: Optional[int] = None,
        repeat_penalty: Optional[float] = None,
        format: Optional[Any] = None,
        stream: bool = False,
        stream_cb: Optional[Callable[[str], None]] = None,
        options: Optional[Dict[str, Any]] = None,
    ) -> Tuple[str, str]:
        modelo_resuelto = self.resolve_model(model)
        opts = options or {}
        eff_system = system_prompt or opts.get("system_prompt") or (
            "Eres Kofu, un asistente de IA experto en redacción, análisis y generación de documentos estructurados. "
            "Responde de forma clara, profesional y precisa."
        )
        respuesta = self._generate(
            prompt,
            model=modelo_resuelto,
            temperature=opts.get("temperature", temperature),
            num_predict=opts.get("num_predict", num_predict),
            num_ctx=opts.get("num_ctx", num_ctx),
            top_p=opts.get("top_p", top_p),
            top_k=opts.get("top_k", top_k),
            repeat_penalty=opts.get("repeat_penalty", repeat_penalty),
            system_prompt=eff_system,
            format=format,
            stream=stream,
            stream_cb=stream_cb,
        )
        return respuesta, modelo_resuelto

    @staticmethod
    def _extract_json_text(raw: str) -> str:
        text = raw.strip()
        # Strip markdown fences if present
        fence_match = re.search(r"```(?:json)?\s*([\s\S]*?)```", text, re.IGNORECASE)
        if fence_match:
            text = fence_match.group(1).strip()
        return text

    def generate_json(
        self,
        prompt: str,
        schema_model: Optional[Type[T]] = None,
        model: Optional[str] = None,
        system_prompt: Optional[str] = None,
        temperature: float = 0.2,
        num_predict: int = 2048,
        num_ctx: int = 8192,
        max_retries: int = 2,
        options: Optional[Dict[str, Any]] = None,
    ) -> Tuple[Any, str]:
        """Genera JSON estructurado usando format='json' con validación Pydantic y reintentos de reparación."""
        modelo_resuelto = self.resolve_model(model)
        opts = dict(options or {})
        eff_system = system_prompt or "Devuelve únicamente JSON válido que cumpla exactamente con el esquema solicitado."
        current_prompt = prompt
        last_error: Optional[Exception] = None

        for attempt in range(max_retries + 1):
            raw = self._generate(
                current_prompt,
                model=modelo_resuelto,
                temperature=opts.get("temperature", temperature) if attempt == 0 else 0.1,
                num_predict=opts.get("num_predict", num_predict),
                num_ctx=opts.get("num_ctx", num_ctx),
                top_p=opts.get("top_p"),
                top_k=opts.get("top_k"),
                repeat_penalty=opts.get("repeat_penalty"),
                system_prompt=eff_system,
                format="json",
            )
            cleaned = self._extract_json_text(raw)
            try:
                parsed = json.loads(cleaned)
                if schema_model is not None:
                    validated = schema_model.model_validate(parsed)
                    return validated, modelo_resuelto
                return parsed, modelo_resuelto
            except Exception as exc:
                last_error = exc
                current_prompt = (
                    f"{prompt}\n\n"
                    f"Tu respuesta anterior no fue JSON válido o no cumplió el esquema ({exc}).\n"
                    f"Respuesta anterior:\n{raw[:1000]}\n\n"
                    "Corrige y devuelve ÚNICAMENTE el objeto JSON válido."
                )

        raise RuntimeError(f"No se pudo obtener JSON válido tras {max_retries + 1} intentos: {last_error}")

    def sanitizar_entrada(self, texto_sucio: str, model: Optional[str] = None) -> Tuple[Dict[str, Any], bool]:
        fallback = {"texto_limpio": texto_sucio, "entidades_detectadas": [], "proceso_exitoso": False}
        try:
            modelo_resuelto = self.resolve_model(model)
        except NoModelAvailableError:
            return fallback, False

        prompt = (
            "Analiza el siguiente texto y devuelve ÚNICAMENTE un JSON válido con las claves:\n"
            "- 'texto_limpio': texto con formato corregido\n"
            "- 'entidades_detectadas': lista de nombres de entidades clave\n"
            "- 'proceso_exitoso': true\n\n"
            f"TEXTO:\n```\n{texto_sucio}\n```"
        )
        try:
            raw = self._generate(
                prompt,
                model=modelo_resuelto,
                temperature=0.1,
                num_predict=512,
                timeout=45,
                format="json",
            )
            cleaned = self._extract_json_text(raw)
            return json.loads(cleaned), True
        except Exception:
            return fallback, False
