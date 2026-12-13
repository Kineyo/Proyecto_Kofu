# -*- coding: utf-8 -*-
"""
Kofu AI v1.5 - Orquestador Principal
"""
import argparse
import atexit
import multiprocessing
import os
from pathlib import Path
import socket
import subprocess
import sys
import threading
import time
from typing import Optional
import urllib.request
import webbrowser

import uvicorn
from api import app
from config import APP_VERSION, APP_NAME, find_free_port, PREFERRED_PORTS, DEFAULT_OLLAMA_URL
from paths import BIN_DIR, EXEC_DIR, MODELS_DIR
from routes import assistant, set_shutdown_handler, shutdown_stream_executor

try:
    from reasoning import HybridReasoningEngine
except ImportError:
    HybridReasoningEngine = None


def start_ollama():
    """Verifica si Ollama está respondiendo o intenta iniciarlo localmente."""
    try:
        with urllib.request.urlopen(DEFAULT_OLLAMA_URL, timeout=1.5):
            pass
    except Exception:
        try:
            print("Iniciando servicio de Ollama en segundo plano...")
            popen_kwargs = {
                "stdout": subprocess.DEVNULL,
                "stderr": subprocess.DEVNULL,
            }
            if sys.platform == "win32":
                popen_kwargs["creationflags"] = getattr(subprocess, "CREATE_NO_WINDOW", 0)
            subprocess.Popen(["ollama", "serve"], **popen_kwargs)
            deadline = time.monotonic() + 2.0
            while time.monotonic() < deadline:
                try:
                    with urllib.request.urlopen(DEFAULT_OLLAMA_URL, timeout=0.3):
                        break
                except Exception:
                    time.sleep(0.1)
        except Exception:
            pass


def start_llama_server() -> Optional[subprocess.Popen]:
    """Inicia llama-server local si existe el binario y un modelo GGUF disponible."""
    llama_bin = BIN_DIR / ("llama-server.exe" if sys.platform == "win32" else "llama-server")
    env_model = os.getenv("KOFU_GGUF_MODEL", "").strip()
    if env_model:
        gguf_model: Optional[Path] = Path(env_model)
    elif MODELS_DIR.is_dir():
        gguf_model = next(iter(sorted(MODELS_DIR.glob("*.gguf"))), None)
    else:
        gguf_model = None

    if not llama_bin.is_file() or gguf_model is None or not gguf_model.is_file():
        return None

    try:
        with socket.create_connection(("127.0.0.1", 11435), timeout=0.5):
            return None
    except OSError:
        pass

    try:
        popen_kwargs = {
            "stdout": subprocess.DEVNULL,
            "stderr": subprocess.DEVNULL,
        }
        if sys.platform == "win32":
            popen_kwargs["creationflags"] = getattr(subprocess, "CREATE_NO_WINDOW", 0)
        proc = subprocess.Popen(
            [
                str(llama_bin),
                "-m",
                str(gguf_model),
                "--host",
                "127.0.0.1",
                "--port",
                "11435",
                "-c",
                "4096",
            ],
            **popen_kwargs,
        )
        os.environ["KOFU_LLAMA_SERVER_ACTIVE"] = "1"
        return proc
    except Exception:
        return None


def main():
    parser = argparse.ArgumentParser(description=f"{APP_NAME} Server v{APP_VERSION}")
    parser.add_argument("--browser", action="store_true", help="Abrir en navegador web estándar en lugar de PyWebView")
    parser.add_argument("--port", type=int, default=None, help="Puerto personalizado para el servidor")
    args, _ = parser.parse_known_args()

    print("==================================================")
    print(f"      {APP_NAME} v{APP_VERSION} - Servidor Autónomo")
    print("==================================================")

    start_ollama()
    llama_proc = start_llama_server()

    port = args.port or find_free_port(PREFERRED_PORTS)
    url = f"http://127.0.0.1:{port}"

    port_file = EXEC_DIR / ".port"
    cleaned = threading.Event()

    def _cleanup_runtime() -> None:
        if cleaned.is_set():
            return
        cleaned.set()
        if llama_proc is not None:
            try:
                if llama_proc.poll() is None:
                    llama_proc.terminate()
                    try:
                        llama_proc.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        llama_proc.kill()
            except Exception:
                pass
        try:
            port_file.unlink(missing_ok=True)
        except Exception:
            pass
        try:
            reasoning = getattr(assistant, "reasoning_engine", None)
            if reasoning is not None and hasattr(reasoning, "shutdown"):
                reasoning.shutdown()
            elif HybridReasoningEngine is not None and hasattr(HybridReasoningEngine, "shutdown"):
                HybridReasoningEngine.shutdown(assistant.reasoning_engine)
        except Exception:
            pass
        shutdown_stream_executor(wait=False)

    atexit.register(_cleanup_runtime)

    try:
        port_file.write_text(str(port), encoding="utf-8")
    except Exception:
        pass

    config = uvicorn.Config(
        app,
        host="127.0.0.1",
        port=port,
        log_level="warning",
        ws="none",
        timeout_keep_alive=30,
    )
    server = uvicorn.Server(config)

    def _handle_shutdown() -> None:
        server.should_exit = True
        _cleanup_runtime()

    set_shutdown_handler(_handle_shutdown)

    server_thread = threading.Thread(target=server.run, daemon=True)
    server_thread.start()

    # Esperar a que Uvicorn termine de enlazar el puerto o falle al iniciar
    deadline = time.monotonic() + 10.0
    while not server.started and server_thread.is_alive() and time.monotonic() < deadline:
        time.sleep(0.05)

    if not server.started:
        print(f"ERROR: El servidor no pudo iniciar en {url}.")
        server.should_exit = True
        server_thread.join(timeout=2)
        return

    print(f"\n🚀 Servidor Kofu v{APP_VERSION} activo en: {url}")

    try:
        if args.browser:
            print("Abriendo interfaz en el navegador web predeterminado...")
            webbrowser.open(f"{url}/web/index.html")
            try:
                while server_thread.is_alive():
                    time.sleep(0.5)
            except KeyboardInterrupt:
                print("\nDeteniendo servidor Kofu...")
                server.should_exit = True
        else:
            try:
                import webview
                print("Iniciando ventana de aplicación (PyWebView)...")
                webview.create_window(f'{APP_NAME} v{APP_VERSION}', f"{url}/web/index.html", width=1280, height=840)
                webview.start()
                server.should_exit = True
            except (ImportError, Exception) as e:
                print(f"Interfaz nativa no disponible ({e}). Abriendo en navegador...")
                webbrowser.open(f"{url}/web/index.html")
                try:
                    while server_thread.is_alive():
                        time.sleep(0.5)
                except KeyboardInterrupt:
                    server.should_exit = True
    finally:
        set_shutdown_handler(None)
        server.should_exit = True
        server_thread.join(timeout=3)
        _cleanup_runtime()

    print("Kofu se ha detenido correctamente.")


if __name__ == "__main__":
    multiprocessing.freeze_support()
    main()
