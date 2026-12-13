# -*- coding: utf-8 -*-
import json
import os
import re
import threading
import time
from typing import Any, Callable, Dict, List, Optional, Tuple, Type, TypeVar

import requests
from requests.adapters import HTTPAdapter

from config import (
    DEFAULT_OLLAMA_URL,
    DEFAULT_OLLAMA_MODELS,
    OLLAMA_KEEP_ALIVE,
    OLLAMA_TIMEOUT_CHECK,
    OLLAMA_TIMEOUT_GENERATE,
    NO_MODEL_ERROR_MESSAGE,
)

try:
    import native_bridge
except ImportError:
    native_bridge = None  # type: ignore[assignment]

# Seams de prueba: permiten que unittest.mock.patch("ollama_client.requests.get/post") siga funcionando.
_ORIG_REQUESTS_GET = requests.get
_ORIG_REQUESTS_POST = requests.post

T = TypeVar("T")


class NoModelAvailableError(RuntimeError):
    def __init__(self, message: str = NO_MODEL_ERROR_MESSAGE):
        self.message = message
        super().__init__(message)


class GenerationCancelledError(RuntimeError):
    """Error lanzado cuando una generación es cancelada explícitamente por el usuario."""


class OllamaEngine:
    def __init__(
        self,
        base_url: Optional[str] = None,
        timeout: int = OLLAMA_TIMEOUT_CHECK,
        keep_alive: Optional[str] = None,
    ):
        self.base_url = (base_url or DEFAULT_OLLAMA_URL).rstrip("/")
        if self.base_url and not self.base_url.startswith(("http://", "https://")):
            self.base_url = f"http://{self.base_url}"
        self.timeout = timeout
        self.keep_alive = (keep_alive or os.getenv("OLLAMA_KEEP_ALIVE", OLLAMA_KEEP_ALIVE)).strip() or "10m"
        self._cached_models: List[str] = []
        self._last_model_check: float = 0.0
        self._last_check_failed: bool = False
        self._cache_ttl = 15.0  # seconds
        self._neg_cache_ttl = 2.5  # seconds
        self._cache_lock = threading.Lock()
        self._thread_local = threading.local()
        self._llama_server_models: set = set()
        self._llama_server_url: str = ""

    @staticmethod
    def _get_llama_server_url() -> str:
        url = (os.getenv("LLAMA_SERVER_URL", "http://127.0.0.1:11435") or "http://127.0.0.1:11435").strip().rstrip("/")
        if not url.startswith(("http://", "https://")):
            url = f"http://{url}"
        return url.replace("://0.0.0.0", "://127.0.0.1")

    def _get_session(self) -> requests.Session:
        sess = getattr(self._thread_local, "session", None)
        if sess is None:
            sess = requests.Session()
            adapter = HTTPAdapter(pool_connections=8, pool_maxsize=16)
            sess.mount("http://", adapter)
            sess.mount("https://", adapter)
            sess.headers.update({"Connection": "keep-alive"})
            self._thread_local.session = sess
        return sess

    def _http_get(self, url: str, **kwargs: Any) -> requests.Response:
        if requests.get is not _ORIG_REQUESTS_GET:
            return requests.get(url, **kwargs)
        return self._get_session().get(url, **kwargs)

    def _http_post(self, url: str, **kwargs: Any) -> requests.Response:
        if requests.post is not _ORIG_REQUESTS_POST:
            return requests.post(url, **kwargs)
        return self._get_session().post(url, **kwargs)

    @property
    def available(self) -> bool:
        return bool(self.listar_modelos())

    def _fetch_available_models(self, force: bool = False) -> List[str]:
        now = time.time()
        with self._cache_lock:
            if not force:
                if self._cached_models and (now - self._last_model_check) < self._cache_ttl:
                    return list(self._cached_models)
                if not self._cached_models and self._last_check_failed and (now - self._last_model_check) < self._neg_cache_ttl:
                    return []

        try:
            resp = self._http_get(
                f"{self.base_url}/api/tags",
                timeout=(1.0, float(self.timeout)),
            )
            if resp.status_code == 200:
                models = [m.get("name", "") for m in resp.json().get("models", []) if m.get("name")]
                if models:
                    with self._cache_lock:
                        self._llama_server_models.clear()
                        self._llama_server_url = ""
                        self._cached_models = models
                        self._last_model_check = time.time()
                        self._last_check_failed = False
                    return list(models)
        except Exception:
            pass

        if os.getenv("KOFU_LLAMA_SERVER_ACTIVE") == "1":
            llama_url = self._get_llama_server_url()
            try:
                resp = self._http_get(
                    f"{llama_url}/v1/models",
                    timeout=(1.0, float(self.timeout)),
                )
                if resp.status_code == 200:
                    payload = resp.json()
                    llama_models = [
                        m.get("id", "")
                        for m in (payload.get("data", []) if isinstance(payload, dict) else [])
                        if isinstance(m, dict) and m.get("id")
                    ]
                    if llama_models:
                        with self._cache_lock:
                            self._llama_server_url = llama_url
                            self._llama_server_models = set(llama_models)
                            self._cached_models = llama_models
                            self._last_model_check = time.time()
                            self._last_check_failed = False
                        return list(llama_models)
            except Exception:
                pass

        with self._cache_lock:
            self._llama_server_models.clear()
            self._llama_server_url = ""
            self._cached_models = []
            self._last_model_check = time.time()
            self._last_check_failed = True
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
            # 3. Si no se especificó tag, priorizar ":latest" antes de cualquier tag arbitrario
            if ":" not in req_low:
                latest_target = f"{req_low}:latest"
                for m in available_models:
                    if m.lower() == latest_target:
                        return m
            # 4. Coincidencia exacta por nombre base (ej. "qwen2.5:7b" o "qwen2.5" -> "qwen2.5:3b")
            req_base = req_low.split(":")[0]
            for m in available_models:
                if m.lower().split(":")[0] == req_base:
                    return m
            # 5. Coincidencia parcial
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

    def _generate_llama_server(
        self,
        prompt: str,
        model: str,
        llama_url: str,
        temperature: float = 0.7,
        num_predict: int = 2048,
        top_p: Optional[float] = None,
        top_k: Optional[int] = None,
        repeat_penalty: Optional[float] = None,
        timeout: int = OLLAMA_TIMEOUT_GENERATE,
        system_prompt: Optional[str] = None,
        format: Optional[Any] = None,
        stream: bool = False,
        stream_cb: Optional[Callable[[str], None]] = None,
        cancel_event: Optional[threading.Event] = None,
    ) -> str:
        if cancel_event is not None and cancel_event.is_set():
            return ""

        messages: List[Dict[str, str]] = []
        if system_prompt:
            messages.append({"role": "system", "content": system_prompt})
        messages.append({"role": "user", "content": prompt})

        payload: Dict[str, Any] = {
            "model": model,
            "messages": messages,
            "temperature": temperature,
            "max_tokens": num_predict,
            "stream": bool(stream),
        }
        if top_p is not None:
            payload["top_p"] = top_p
        if top_k is not None:
            payload["top_k"] = top_k
        if repeat_penalty is not None:
            payload["repeat_penalty"] = repeat_penalty
        if format is not None:
            if isinstance(format, dict):
                payload["response_format"] = {
                    "type": "json_schema",
                    "json_schema": {"name": "kofu_response", "schema": format},
                }
            else:
                payload["response_format"] = {"type": "json_object"}

        req_timeout = (2.0, float(timeout))
        endpoint = f"{llama_url}/v1/chat/completions"

        try:
            if payload["stream"]:
                chunks: List[str] = []
                with self._http_post(
                    endpoint,
                    json=payload,
                    timeout=req_timeout,
                    stream=True,
                ) as resp:
                    if resp.status_code >= 400:
                        err_detail = ""
                        try:
                            err_json = resp.json()
                            if isinstance(err_json, dict) and err_json.get("error"):
                                err_obj = err_json["error"]
                                err_msg = err_obj.get("message", err_obj) if isinstance(err_obj, dict) else err_obj
                                err_detail = f": {err_msg}"
                        except Exception:
                            pass
                        raise RuntimeError(f"llama-server devolvió estado HTTP {resp.status_code}{err_detail}.")

                    for raw_line in resp.iter_lines(decode_unicode=False):
                        if cancel_event is not None and cancel_event.is_set():
                            break
                        if not raw_line:
                            continue
                        line = (
                            raw_line.decode("utf-8", errors="replace")
                            if isinstance(raw_line, (bytes, bytearray))
                            else str(raw_line)
                        ).strip()
                        if not line or line.startswith(":"):
                            continue
                        if line.startswith("data:"):
                            line = line[5:].strip()
                        if line == "[DONE]":
                            break
                        try:
                            data = json.loads(line)
                        except json.JSONDecodeError:
                            continue
                        if isinstance(data, dict) and data.get("error"):
                            raise RuntimeError(f"llama-server devolvió un error: {data['error']}")
                        choices = data.get("choices") or [] if isinstance(data, dict) else []
                        if choices and isinstance(choices[0], dict):
                            delta = choices[0].get("delta") or {}
                            piece = delta.get("content") or ""
                            if piece:
                                if cancel_event is not None and cancel_event.is_set():
                                    break
                                chunks.append(piece)
                                if stream_cb:
                                    stream_cb(piece)
                return "".join(chunks).strip()

            resp = self._http_post(
                endpoint,
                json=payload,
                timeout=req_timeout,
            )
            if resp.status_code >= 400:
                err_detail = ""
                try:
                    err_json = resp.json()
                    if isinstance(err_json, dict) and err_json.get("error"):
                        err_obj = err_json["error"]
                        err_msg = err_obj.get("message", err_obj) if isinstance(err_obj, dict) else err_obj
                        err_detail = f": {err_msg}"
                except Exception:
                    pass
                raise RuntimeError(f"llama-server devolvió estado HTTP {resp.status_code}{err_detail}.")
            data = resp.json()
            if isinstance(data, dict) and data.get("error"):
                raise RuntimeError(f"llama-server devolvió un error: {data['error']}")
            choices = data.get("choices") or [] if isinstance(data, dict) else []
            msg = (choices[0].get("message") or {}) if choices and isinstance(choices[0], dict) else {}
            return str(msg.get("content") or "").strip()
        except requests.exceptions.ConnectionError as e:
            raise RuntimeError("llama-server no responde en la ruta configurada.") from e
        except requests.exceptions.Timeout as e:
            raise RuntimeError(f"Tiempo de espera agotado tras {timeout}s en llama-server.") from e
        except RuntimeError:
            raise
        except (KeyError, IndexError, json.JSONDecodeError) as e:
            raise RuntimeError(f"Respuesta inesperada de llama-server: {e}") from e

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
        cancel_event: Optional[threading.Event] = None,
    ) -> str:
        if cancel_event is not None and cancel_event.is_set():
            return ""

        with self._cache_lock:
            use_llama = (
                os.getenv("KOFU_LLAMA_SERVER_ACTIVE") == "1"
                and model in self._llama_server_models
            )
            llama_url = self._llama_server_url or self._get_llama_server_url()

        if use_llama:
            return self._generate_llama_server(
                prompt=prompt,
                model=model,
                llama_url=llama_url,
                temperature=temperature,
                num_predict=num_predict,
                top_p=top_p,
                top_k=top_k,
                repeat_penalty=repeat_penalty,
                timeout=timeout,
                system_prompt=system_prompt,
                format=format,
                stream=stream,
                stream_cb=stream_cb,
                cancel_event=cancel_event,
            )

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
            "stream": bool(stream),
            "keep_alive": self.keep_alive,
            "options": options,
        }
        if system_prompt:
            payload["system"] = system_prompt
        if format is not None:
            payload["format"] = format
            payload["think"] = False

        req_timeout = (2.0, float(timeout))

        try:
            if payload["stream"]:
                chunks: List[str] = []
                with self._http_post(
                    f"{self.base_url}/api/generate",
                    json=payload,
                    timeout=req_timeout,
                    stream=True,
                ) as resp:
                    if resp.status_code >= 400:
                        err_detail = ""
                        try:
                            err_json = resp.json()
                            if isinstance(err_json, dict) and err_json.get("error"):
                                err_detail = f": {err_json['error']}"
                        except Exception:
                            pass
                        raise RuntimeError(f"Ollama devolvió estado HTTP {resp.status_code}{err_detail}.")
                    for raw_line in resp.iter_lines(decode_unicode=False):
                        if cancel_event is not None and cancel_event.is_set():
                            break
                        if not raw_line:
                            continue
                        line = (
                            raw_line.decode("utf-8", errors="replace")
                            if isinstance(raw_line, (bytes, bytearray))
                            else str(raw_line)
                        )
                        try:
                            data = json.loads(line)
                        except json.JSONDecodeError:
                            continue
                        if data.get("error"):
                            raise RuntimeError(f"Ollama devolvió un error: {data['error']}")
                        piece = data.get("response", "")
                        if piece:
                            if cancel_event is not None and cancel_event.is_set():
                                break
                            chunks.append(piece)
                            if stream_cb:
                                stream_cb(piece)
                        if data.get("done"):
                            break
                return "".join(chunks).strip()

            resp = self._http_post(
                f"{self.base_url}/api/generate",
                json=payload,
                timeout=req_timeout,
            )
            if resp.status_code >= 400:
                err_detail = ""
                try:
                    err_json = resp.json()
                    if isinstance(err_json, dict) and err_json.get("error"):
                        err_detail = f": {err_json['error']}"
                except Exception:
                    pass
                raise RuntimeError(f"Ollama devolvió estado HTTP {resp.status_code}{err_detail}.")
            data = resp.json()
            if isinstance(data, dict) and data.get("error"):
                raise RuntimeError(f"Ollama devolvió un error: {data['error']}")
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
        cancel_event: Optional[threading.Event] = None,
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
            temperature=opts.get("temperature") if opts.get("temperature") is not None else temperature,
            num_predict=opts.get("num_predict") if opts.get("num_predict") is not None else num_predict,
            num_ctx=opts.get("num_ctx") if opts.get("num_ctx") is not None else num_ctx,
            top_p=opts.get("top_p") if opts.get("top_p") is not None else top_p,
            top_k=opts.get("top_k") if opts.get("top_k") is not None else top_k,
            repeat_penalty=opts.get("repeat_penalty") if opts.get("repeat_penalty") is not None else repeat_penalty,
            system_prompt=eff_system,
            format=format,
            stream=stream,
            stream_cb=stream_cb,
            cancel_event=cancel_event,
        )
        return respuesta, modelo_resuelto

    @staticmethod
    def _extract_json_text(raw: str) -> str:
        if native_bridge is not None:
            return native_bridge.extract_json(raw)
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
        cancel_event: Optional[threading.Event] = None,
    ) -> Tuple[Any, str]:
        """Genera JSON estructurado usando format='json' con validación Pydantic y reintentos de reparación."""
        if cancel_event is not None and cancel_event.is_set():
            raise GenerationCancelledError("Generación cancelada por el usuario.")

        modelo_resuelto = self.resolve_model(model)
        opts = dict(options or {})
        eff_system = system_prompt or "Devuelve únicamente JSON válido que cumpla exactamente con el esquema solicitado."
        current_prompt = prompt
        last_error: Optional[Exception] = None
        eff_temp = opts.get("temperature") if opts.get("temperature") is not None else temperature
        eff_num_predict = opts.get("num_predict") if opts.get("num_predict") is not None else num_predict
        eff_num_ctx = opts.get("num_ctx") if opts.get("num_ctx") is not None else num_ctx
        eff_format: Any = schema_model.model_json_schema() if schema_model is not None else "json"

        for attempt in range(max_retries + 1):
            if cancel_event is not None and cancel_event.is_set():
                raise GenerationCancelledError("Generación cancelada por el usuario.")
            raw = self._generate(
                current_prompt,
                model=modelo_resuelto,
                temperature=eff_temp if attempt == 0 else 0.1,
                num_predict=eff_num_predict,
                num_ctx=eff_num_ctx,
                top_p=opts.get("top_p"),
                top_k=opts.get("top_k"),
                repeat_penalty=opts.get("repeat_penalty"),
                system_prompt=eff_system,
                format=eff_format,
                stream=True,
                cancel_event=cancel_event,
            )
            if cancel_event is not None and cancel_event.is_set():
                raise GenerationCancelledError("Generación cancelada por el usuario.")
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
