# -*- coding: utf-8 -*-
"""
Kofu AI v1.5 - Orquestador Principal
"""
import argparse
import multiprocessing
import os
import subprocess
import sys
import threading
import time
import urllib.request
import webbrowser

import uvicorn
from api import app
from config import APP_VERSION, APP_NAME, find_free_port, PREFERRED_PORTS, DEFAULT_OLLAMA_URL
from paths import EXEC_DIR


def start_ollama():
    """Verifica si Ollama está respondiendo o intenta iniciarlo localmente."""
    try:
        urllib.request.urlopen(DEFAULT_OLLAMA_URL, timeout=1.5)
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
            time.sleep(2)
        except Exception:
            pass


def main():
    parser = argparse.ArgumentParser(description=f"{APP_NAME} Server v{APP_VERSION}")
    parser.add_argument("--browser", action="store_true", help="Abrir en navegador web estándar en lugar de PyWebView")
    parser.add_argument("--port", type=int, default=None, help="Puerto personalizado para el servidor")
    args, _ = parser.parse_known_args()

    print("==================================================")
    print(f"      {APP_NAME} v{APP_VERSION} - Servidor Autónomo")
    print("==================================================")

    start_ollama()

    port = args.port or find_free_port(PREFERRED_PORTS)
    url = f"http://127.0.0.1:{port}"

    port_file = EXEC_DIR / ".port"
    try:
        port_file.write_text(str(port), encoding="utf-8")
    except Exception:
        pass

    config = uvicorn.Config(
        app,
        host="127.0.0.1",
        port=port,
        log_level="warning",
        ws="none"
    )
    server = uvicorn.Server(config)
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
        server.should_exit = True
        server_thread.join(timeout=3)
        try:
            port_file.unlink(missing_ok=True)
        except Exception:
            pass

    print("Kofu se ha detenido correctamente.")


if __name__ == "__main__":
    multiprocessing.freeze_support()
    main()
