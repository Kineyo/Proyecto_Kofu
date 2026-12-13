# -*- coding: utf-8 -*-
"""
Módulo de Sanitización para Kofu v1.5
Protección contra Path Traversal, caracteres de control y normalización de texto.
"""
import os
import re
from pathlib import Path
from typing import Optional

try:
    import native_bridge
except ImportError:
    native_bridge = None  # type: ignore[assignment]

_WINDOWS_RESERVED_NAMES = {
    "CON", "PRN", "AUX", "NUL",
    *(f"COM{i}" for i in range(1, 10)),
    *(f"LPT{i}" for i in range(1, 10)),
}


class SanitizadorEntrada:
    @staticmethod
    def limpiar_texto(texto: str) -> str:
        if not texto:
            return ""
        if native_bridge is not None:
            return native_bridge.clean_text(str(texto))
        # Eliminar caracteres nulos y caracteres de control (excepto tab y saltos de línea comunes)
        texto = re.sub(r"[\x00-\x08\x0B\x0C\x0E-\x1F\x7F-\x9F]", "", str(texto))
        # Normalizar espacios en blanco repetitivos
        texto = re.sub(r"[ \t]+", " ", texto)
        return texto.strip()

    @staticmethod
    def es_entrada_segura(texto: str) -> bool:
        if not texto or not isinstance(texto, str):
            return False
        # Validar longitud prudente
        return 0 < len(texto.strip()) <= 500000

    @staticmethod
    def sanitizar_nombre_archivo(nombre: Optional[str]) -> str:
        if not nombre or not isinstance(nombre, str):
            return "documento_kofu"
        if native_bridge is not None:
            return native_bridge.sanitize_filename(nombre)
        # Tomar únicamente el basename para evitar Path Traversal (../../etc/...)
        nombre_base = Path(nombre.replace("\\", "/")).name
        # Reemplazar caracteres peligrosos o reservados en Windows/Linux
        limpio = re.sub(r'[<>:"/\\|?*\x00-\x1F]', "_", nombre_base)
        limpio = limpio.strip(" .")
        if not limpio:
            return "documento_kofu"
        stem = Path(limpio).stem.upper()
        if stem in _WINDOWS_RESERVED_NAMES:
            limpio = f"_{limpio}"
        return limpio[:255]


class TypoCorrector:
    """
    Corrector suave sin mutaciones semánticas forzadas.
    Permite normalizar comandos explícitos de documentos sin romper el vocabulario general.
    """
    def correct_text(self, text: str) -> str:
        # Los LLMs modernos comprenden lenguaje natural directamente sin preprocesamiento agresivo.
        return text
