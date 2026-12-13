# -*- coding: utf-8 -*-
"""
Rutas API para Kofu v1.5
Endpoints optimizados, seguros contra Path Traversal y con streaming eficiente de archivos.
"""
import asyncio
import atexit
from concurrent.futures import ThreadPoolExecutor
import inspect
import json
import os
import threading
import uuid
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional

from fastapi import APIRouter, File, Form, HTTPException, Request, UploadFile
from fastapi.responses import FileResponse, StreamingResponse

from assistant import AIAssistant
from catalog import HUB_CATEGORIES, HUB_RESOURCES, HUB_WORKFLOWS, MODEL_CATALOG
from config import APP_VERSION, NO_MODEL_ERROR_CODE, NO_MODEL_ERROR_MESSAGE
from ollama_client import NoModelAvailableError
from paths import ARCHIVOS_DIR, OUTPUT_DIR, PACKAGES_DIR, TEMPLATES_DIR
from schemas import (
    ChatRequest,
    CorrectRequest,
    DigestRequest,
    DocumentRequest,
    PresentationRequest,
    TipsRequest,
    TopicRequest,
)

MAX_UPLOAD_BYTES = 50 * 1024 * 1024  # 50 MB
MAX_SOURCE_CONTENT_LEN = 500_000
_STREAM_EXECUTOR_MAX_WORKERS = 8

router = APIRouter()
assistant = AIAssistant()

_stream_executor_lock = threading.Lock()
_stream_executor: Optional[ThreadPoolExecutor] = ThreadPoolExecutor(
    max_workers=_STREAM_EXECUTOR_MAX_WORKERS,
    thread_name_prefix="kofu-stream",
)

_shutdown_handler_lock = threading.Lock()
_shutdown_handler: Optional[Callable[[], None]] = None


def _get_stream_executor() -> ThreadPoolExecutor:
    global _stream_executor
    with _stream_executor_lock:
        if _stream_executor is None:
            _stream_executor = ThreadPoolExecutor(
                max_workers=_STREAM_EXECUTOR_MAX_WORKERS,
                thread_name_prefix="kofu-stream",
            )
        return _stream_executor


def shutdown_stream_executor(wait: bool = False) -> None:
    global _stream_executor
    with _stream_executor_lock:
        ex = _stream_executor
        _stream_executor = None
    if ex is not None:
        ex.shutdown(wait=wait, cancel_futures=not wait)


atexit.register(shutdown_stream_executor, False)


def set_shutdown_handler(handler: Optional[Callable[[], None]]) -> None:
    """Registra el callback de apagado limpio para el servidor activo."""
    global _shutdown_handler
    with _shutdown_handler_lock:
        _shutdown_handler = handler


_templates_cache_lock = threading.Lock()
_templates_cache_stamp: Optional[tuple] = None
_templates_cache_data: Dict[str, List[str]] = {"powerpoint": [], "word": []}

_packages_cache_lock = threading.Lock()
_packages_cache_mtime: Optional[int] = None
_packages_cache_data: Any = []


def _extract_options(req: Any) -> Optional[Dict[str, Any]]:
    """Extrae parámetros opcionales de inferencia en un diccionario."""
    fields = ("temperature", "top_p", "top_k", "repeat_penalty", "num_ctx", "num_predict", "system_prompt")
    opts: Dict[str, Any] = {}
    for k in fields:
        val = getattr(req, k, None)
        if val is None:
            continue
        if k == "system_prompt":
            cleaned = str(val).strip()
            if not cleaned:
                continue
            opts[k] = cleaned
        else:
            opts[k] = val
    return opts or None


def _validate_office_request(req: Any) -> None:
    """Valida el tema y longitud de source_content para generación ofimática."""
    if not assistant.sanitizador.es_entrada_segura(req.topic):
        raise HTTPException(status_code=400, detail="Tema vacío o excede la longitud permitida.")
    if req.source_content is not None and len(req.source_content) > MAX_SOURCE_CONTENT_LEN:
        raise HTTPException(
            status_code=400,
            detail=f"El contenido fuente excede la longitud máxima permitida ({MAX_SOURCE_CONTENT_LEN} caracteres).",
        )


