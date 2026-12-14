# AGENTS.md — Reglas Canónicas y Arquitectura de Proyecto Kofu

Este documento define las reglas canónicas de ingeniería, el stack oficial, los contratos de seguridad y los flujos de verificación de **Proyecto Kofu (`v1.6.0`)**. Todo agente o colaborador debe seguir estas directrices antes de modificar código.

---

## 1. Stack Canónico y Principios de Arquitectura

Kofu opera con una arquitectura híbrida de **baja latencia y 100% offline**:

| Capa | Tecnología Canónica | Ubicación | Responsabilidad |
|---|---|---|---|
| **Shell de Escritorio** | **Tauri v2** (Rust + WebView nativo del SO) | `src-tauri/` | Ventana nativa (`1280×840`, sin abrir navegador), comandos IPC y puente HTTP local (`http_bridge.rs`). Usa `frontendDist: "../web"` sin Node.js/npm. |
| **Núcleo Nativo y Launcher** | **Rust** (`rlib`, `cdylib`, `bin`) | `rust/kofu-core/` | Lógica crítica en nativo, almacenamiento binario `.kbin` (`binary_store.rs`), RAG híbrido Wikipedia+Alpaca+adjuntos (`rag_engine.rs`), guías editoriales (`style_guides.rs`), pipeline secuencial multipágina (`doc_pipeline.rs`), generación/lectura `.xlsx` (`excel_engine.rs`), ingesta documental (`file_ingest.rs`), descarga de modelos (`model_downloader.rs`), gestor `llama-server`, cliente HTTP LLM, snapshot/parches y binario `kofu-launcher`. |
| **Worker Ofimático Mínimo** | **Python 3.10+** (`python-docx`, `python-pptx`, `Pillow`) | `backend/src/office_worker.py`, `office_agent.py`, `paths.py`, `office_worker.spec` | **Únicamente** generación, inserción de imágenes e inspección de `.docx`/`.pptx` (en modo `--daemon` JSONL o sidecar `kofu-office-worker`). |
| **Frontend & Mini-Editor** | **HTML5 + CSS3 + ES6+ Vanilla** | `web/` | Interfaz SPA sin bundler ni CDN, tema oscuro/claro, streaming SSE, catálogo de modelos con descarga 1-clic, plantillas y Visor/Mini-Editor (`office-target`). |
| **Inferencia Local** | **`llama.cpp` (`llama-server`, prioridad #1)** + **Ollama (fallback)** | `bin/llama-server` + `models/*.gguf` | Ejecución 100% local priorizando `llama-server` con flags de baja latencia y *Structured Outputs* (`json_schema`), y fallback automático a Ollama. |

### Reglas de Frontera entre Lenguajes
1. **Cero C++ nuevo:** el código legado C++ (`native/`, `launcher.cpp`) fue reemplazado por `rust/kofu-core` y archivado en `.ignore/legacy_cpp/`.
2. **Excel e ingesta documental 100% Rust:** `rust/kofu-core/src/excel_engine.rs` (`rust_xlsxwriter` + `calamine`) y `rust/kofu-core/src/file_ingest.rs` (`calamine` + `zip` + `quick-xml` + `lopdf`) operan sin depender de Python.
3. **Python solo para lo crítico en distribución:** el servidor FastAPI legado fue archivado en `.ignore/legacy_python_fastapi/`; `backend/src/` contiene únicamente `office_worker.py`, `office_agent.py` y `paths.py` para `python-docx` y `python-pptx`.
4. **Frontend sin Node.js ni CDNs:** no introducir React/Vite/npm ni recursos externos en `web/`.

---

## 2. Mapa del Repositorio

```text
Proyecto_Kofu/
├── src-tauri/                  # App nativa Tauri v2 (main.rs, lib.rs, http_bridge.rs, tauri.conf.json, icons/)
├── rust/
│   ├── Cargo.toml              # Workspace Rust
│   └── kofu-core/              # Crate núcleo (rlib + cdylib + bin kofu-launcher)
│       ├── data/
│       │   ├── models_catalog.kbin         # Catálogo canónico unificado en binario KBIN (zlib + CRC32)
│       │   ├── kofu_rag_wiki_alpaca.kbin   # Base RAG binaria fusionada (Wikipedia ES + Alpaca ES + índice BM25)
│       │   └── style_guides.kbin           # Guías editoriales estructuradas por tipo de documento (APA7, corporativo, etc.)
│       ├── src/
│       │   ├── text.rs / ffi.rs        # Sanitización, strip_think_tags, extract_json + C-ABI
│       │   ├── binary_store.rs         # Contenedor binario compacto KBIN v1 (zlib + CRC32)
│       │   ├── paths.rs                # EXEC_DIR, DATA_DIR (fallback sistema), carga .env
│       │   ├── llama_server.rs         # Auto-arranque baja latencia y gestión de bin/llama-server
│       │   ├── llm_client.rs           # Cliente HTTP llama-server (prioridad #1) + Ollama (fallback) + embeddings opcionales
│       │   ├── model_downloader.rs     # Descarga 1-clic GGUF / Ollama pull con progreso
│       │   ├── rag_engine.rs           # Índice RAG híbrido BM25 + RRF (adjuntos de sesión + kofu_rag_wiki_alpaca.kbin)
│       │   ├── style_guides.rs         # Carga y detección automática de reglas editoriales desde style_guides.kbin
│       │   ├── doc_pipeline.rs         # Pipeline multi-etapa (Arquitecto JSON -> Redactor secuencial -> Markdown->Bloques)
│       │   ├── file_ingest.rs          # Ingesta documental nativa en Rust (PDF/OOXML/TXT/IMG)
│       │   ├── office_snapshot.rs      # OfficeSnapshot (docx/pptx/xlsx) + apply_target_patch
│       │   ├── excel_engine.rs         # write_xlsx / read_xlsx en Rust puro
│       │   ├── office_bridge.rs        # Sidecar/daemon JSONL --daemon + timeout + fallback one-shot
│       │   └── bin/kofu-launcher.rs    # Launcher nativo (inyecta PATH/LD_LIBRARY_PATH)
│       └── tests/                      # core_tests.rs, office_tests.rs, llm_tests.rs, ingest_tests.rs, rag_tests.rs, doc_pipeline_tests.rs
├── backend/src/                # Worker mínimo Python (office_worker.py, office_agent.py, paths.py)
├── web/                        # UI Vanilla + Visor/Mini-Editor + iconos SVG en web/assets/icons/
├── templates/                  # Plantillas .dotx (word/), .potx (powerpoint/), paquetes .zip y packages/templates_catalog.kbin
├── installer/kofu.iss          # Instalador gráfico offline Windows (Inno Setup 6)
├── office_worker.spec          # PyInstaller spec mínimo para sidecar kofu-office-worker
├── tests/                      # Suite pytest (test_office_worker.py, test_m3_frontend_contracts.py)
├── .github/workflows/          # ci.yml (push/PR main) y build.yml (tags v* -> 12 artefactos)
└── .ignore/                    # Código sin uso, legado C++/FastAPI y artefactos antiguos (ignorado por Git)
```

---

## 3. Reglas Canónicas (Seguridad, Calidad e Higiene)

### A. Seguridad (No Negociable)
- **CORS y CSRF locales:**
  - **Nunca** emitir `Access-Control-Allow-Origin: *` ni desactivar `LocalOriginCSRFMiddleware`.
  - Validar **cada** cabecera `Origin` y `Sec-Fetch-Site`.
  - Permitir orígenes locales (`http://localhost(:port)`, `http://127.0.0.1(:port)`) y de Tauri (`tauri://localhost`, `http://tauri.localhost`, `https://tauri.localhost`).
  - *Nota crítica WebKitGTK:* Tauri en Linux envía `Origin: tauri://localhost` junto con `Sec-Fetch-Site: cross-site` hacia `http://127.0.0.1:<puerto>`; los orígenes de Tauri y localhost verificados deben permitirse aun con ese header, bloqueando con **HTTP 403** cualquier petición mutante desde orígenes externos o `Origin: null` cross-site.
- **Contención de rutas (*Path Traversal*):**
  - Toda lectura/escritura/descarga de documentos, plantillas, subidas y assets de vista previa debe validarse con `resolve`/`canonicalize` dentro de `OUTPUT_DIR`, `ARCHIVOS_DIR`, `TEMPLATES_DIR` o `CACHE_DIR/preview_assets`, rechazando bytes nulos (`\x00`), `..`, `/` y `\` en nombres simples.
- **Validación de binarios e imágenes:**
  - Plantillas `.dotx`/`.potx` y ZIPs: máximo `1000` entradas y `50 MB` descomprimidos (protección contra *ZIP bombs* y cabeceras falseadas).
  - Imágenes embebidas o subidas al editor: solo `.png`, `.jpg`, `.jpeg`, `.webp` y máximo `15 MB`.

### B. Preservación de Plantillas y Snapshots
- Al inspeccionar (`.docx` / `.pptx`) con `office_worker.py`, conservar `template_path` (y en `save_snapshot` sobre un archivo existente sin `template_path`, leer sus bytes en `io.BytesIO` antes de reescribir) para no perder estilos, temas ni *slide masters* originales.
- En `office_agent.py`, usar `_find_style()` y `_add_heading_paragraph()` (nunca el fallback de `document.add_heading()` que genera párrafos duplicados en plantillas como `Proyecto.dotx`).
- Los parches puntuales (`apply_target_patch` / `/office/patch`) modifican únicamente el elemento con `target_id` sin alterar elementos hermanos.

### C. Paridad de Catálogo y Contratos Frontend
- Mantener sincronizados al 100% los modelos, pestañas y flujos entre `rust/kofu-core/data/models_catalog.kbin` y `BUILTIN_MODEL_CATALOG` en `web/app.js`.
- No modificar ni debilitar las aserciones de `tests/test_m3_frontend_contracts.py` ni `tests/test_office_worker.py` ni las pruebas de seguridad/motor en `rust/kofu-core/tests/` y `src-tauri/src/http_bridge.rs`.

### D. Identidad Visual Minimalista
- Prohibido usar `"K"` como logotipo o icono (el diseño canónico usa los planos geométricos doblados en blanco sobre fondo `#0B0C0E` con aristas/nodos `#00F5D4`).
- Cada sección/formato utiliza su propio icono distinto en `web/assets/icons/` (`assistant-mark.svg`, `hub-models.svg`, `hub-templates.svg`, `office-viewer.svg`, `doc-word.svg`, `doc-slides.svg`, `doc-excel.svg`, `chat-tech.svg`), sin reutilizar el logo principal ni el banner (`assets/banner.png`).

### E. Higiene de Repositorio (`.gitignore` y `.ignore/`)
- **Nunca** subir binarios compilados, salidas `debug` ni secretos: `debug/`, `target/`, `rust/target/`, `rust/target/debug/*`, `src-tauri/target/`, `dist/`, `build/`, `*.so`, `*.dll`, `*.dylib`, `*.exe`, `*.deb`, `*.dmg`, `*.rar`, `models/*.gguf`, `output/`, `archivos/`, `.kofu_cache/`, `.env`.
- Todo código obsoleto, legado o archivo temporal sin uso debe moverse a `.ignore/` en lugar de quedar disperso en el árbol activo.

---

## 4. Comandos Canónicos de Desarrollo y Verificación

```bash
# 1. Pruebas y compilación del núcleo Rust (+ kofu-launcher)
cargo test --manifest-path rust/kofu-core/Cargo.toml
cargo build --release --manifest-path rust/kofu-core/Cargo.toml

# 2. Pruebas y compilación de la app nativa Tauri v2 (requiere libwebkit2gtk-4.1-dev en Linux)
cargo test --manifest-path src-tauri/Cargo.toml
cargo build --release --manifest-path src-tauri/Cargo.toml

# 3. Compilación y suite Python mínima (worker .docx/.pptx + contratos UI)
./env/bin/python -m py_compile backend/src/office_worker.py backend/src/office_agent.py backend/src/paths.py
./env/bin/pytest -q
```

### Reglas de CI/CD
- **CI (`.github/workflows/ci.yml`):** se ejecuta en cada `push`/`PR` a `main` (`cargo test`, `cargo build --release` y `pytest -q`).
- **Release (`.github/workflows/build.yml`):** se dispara con tags `v*`; compila la app nativa **Tauri v2**, `kofu-launcher`, el sidecar mínimo `office_worker.spec`, descarga `llama-server` de `ggml-org/llama.cpp` y publica **12 artefactos** (6 `*-portable.rar` + 6 instaladores offline `.deb`, `-setup.exe`, `.dmg`) en **Linux x64**, **Windows x64** y **macOS ARM64** (CPU y GPU).
