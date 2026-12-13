# -*- mode: python ; coding: utf-8 -*-
from pathlib import Path
from PyInstaller.utils.hooks import collect_submodules

ROOT = Path(SPECPATH).resolve()

datas = [
    ('web', 'web'),
    ('templates', 'templates'),
    ('assets', 'assets'),
]

binaries = []
for search_dir in (ROOT / 'rust' / 'target' / 'release', ROOT / 'native'):
    for lib_name in (
        'libkofu_core.so',
        'kofu_core.dll',
        'libkofu_core.dylib',
        'libkofu_native.so',
        'kofu_native.dll',
        'libkofu_native.dylib',
    ):
        candidate = search_dir / lib_name
        if candidate.is_file():
            binaries.append((str(candidate), 'native'))

hiddenimports = [
    # Backend modules (backend/src)
    'api',
    'routes',
    'assistant',
    'catalog',
    'config',
    'file_processor',
    'knowledge_base',
    'office_agent',
    'ollama_client',
    'paths',
    'reasoning',
    'sanitization',
    'schemas',
    'native_bridge',
    # Web / ASGI / Validation
    'uvicorn',
    'uvicorn.logging',
    'uvicorn.loops.auto',
    'uvicorn.protocols.http.auto',
    'uvicorn.lifespan.on',
    'fastapi',
    'starlette',
    'pydantic',
    'pydantic_core',
    'multipart',
    'python_multipart',
    'anyio',
    'h11',
    # Office / Document / Runtime packages
    'docx',
    'pptx',
    'lxml',
    'lxml.etree',
    'lxml._elementpath',
    'PIL',
    'bs4',
    'pypdf',
    'openpyxl',
    'requests',
    'dotenv',
    'webview',
]

for pkg in ('fastapi', 'uvicorn', 'pydantic', 'docx', 'pptx'):
    try:
        hiddenimports.extend(collect_submodules(pkg))
    except Exception:
        pass

hiddenimports = sorted(set(hiddenimports))

excludes = [
    'tkinter',
    '_tkinter',
    'matplotlib',
    'scipy',
    'numpy.testing',
    'pytest',
    'IPython',
    'notebook',
    'PyQt5',
    'PyQt6',
    'PySide6',
]

a = Analysis(
    ['backend/src/main.py'],
    pathex=['backend/src'],
    binaries=binaries,
    datas=datas,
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
    name='kofu',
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
    name='kofu',
)