def _call_supported(fn: Callable[..., Any], *args: Any, **kwargs: Any) -> Any:
    """Pasa únicamente los keyword arguments soportados por la firma de `fn`."""
    sig = inspect.signature(fn)
    if any(p.kind == inspect.Parameter.VAR_KEYWORD for p in sig.parameters.values()):
        return fn(*args, **kwargs)
    filtered = {k: v for k, v in kwargs.items() if k in sig.parameters}
    return fn(*args, **filtered)


def _resolve_contained_path(raw_path: str, allowed_roots: List[Path], status_code: int = 403) -> Path:
    """Resuelve una ruta y verifica que permanezca dentro de los directorios permitidos."""
    if not isinstance(raw_path, str) or "\x00" in raw_path:
        raise HTTPException(status_code=400, detail="Ruta de archivo inválida.")
    try:
        resolved = Path(raw_path).resolve()
    except Exception:
        raise HTTPException(status_code=400, detail="Ruta de archivo inválida.")
    for root in allowed_roots:
        if resolved.is_relative_to(root.resolve()):
            return resolved
    raise HTTPException(status_code=status_code, detail="Acceso denegado: ruta fuera de los directorios permitidos.")


def _validate_output_path(output_path: Optional[str]) -> Optional[str]:
    """Confina `output_path` dentro de OUTPUT_DIR si se proporciona."""
    if not output_path:
        return None
    resolved = _resolve_contained_path(output_path, [OUTPUT_DIR], status_code=400)
    return str(resolved)


def _validate_template_name(template: Optional[str]) -> Optional[str]:
    """Valida que el nombre de plantilla no contenga bytes nulos ni secuencias de path traversal."""
    if not template:
        return None
    if "\x00" in template or ".." in template or "/" in template or "\\" in template:
        raise HTTPException(status_code=400, detail="Nombre de plantilla inválido.")
    return template


def _build_office_payload(result: Dict[str, Any]) -> Dict[str, Any]:
    filename = result.get("filename") or os.path.basename(result.get("file_path", ""))
    backup_name = os.path.basename(result.get("backup_path", "")) if result.get("backup_path") else None
    return {
        "success": True,
        "file_path": result["file_path"],
        "filename": filename,
        "download_url": f"/files/download/{filename}" if filename else None,
        "backup_path": result.get("backup_path"),
        "backup_saved": result.get("backup_path") is not None,
        "backup_message": f"✅ Copia guardada en Archivos/{backup_name}" if backup_name else None,
    }


def _stream_office_task(
    request: Request,
    task_fn: Callable[..., Dict[str, Any]],
) -> StreamingResponse:
    """Ejecuta la generación ofimática en un pool acotado emitiendo eventos SSE asíncronos."""
    loop = asyncio.get_running_loop()
    async_q: asyncio.Queue = asyncio.Queue()
    cancel_event = threading.Event()

    def _put_threadsafe(item: Any) -> None:
        try:
            loop.call_soon_threadsafe(async_q.put_nowait, item)
        except RuntimeError:
            pass

    def progress_cb(stage: str, percent: int, message: str) -> None:
        if not cancel_event.is_set():
            _put_threadsafe({"type": "progress", "stage": stage, "percent": percent, "message": message})

    def worker() -> None:
        try:
            sig = inspect.signature(task_fn)
            if len(sig.parameters) >= 2:
                result = task_fn(progress_cb, cancel_event)
            else:
                result = task_fn(progress_cb)
            if not cancel_event.is_set():
                _put_threadsafe({"type": "done", "result": _build_office_payload(result)})
        except NoModelAvailableError:
            if not cancel_event.is_set():
                _put_threadsafe({"type": "error", "code": NO_MODEL_ERROR_CODE, "detail": NO_MODEL_ERROR_MESSAGE})
        except Exception as exc:
            if cancel_event.is_set() or exc.__class__.__name__ == "GenerationCancelledError":
                pass
            else:
                _put_threadsafe({"type": "error", "code": 500, "detail": str(exc)})
        finally:
            _put_threadsafe(None)

    _get_stream_executor().submit(worker)

    async def event_stream():
        try:
            while True:
                if await request.is_disconnected():
                    cancel_event.set()
                    break
                try:
                    item = await asyncio.wait_for(async_q.get(), timeout=0.5)
                except asyncio.TimeoutError:
                    if await request.is_disconnected():
                        cancel_event.set()
                        break
                    yield ": keepalive\n\n"
                    continue
                if item is None:
                    break
                yield f"data: {json.dumps(item, ensure_ascii=False)}\n\n"
                if item.get("type") in ("done", "error"):
                    break
        finally:
            cancel_event.set()

    return StreamingResponse(
        event_stream(),
        media_type="text/event-stream",
        headers={"Cache-Control": "no-cache", "X-Accel-Buffering": "no"},
    )


