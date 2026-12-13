# -*- coding: utf-8 -*-
import os
import sys
from pathlib import Path

def get_base_dir() -> Path:
    if getattr(sys, 'frozen', False):
        return Path(sys._MEIPASS)
    else:
        return Path(__file__).resolve().parent.parent.parent

def get_exec_dir() -> Path:
    if getattr(sys, 'frozen', False):
        return Path(sys.executable).parent
    else:
        return Path(__file__).resolve().parent.parent.parent

def get_data_dir(exec_dir: Path) -> Path:
    """Usa exec_dir en modo portable; si exec_dir es solo lectura, usa ruta estándar de usuario."""
    try:
        if os.access(exec_dir, os.W_OK):
            return exec_dir
    except OSError:
        pass
    if sys.platform == 'win32':
        base = Path(os.environ.get('LOCALAPPDATA') or (Path.home() / 'AppData' / 'Local'))
        return base / 'Kofu'
    if sys.platform == 'darwin':
        return Path.home() / 'Library' / 'Application Support' / 'Kofu'
    xdg_data = os.environ.get('XDG_DATA_HOME')
    base = Path(xdg_data) if xdg_data else (Path.home() / '.local' / 'share')
    return base / 'kofu'

BASE_DIR = get_base_dir()
EXEC_DIR = get_exec_dir()
DATA_DIR = get_data_dir(EXEC_DIR)

TEMPLATES_DIR = BASE_DIR / 'templates'
PACKAGES_DIR = TEMPLATES_DIR / 'packages'
WEB_DIR = BASE_DIR / 'web'
NATIVE_DIR = BASE_DIR / 'native'
OUTPUT_DIR = DATA_DIR / 'output'
ARCHIVOS_DIR = DATA_DIR / 'archivos'
CACHE_DIR = DATA_DIR / '.kofu_cache'
BIN_DIR = EXEC_DIR / 'bin'
MODELS_DIR = EXEC_DIR / 'models' if (EXEC_DIR / 'models').exists() and any((EXEC_DIR / 'models').glob('*.gguf')) else DATA_DIR / 'models'

# Ensure directories exist
OUTPUT_DIR.mkdir(parents=True, exist_ok=True)
ARCHIVOS_DIR.mkdir(parents=True, exist_ok=True)
CACHE_DIR.mkdir(parents=True, exist_ok=True)
