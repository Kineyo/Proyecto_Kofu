# -*- coding: utf-8 -*-
import os
import socket
from pathlib import Path

try:
    from paths import BASE_DIR, EXEC_DIR
except ImportError:
    BASE_DIR = Path(__file__).resolve().parent.parent.parent
    EXEC_DIR = BASE_DIR

try:
    from dotenv import load_dotenv
    _env_loaded = False
    _seen_env_dirs = []
    for _candidate_dir in (EXEC_DIR, BASE_DIR):
        if _candidate_dir in _seen_env_dirs:
            continue
        _seen_env_dirs.append(_candidate_dir)
        _dotenv_path = _candidate_dir / ".env"
        if _dotenv_path.is_file():
            load_dotenv(dotenv_path=_dotenv_path)
            _env_loaded = True
    if not _env_loaded:
        load_dotenv()
except ImportError:
    pass

APP_NAME = "Kofu AI"
APP_VERSION = "1.5.0"


def _env_nonempty(*names: str, default: str = "") -> str:
    """Devuelve el primer valor no vacío entre las variables de entorno indicadas."""
    for name in names:
        val = os.getenv(name)
        if val is not None and val.strip():
            return val.strip()
    return default


def _normalize_ollama_url(raw_url: str) -> str:
    url = (raw_url or "http://127.0.0.1:11434").strip().rstrip("/")
    if not url.startswith(("http://", "https://")):
        url = f"http://{url}"
    # 0.0.0.0 is a bind address, not a valid client target on Windows
    url = url.replace("://0.0.0.0", "://127.0.0.1")
    return url


DEFAULT_OLLAMA_URL = _normalize_ollama_url(
    _env_nonempty("OLLAMA_HOST", "OLLAMA_BASE_URL", default="http://127.0.0.1:11434")
)
DEFAULT_LLAMA_SERVER_URL = _normalize_ollama_url(
    _env_nonempty("LLAMA_SERVER_URL", default="http://127.0.0.1:11435")
)
OLLAMA_KEEP_ALIVE = _env_nonempty("OLLAMA_KEEP_ALIVE", default="10m")

DEFAULT_OLLAMA_MODELS = [
    _env_nonempty("OLLAMA_MODEL_PRIMARY", "OLLAMA_MODEL", default="qwen2.5:7b"),
    _env_nonempty("OLLAMA_MODEL_FALLBACK", default="qwen2.5:3b"),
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
    # Catálogo ampliado (Qwen 3 / 3.5, Gemma 3, DeepSeek-R1, Phi-4, Llama 3, Mistral NeMo, LiquidAI)
    "qwen3.5:4b",
    "qwen3:8b",
    "qwen3:4b",
    "qwen3:1.7b",
    "qwen2.5-coder:14b",
    "qwen2.5-coder:3b",
    "qwen2.5:32b",
    "hf.co/LiquidAI/LFM3-1.7B-GGUF:Q4_K_M",
    "gemma3:4b",
    "gemma3:12b",
    "deepseek-r1:7b",
    "deepseek-r1:8b",
    "phi4-mini:latest",
    "llama3.2:3b",
    "llama3.1:8b",
    "mistral-nemo:latest",
]

OLLAMA_TIMEOUT_CHECK = 2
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