@router.get("/health")
def health():
    ollama = assistant.reasoning_engine.ollama_engine
    modelos = ollama.listar_modelos() if ollama else []
    return {
        "status": "ok",
        "version": APP_VERSION,
        "ollama_available": bool(modelos),
        "ollama_modelos_instalados": modelos,
        "ollama_ultimo_modelo_usado": assistant.reasoning_engine.last_model_used,
        "file_processor_available": assistant.file_processor.available,
        "modos_disponibles": ["local", "online"],
    }


@router.get("/ollama/models")
def ollama_models():
    ollama = assistant.reasoning_engine.ollama_engine
    if not ollama:
        return {"models": []}
    return {"models": ollama.listar_modelos(force=True)}


def _normalize_model_tag(tag: str) -> str:
    t = (tag or "").strip().lower()
    if t and ":" not in t:
        return f"{t}:latest"
    return t


@router.get("/models/catalog")
def get_models_catalog():
    ollama = assistant.reasoning_engine.ollama_engine
    installed_models = ollama.listar_modelos() if ollama else []
    installed_raw_lower = {m.strip().lower() for m in installed_models if m}
    installed_norm = {_normalize_model_tag(m) for m in installed_models if m}

    models_out: List[Dict[str, Any]] = []
    for entry in MODEL_CATALOG:
        item = dict(entry)
        eid = (item.get("id") or "").strip()
        item["installed"] = (
            eid.lower() in installed_raw_lower
            or _normalize_model_tag(eid) in installed_norm
        )
        models_out.append(item)

    return {
        "version": APP_VERSION,
        "total_models": len(models_out),
        "total_hub_entries": len(models_out) + len(HUB_RESOURCES) + len(HUB_WORKFLOWS),
        "tabs": HUB_CATEGORIES,
        "models": models_out,
        "hub_resources": HUB_RESOURCES,
        "workflows": HUB_WORKFLOWS,
        "installed_models": installed_models,
    }


@router.get("/templates")
def get_templates():
    global _templates_cache_stamp, _templates_cache_data
    ppt_path = TEMPLATES_DIR / "powerpoint"
    word_path = TEMPLATES_DIR / "word"
    ppt_mtime = ppt_path.stat().st_mtime_ns if ppt_path.exists() else None
    word_mtime = word_path.stat().st_mtime_ns if word_path.exists() else None
    stamp = (ppt_mtime, word_mtime)

    with _templates_cache_lock:
        if _templates_cache_stamp == stamp:
            return {
                "powerpoint": list(_templates_cache_data["powerpoint"]),
                "word": list(_templates_cache_data["word"]),
            }

        ppt_templates: List[str] = []
        word_templates: List[str] = []

        if ppt_path.exists():
            ppt_templates = sorted(
                f.name for f in ppt_path.iterdir()
                if f.suffix.lower() in ('.pptx', '.potx', '.pptm')
                and not f.name.startswith(('~$', '.', '_temp'))
            )

        if word_path.exists():
            word_templates = sorted(
                f.name for f in word_path.iterdir()
                if f.suffix.lower() in ('.docx', '.dotx', '.docm')
                and not f.name.startswith(('~$', '.', '_temp'))
            )

        _templates_cache_data = {"powerpoint": ppt_templates, "word": word_templates}
        _templates_cache_stamp = stamp
        return {
            "powerpoint": list(ppt_templates),
            "word": list(word_templates),
        }


