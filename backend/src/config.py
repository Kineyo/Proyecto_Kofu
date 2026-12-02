# -*- coding: utf-8 -*-
import os
import socket
from pathlib import Path

try:
    from dotenv import load_dotenv
    load_dotenv()
except ImportError:
    pass

APP_NAME = "Kofu AI"
APP_VERSION = "1.5.0"


def _normalize_ollama_url(raw_url: str) -> str:
    url = (raw_url or "http://localhost:11434").strip().rstrip("/")
    if not url.startswith(("http://", "https://")):
        url = f"http://{url}"
    # 0.0.0.0 is a bind address, not a valid client target on Windows
    url = url.replace("://0.0.0.0", "://127.0.0.1")
    return url


DEFAULT_OLLAMA_URL = _normalize_ollama_url(os.getenv("OLLAMA_HOST", "http://localhost:11434"))

DEFAULT_OLLAMA_MODELS = [
    os.getenv("OLLAMA_MODEL_PRIMARY", "qwen2.5:7b"),
    os.getenv("OLLAMA_MODEL_FALLBACK", "qwen2.5:3b"),
    "qwen2.5:latest",
    "qwen2.5:14b",
    "qwen2.5-coder:7b",
    "qwen2.5-coder:1.5b",
    "qwen2.5:1.5b",
    "qwen2.5:0.5b",
    "llama3.2:latest",
    "mistral:latest",
    "hf.co/shebxyd/kofu-gemma4-edge",
    "hf.co/shebxyd/kofu-v2-edge",
    "hf.co/shebxyd/kofu-2b-edge",
    "hf.co/shebxyd/aura-1b-edge",
    "hf.co/shebxyd/Kaze-4.7B-A530M-MIT",
    "hf.co/shebxyd/Kaze-Phi4-MoE-MIT",
    "hf.co/shebxyd/Qwen3.5-2B-Pentest-Local-GGUF",
]

OLLAMA_TIMEOUT_CHECK = 4
OLLAMA_TIMEOUT_GENERATE = 300

NO_MODEL_ERROR_CODE = 418
NO_MODEL_ERROR_MESSAGE = "Error 418; No se encontró ningún modelo en Ollama. Ejecuta: ollama run qwen2.5:7b"

PREFERRED_PORTS = [8000, 8080, 8888, 5000]
CONTEXT_EXPIRATION_HOURS = 12

def find_free_port(candidates: list[int]) -> int:
    for port in candidates:
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            try:
                s.bind(("127.0.0.1", port))
                return port
            except OSError:
                continue
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]
