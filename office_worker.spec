# -*- mode: python ; coding: utf-8 -*-
"""PyInstaller spec for the minimal Python Office sidecar (ONLY python-docx / python-pptx)."""
from PyInstaller.utils.hooks import collect_submodules

hiddenimports = [
    'office_worker',
    'office_agent',
    'paths',
    'docx',
    'pptx',
    'lxml',
    'lxml.etree',
    'lxml._elementpath',
    'PIL',
    'PIL.Image',
]

for pkg in ('docx', 'pptx'):
    try:
        hiddenimports.extend(collect_submodules(pkg))
    except Exception:
        pass

hiddenimports = sorted(set(hiddenimports))

excludes = [
    'fastapi',
    'uvicorn',
    'starlette',
    'pydantic',
    'pydantic_core',
    'requests',
    'webview',
    'openpyxl',
    'pypdf',
    'bs4',
    'tkinter',
    '_tkinter',
    'matplotlib',
    'scipy',
    'numpy',
    'pytest',
    'IPython',
    'notebook',
    'PyQt5',
    'PyQt6',
    'PySide6',
]

a = Analysis(
    ['backend/src/office_worker.py'],
    pathex=['backend/src'],
    binaries=[],
    datas=[],
    hiddenimports=hiddenimports,
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    excludes=excludes,
    noarchive=False,
    optimize=0,
)

pyz = PYZ(a.pure)

exe = EXE(
    pyz,
    a.scripts,
    [],
    exclude_binaries=True,
    name='kofu-office-worker',
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=False,
    console=True,
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch=None,
    codesign_identity=None,
    entitlements_file=None,
)

coll = COLLECT(
    exe,
    a.binaries,
    a.datas,
    strip=False,
    upx=False,
    upx_exclude=[],
    name='kofu-office-worker',
)