@router.get("/templates/packages")
def get_template_packages():
    """Retorna el catálogo JSON de paquetes comprimidos de plantillas."""
    global _packages_cache_mtime, _packages_cache_data
    catalog_path = PACKAGES_DIR / "templates_catalog.json"
    if not catalog_path.exists():
        return []
    try:
        mtime = catalog_path.stat().st_mtime_ns
        with _packages_cache_lock:
            if _packages_cache_mtime == mtime:
                return _packages_cache_data
            with open(catalog_path, "r", encoding="utf-8") as f:
                data = json.load(f)
            _packages_cache_data = data
            _packages_cache_mtime = mtime
            return data
    except Exception:
        return []


@router.get("/templates/packages/download/{package_name}")
def download_template_package(package_name: str):
    """Descarga directamente un paquete comprimido .zip de plantillas."""
    if "\x00" in package_name or "/" in package_name or "\\" in package_name or package_name in (".", ".."):
        raise HTTPException(status_code=400, detail="Nombre de archivo inválido")

    packages_root = PACKAGES_DIR.resolve()
    zip_path = (packages_root / package_name).resolve()
    if not zip_path.is_relative_to(packages_root):
        raise HTTPException(status_code=400, detail="Nombre de archivo inválido")
    if not zip_path.exists() or not zip_path.is_file():
        raise HTTPException(status_code=404, detail="Paquete de plantillas no encontrado")

    return FileResponse(
        str(zip_path),
        media_type="application/zip",
        filename=zip_path.name
    )


@router.post("/chat")
def chat(req: ChatRequest):
    if not assistant.sanitizador.es_entrada_segura(req.message):
        raise HTTPException(status_code=400, detail="Mensaje vacío o excede la longitud permitida.")

    options = _extract_options(req)
    try:
        target = assistant.direct_reason if req.direct else assistant.process_request
        res = _call_supported(
            target,
            req.message,
            modo=req.modo,
            model=req.model,
            api_key=req.api_key,
            options=options,
        )
        if len(res) == 3:
            response, steps, model_used = res
        else:
            response, steps = res
            model_used = assistant.reasoning_engine.last_model_used

        return {
            "response": response,
            "steps": [str(s) for s in steps],
            "modo": req.modo,
            "model_usado": model_used,
        }
    except NoModelAvailableError:
        raise HTTPException(status_code=NO_MODEL_ERROR_CODE, detail=NO_MODEL_ERROR_MESSAGE)
    except Exception as e:
        raise HTTPException(status_code=500, detail=str(e))


@router.post("/chat/stream")
async def chat_stream(req: ChatRequest, request: Request):
    if not assistant.sanitizador.es_entrada_segura(req.message):
        raise HTTPException(status_code=400, detail="Mensaje vacío o excede la longitud permitida.")

    options = _extract_options(req)
    try:
        target_model = assistant.prepare_stream_model(modo=req.modo, model=req.model)
    except NoModelAvailableError:
        raise HTTPException(status_code=NO_MODEL_ERROR_CODE, detail=NO_MODEL_ERROR_MESSAGE)

    loop = asyncio.get_running_loop()
    async_q: asyncio.Queue = asyncio.Queue()
    cancel_event = threading.Event()

    def _put_threadsafe(item: Any) -> None:
        try:
            loop.call_soon_threadsafe(async_q.put_nowait, item)
        except RuntimeError:
            pass

    def stream_cb(delta: str) -> None:
        if not cancel_event.is_set() and delta:
            _put_threadsafe({"type": "chunk", "delta": delta})

    def worker() -> None:
        try:
            res = _call_supported(
                assistant.stream_chat,
                req.message,
                direct=req.direct,
                modo=req.modo,
                model=target_model,
                api_key=req.api_key,
                options=options,
                stream_cb=stream_cb,
                cancel_event=cancel_event,
            )
            if len(res) == 3:
                response, _steps, model_used = res
            else:
                response, _steps = res
                model_used = assistant.reasoning_engine.last_model_used

            if not cancel_event.is_set():
                _put_threadsafe({
                    "type": "done",
                    "response": response,
                    "model_usado": model_used,
                    "modo": req.modo,
                })
        except NoModelAvailableError:
            if not cancel_event.is_set():
                _put_threadsafe({"type": "error", "code": NO_MODEL_ERROR_CODE, "detail": NO_MODEL_ERROR_MESSAGE})
        except Exception as exc:
            if cancel_event.is_set() or exc.__class__.__name__ == "GenerationCancelledError":
                pass
            else:
                _put_threadsafe({"type": "error", "code": 500, "detail": str(exc)})
        finally:
            _put_threadsafe(None)

    _get_stream_executor().submit(worker)

    async def event_stream():
        try:
            while True:
                if await request.is_disconnected():
                    cancel_event.set()
                    break
                try:
                    item = await asyncio.wait_for(async_q.get(), timeout=0.5)
                except asyncio.TimeoutError:
                    continue
                if item is None:
                    break
                yield f"data: {json.dumps(item, ensure_ascii=False)}\n\n"
                if item.get("type") in ("done", "error"):
                    break
        finally:
            cancel_event.set()

    return StreamingResponse(
        event_stream(),
        media_type="text/event-stream",
        headers={"Cache-Control": "no-cache", "X-Accel-Buffering": "no"},
    )


