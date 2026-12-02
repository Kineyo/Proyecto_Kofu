# -*- coding: utf-8 -*-
"""
Rutas API para Kofu v1.5
Endpoints optimizados, seguros contra Path Traversal y con streaming eficiente de archivos.
"""
import inspect
import json
import os
import queue
import threading
import uuid
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional

from fastapi import APIRouter, File, Form, HTTPException, UploadFile
from fastapi.responses import FileResponse, StreamingResponse

from assistant import AIAssistant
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

router = APIRouter()
assistant = AIAssistant()


def _extract_options(req: Any) -> Optional[Dict[str, Any]]:
    """Extrae parámetros opcionales de inferencia en un diccionario."""
    fields = ("temperature", "top_p", "top_k", "repeat_penalty", "num_ctx", "system_prompt")
    opts = {k: getattr(req, k) for k in fields if getattr(req, k, None) is not None}
    return opts or None


def _call_supported(fn: Callable[..., Any], *args: Any, **kwargs: Any) -> Any:
    """Pasa únicamente los keyword arguments soportados por la firma de `fn`."""
    sig = inspect.signature(fn)
    if any(p.kind == inspect.Parameter.VAR_KEYWORD for p in sig.parameters.values()):
        return fn(*args, **kwargs)
    filtered = {k: v for k, v in kwargs.items() if k in sig.parameters}
    return fn(*args, **filtered)


def _resolve_contained_path(raw_path: str, allowed_roots: List[Path], status_code: int = 403) -> Path:
    """Resuelve una ruta y verifica que permanezca dentro de los directorios permitidos."""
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
    """Valida que el nombre de plantilla no contenga secuencias de path traversal."""
    if not template:
        return None
    if ".." in template or "/" in template or "\\" in template:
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


def _stream_office_task(task_fn: Callable[[Callable[[str, int, str], None]], Dict[str, Any]]) -> StreamingResponse:
    """Ejecuta la generación ofimática en un hilo emitiendo eventos SSE de progreso."""
    q: queue.Queue = queue.Queue()

    def progress_cb(stage: str, percent: int, message: str) -> None:
        q.put({"type": "progress", "stage": stage, "percent": percent, "message": message})

    def worker() -> None:
        try:
            result = task_fn(progress_cb)
            q.put({"type": "done", "result": _build_office_payload(result)})
        except NoModelAvailableError:
            q.put({"type": "error", "code": NO_MODEL_ERROR_CODE, "detail": NO_MODEL_ERROR_MESSAGE})
        except Exception as exc:
            q.put({"type": "error", "code": 500, "detail": str(exc)})

    threading.Thread(target=worker, daemon=True).start()

    def event_stream():
        while True:
            item = q.get()
            yield f"data: {json.dumps(item, ensure_ascii=False)}\n\n"
            if item["type"] in ("done", "error"):
                break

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
        "ollama_available": ollama.available if ollama else False,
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


@router.get("/templates")
def get_templates():
    ppt_templates: List[str] = []
    word_templates: List[str] = []

    ppt_path = TEMPLATES_DIR / "powerpoint"
    if ppt_path.exists():
        ppt_templates = [
            f.name for f in ppt_path.iterdir()
            if f.suffix.lower() in ('.pptx', '.potx', '.pptm')
            and not f.name.startswith(('~$', '.', '_temp'))
        ]

    word_path = TEMPLATES_DIR / "word"
    if word_path.exists():
        word_templates = [
            f.name for f in word_path.iterdir()
            if f.suffix.lower() in ('.docx', '.dotx', '.docm')
            and not f.name.startswith(('~$', '.', '_temp'))
        ]

    return {
        "powerpoint": sorted(ppt_templates),
        "word": sorted(word_templates)
    }


@router.get("/templates/packages")
def get_template_packages():
    """Retorna el catálogo JSON de paquetes comprimidos de plantillas."""
    catalog_path = PACKAGES_DIR / "templates_catalog.json"
    if catalog_path.exists():
        try:
            with open(catalog_path, "r", encoding="utf-8") as f:
                return json.load(f)
        except Exception:
            pass
    return []


@router.get("/templates/packages/download/{package_name}")
def download_template_package(package_name: str):
    """Descarga directamente un paquete comprimido .zip de plantillas."""
    if "/" in package_name or "\\" in package_name or package_name in (".", ".."):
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
def stream_powerpoint(req: PresentationRequest):
    out_path = _validate_output_path(req.output_path)
    template = _validate_template_name(req.template)
    options = _extract_options(req)

    def run_task(progress_cb: Callable[[str, int, str], None]) -> Dict[str, Any]:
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
        )

    return _stream_office_task(run_task)


@router.post("/office/powerpoint/download")
def download_powerpoint(req: PresentationRequest):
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
def stream_word(req: DocumentRequest):
    out_path = _validate_output_path(req.output_path)
    template = _validate_template_name(req.template)
    options = _extract_options(req)

    def run_task(progress_cb: Callable[[str, int, str], None]) -> Dict[str, Any]:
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
        )

    return _stream_office_task(run_task)


@router.post("/office/word/download")
def download_word(req: DocumentRequest):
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
    if "/" in filename or "\\" in filename or filename in (".", ".."):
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
        resultado = assistant.digest_file(
            str(raw_path),
            out_path,
            req.instrucciones,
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
    file_path = (archivos_root / clean_filename).resolve()
    if not file_path.is_relative_to(archivos_root):
        raise HTTPException(status_code=400, detail="Nombre de archivo inválido.")

    if file_path.exists():
        stem = file_path.stem
        suffix = file_path.suffix
        file_path = archivos_root / f"{stem}_{uuid.uuid4().hex[:8]}{suffix}"

    total_bytes = 0
    try:
        with open(file_path, "wb") as buffer:
            while chunk := await file.read(1024 * 64):
                total_bytes += len(chunk)
                if total_bytes > MAX_UPLOAD_BYTES:
                    raise HTTPException(status_code=413, detail="El archivo excede el tamaño máximo permitido (50 MB).")
                buffer.write(chunk)
    except HTTPException:
        file_path.unlink(missing_ok=True)
        raise
    except Exception as e:
        file_path.unlink(missing_ok=True)
        raise HTTPException(status_code=500, detail=f"Error al guardar el archivo: {e}")

    result = assistant.file_processor.process_local_file(str(file_path))
    if not result.get("success"):
        file_path.unlink(missing_ok=True)
        raise HTTPException(status_code=422, detail=result.get("error", "Error procesando el archivo"))

    result["stored_path"] = str(file_path)
    return result


@router.post("/system/shutdown")
def shutdown():
    def terminate():
        import time
        time.sleep(0.5)
        os._exit(0)

    threading.Thread(target=terminate, daemon=True).start()
    return {"status": "shutting_down", "message": "Servidor Kofu detenido."}