@router.post("/research")
def research(req: TopicRequest):
    if not assistant.sanitizador.es_entrada_segura(req.topic):
        raise HTTPException(status_code=400, detail="Tema vacío o excede la longitud permitida.")
    try:
        summary = assistant.research_topic(
            req.topic, modo=req.modo, model=req.model, api_key=req.api_key
        )
        return {"summary": summary}
    except NoModelAvailableError:
        raise HTTPException(status_code=NO_MODEL_ERROR_CODE, detail=NO_MODEL_ERROR_MESSAGE)
    except Exception as e:
        raise HTTPException(status_code=500, detail=str(e))


@router.post("/office/powerpoint")
def create_powerpoint(req: PresentationRequest):
    _validate_office_request(req)
    out_path = _validate_output_path(req.output_path)
    template = _validate_template_name(req.template)
    options = _extract_options(req)
    try:
        result = _call_supported(
            assistant.create_presentation,
            req.topic,
            output_path=out_path,
            theme=req.theme,
            modo=req.modo,
            filename=req.filename,
            template=template,
            model=req.model,
            api_key=req.api_key,
            source_content=req.source_content,
            options=options,
        )
        return _build_office_payload(result)
    except NoModelAvailableError:
        raise HTTPException(status_code=NO_MODEL_ERROR_CODE, detail=NO_MODEL_ERROR_MESSAGE)
    except Exception as e:
        raise HTTPException(status_code=500, detail=str(e))


@router.post("/office/powerpoint/stream")
async def stream_powerpoint(req: PresentationRequest, request: Request):
    _validate_office_request(req)
    out_path = _validate_output_path(req.output_path)
    template = _validate_template_name(req.template)
    options = _extract_options(req)

    def run_task(progress_cb: Callable[[str, int, str], None], cancel_event: threading.Event) -> Dict[str, Any]:
        return _call_supported(
            assistant.create_presentation,
            req.topic,
            output_path=out_path,
            theme=req.theme,
            modo=req.modo,
            filename=req.filename,
            template=template,
            model=req.model,
            api_key=req.api_key,
            source_content=req.source_content,
            options=options,
            progress_cb=progress_cb,
            cancel_event=cancel_event,
        )

    return _stream_office_task(request, run_task)


@router.post("/office/powerpoint/download")
def download_powerpoint(req: PresentationRequest):
    _validate_office_request(req)
    out_path = _validate_output_path(req.output_path)
    template = _validate_template_name(req.template)
    options = _extract_options(req)
    try:
        result = _call_supported(
            assistant.create_presentation,
            req.topic,
            output_path=out_path,
            theme=req.theme,
            modo=req.modo,
            filename=req.filename,
            template=template,
            model=req.model,
            api_key=req.api_key,
            source_content=req.source_content,
            options=options,
        )
        file_path = result["file_path"]
        return FileResponse(
            path=file_path,
            media_type="application/vnd.openxmlformats-officedocument.presentationml.presentation",
            filename=os.path.basename(file_path),
            headers={
                "X-Backup-Saved": "true" if result.get("backup_path") else "false",
                "X-Backup-Path": result.get("backup_path") or "",
            },
        )
    except NoModelAvailableError:
        raise HTTPException(status_code=NO_MODEL_ERROR_CODE, detail=NO_MODEL_ERROR_MESSAGE)
    except Exception as e:
        raise HTTPException(status_code=500, detail=str(e))


@router.post("/office/word")
def create_word(req: DocumentRequest):
    _validate_office_request(req)
    out_path = _validate_output_path(req.output_path)
    template = _validate_template_name(req.template)
    options = _extract_options(req)
    try:
        result = _call_supported(
            assistant.create_document,
            req.topic,
            output_path=out_path,
            style=req.style,
            modo=req.modo,
            filename=req.filename,
            template=template,
            model=req.model,
            api_key=req.api_key,
            source_content=req.source_content,
            options=options,
        )
        return _build_office_payload(result)
    except NoModelAvailableError:
        raise HTTPException(status_code=NO_MODEL_ERROR_CODE, detail=NO_MODEL_ERROR_MESSAGE)
    except Exception as e:
        raise HTTPException(status_code=500, detail=str(e))


@router.post("/office/word/stream")
async def stream_word(req: DocumentRequest, request: Request):
    _validate_office_request(req)
    out_path = _validate_output_path(req.output_path)
    template = _validate_template_name(req.template)
    options = _extract_options(req)

    def run_task(progress_cb: Callable[[str, int, str], None], cancel_event: threading.Event) -> Dict[str, Any]:
        return _call_supported(
            assistant.create_document,
            req.topic,
            output_path=out_path,
            style=req.style,
            modo=req.modo,
            filename=req.filename,
            template=template,
            model=req.model,
            api_key=req.api_key,
            source_content=req.source_content,
            options=options,
            progress_cb=progress_cb,
            cancel_event=cancel_event,
        )

    return _stream_office_task(request, run_task)


@router.post("/office/word/download")
def download_word(req: DocumentRequest):
    _validate_office_request(req)
    out_path = _validate_output_path(req.output_path)
    template = _validate_template_name(req.template)
    options = _extract_options(req)
    try:
        result = _call_supported(
            assistant.create_document,
            req.topic,
            output_path=out_path,
            style=req.style,
            modo=req.modo,
            filename=req.filename,
            template=template,
            model=req.model,
            api_key=req.api_key,
            source_content=req.source_content,
            options=options,
        )
        file_path = result["file_path"]
        return FileResponse(
            path=file_path,
            media_type="application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            filename=os.path.basename(file_path),
            headers={
                "X-Backup-Saved": "true" if result.get("backup_path") else "false",
                "X-Backup-Path": result.get("backup_path") or "",
            },
        )
    except NoModelAvailableError:
        raise HTTPException(status_code=NO_MODEL_ERROR_CODE, detail=NO_MODEL_ERROR_MESSAGE)
    except Exception as e:
        raise HTTPException(status_code=500, detail=str(e))


@router.post("/office/tips")
def office_tips(req: TipsRequest):
    try:
        return {"tips": assistant.get_office_tips(req.software)}
    except Exception as e:
        raise HTTPException(status_code=500, detail=str(e))


@router.get("/files/download/{filename}")
def download_generated_file(filename: str):
    """Descarga un archivo generado desde OUTPUT_DIR de forma segura."""
    if "\x00" in filename or "/" in filename or "\\" in filename or filename in (".", ".."):
        raise HTTPException(status_code=400, detail="Nombre de archivo inválido.")

    output_root = OUTPUT_DIR.resolve()
    target = (output_root / filename).resolve()
    if not target.is_relative_to(output_root):
        raise HTTPException(status_code=403, detail="Acceso denegado.")
    if not target.exists() or not target.is_file():
        raise HTTPException(status_code=404, detail="Archivo no encontrado.")

    ext = target.suffix.lower()
    if ext == ".pptx":
        media_type = "application/vnd.openxmlformats-officedocument.presentationml.presentation"
    elif ext == ".docx":
        media_type = "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    else:
        media_type = "application/octet-stream"

    return FileResponse(path=str(target), media_type=media_type, filename=target.name)


@router.post("/files/digest")
def digest_file(req: DigestRequest):
    raw_path = _resolve_contained_path(req.file_path, [ARCHIVOS_DIR, OUTPUT_DIR], status_code=403)
    if not raw_path.exists() or not raw_path.is_file():
        raise HTTPException(status_code=404, detail="Archivo no encontrado en el sistema.")

    out_path = _validate_output_path(req.output_path)

    try:
        resultado = _call_supported(
            assistant.digest_file,
            str(raw_path),
            out_path,
            req.instrucciones,
            modo=req.modo,
            model=req.model,
            api_key=req.api_key,
        )
    except NoModelAvailableError:
        raise HTTPException(status_code=NO_MODEL_ERROR_CODE, detail=NO_MODEL_ERROR_MESSAGE)
    except Exception as e:
        raise HTTPException(status_code=500, detail=str(e))

    if not resultado.get("success"):
        raise HTTPException(status_code=422, detail=resultado.get("error", "No se pudo procesar el archivo."))
    return resultado


@router.post("/text/correct")
def correct_text(req: CorrectRequest):
    sanitizado = assistant.sanitizador.limpiar_texto(req.text)
    corregido = assistant.typo_corrector.correct_text(sanitizado)
    return {"original": req.text, "sanitizado": sanitizado, "corregido": corregido}


@router.post("/files/upload")
async def upload_file(
    file: UploadFile = File(...),
    api_key: Optional[str] = Form(None),
    vision_model: Optional[str] = Form(None)
):
    clean_filename = assistant.sanitizador.sanitizar_nombre_archivo(file.filename)
    ARCHIVOS_DIR.mkdir(parents=True, exist_ok=True)
    archivos_root = ARCHIVOS_DIR.resolve()
    base_path = (archivos_root / clean_filename).resolve()
    if not base_path.is_relative_to(archivos_root):
        raise HTTPException(status_code=400, detail="Nombre de archivo inválido.")

    stem = base_path.stem
    suffix = base_path.suffix
    file_path = base_path
    fd: Optional[int] = None
    for attempt in range(16):
        candidate = base_path if attempt == 0 else (archivos_root / f"{stem}_{uuid.uuid4().hex[:8]}{suffix}")
        try:
            fd = os.open(str(candidate), os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            file_path = candidate
            break
        except FileExistsError:
            continue
    if fd is None:
        raise HTTPException(status_code=500, detail="No se pudo asignar un nombre único para el archivo.")

    total_bytes = 0
    try:
        with os.fdopen(fd, "wb") as buffer:
            fd = None
            while chunk := await file.read(1024 * 64):
                total_bytes += len(chunk)
                if total_bytes > MAX_UPLOAD_BYTES:
                    raise HTTPException(status_code=413, detail="El archivo excede el tamaño máximo permitido (50 MB).")
                buffer.write(chunk)
    except HTTPException:
        if fd is not None:
            os.close(fd)
        file_path.unlink(missing_ok=True)
        raise
    except Exception as e:
        if fd is not None:
            os.close(fd)
        file_path.unlink(missing_ok=True)
        raise HTTPException(status_code=500, detail=f"Error al guardar el archivo: {e}")

    result = await asyncio.to_thread(assistant.file_processor.process_local_file, str(file_path))
    if not result.get("success"):
        file_path.unlink(missing_ok=True)
        raise HTTPException(status_code=422, detail=result.get("error", "Error procesando el archivo"))

    result["stored_path"] = str(file_path)
    return result


@router.post("/system/shutdown")
def shutdown():
    with _shutdown_handler_lock:
        handler = _shutdown_handler

    def _run_shutdown() -> None:
        import time
        time.sleep(0.05)
        try:
            if handler is not None:
                handler()
        finally:
            try:
                reasoning = getattr(assistant, "reasoning_engine", None)
                if reasoning is not None and hasattr(reasoning, "shutdown"):
                    reasoning.shutdown()
            except Exception:
                pass
            shutdown_stream_executor(wait=False)

    if handler is not None:
        threading.Thread(target=_run_shutdown, daemon=True, name="kofu-shutdown").start()

    return {"status": "shutting_down", "message": "Servidor Kofu detenido."}
