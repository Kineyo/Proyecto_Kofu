# Kofu v1.5

<p align="center">
  <img src="assets/banner.png" alt="Banner Kofu" width="80%" style="border-radius: 12px; box-shadow: 0 8px 30px rgba(0,0,0,0.5);">
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-Core%20%26%20Excel-000000?style=for-the-badge&logo=rust&logoColor=white" alt="Rust">
  <img src="https://img.shields.io/badge/Tauri%20v2-Native%20Desktop-24C8DB?style=for-the-badge&logo=tauri&logoColor=white" alt="Tauri v2">
  <img src="https://img.shields.io/badge/Python-3.10%2B%20(Office%20Sidecar)-3776AB?style=for-the-badge&logo=python&logoColor=white" alt="Python">
  <img src="https://img.shields.io/badge/llama.cpp%20%2F%20Ollama-100%25%20Offline-000000?style=for-the-badge&logo=ollama&logoColor=white" alt="Ollama & llama.cpp">
  <img src="https://img.shields.io/badge/Office-DOCX%20%7C%20PPTX%20%7C%20XLSX-D83B01?style=for-the-badge&logo=microsoftoffice&logoColor=white" alt="OpenXML">
  <img src="https://img.shields.io/badge/License-AGPL%20v3-00f5d4?style=for-the-badge&logoColor=black" alt="AGPL v3 License">
  <img src="https://img.shields.io/badge/Platforms-Linux%20%7C%20Windows%20%7C%20macOS-7928CA?style=for-the-badge" alt="Platforms">
</p>

---

## ⚡ ¿Qué es Kofu?

**Kofu** es una aplicación de escritorio nativa (**Tauri v2 + Rust**) para crear, inspeccionar y editar documentos **Word (`.docx`)**, presentaciones **PowerPoint (`.pptx`)** y libros **Excel (`.xlsx`)** de manera **100% offline**, sin abrir el navegador ni requerir Microsoft Office o LibreOffice instalado.

Combina un **núcleo nativo en Rust** (`rust/kofu-core` + `kofu-launcher`), soporte integrado para **Ollama** y **`llama.cpp` (`llama-server`)** con modelos `.gguf`, generación nativa de **Excel en Rust puro** (`rust_xlsxwriter` + `calamine`) y un **sidecar mínimo de Python** (`kofu-office-worker`) reservado únicamente para `python-docx` y `python-pptx`.

> [!NOTE]
> Si eres colaborador o agente de desarrollo, consulta las reglas canónicas de arquitectura, seguridad y pruebas en [`AGENTS.md`](AGENTS.md).

---

## 📥 Descargas Oficiales (v1.6.0)

Descarga la última versión desde [**GitHub Releases**](https://github.com/Kineyo/Proyecto_Kofu/releases/latest) en formato **Instalador Offline (doble clic, sin internet)** o **Portable (`.rar`)**:

| Plataforma | Instalador Offline | Portable (`.rar`) | Notas |
| :--- | :--- | :--- | :--- |
| **Linux x64 (CPU)** | `kofu-linux-x64-cpu.deb` | `kofu-linux-x64-cpu-portable.rar` | El `.deb` instala en `/opt/kofu`, crea `/usr/local/bin/kofu` y el acceso directo `.desktop`. |
| **Linux x64 (GPU Vulkan)** | `kofu-linux-x64-gpu.deb` | `kofu-linux-x64-gpu-portable.rar` | Incluye `llama-server` con aceleración Vulkan. |
| **Windows x64 (CPU)** | `kofu-windows-x64-cpu-setup.exe` | `kofu-windows-x64-cpu-portable.rar` | Asistente gráfico (Inno Setup) con accesos directos y desinstalador. |
| **Windows x64 (GPU Vulkan)** | `kofu-windows-x64-gpu-setup.exe` | `kofu-windows-x64-gpu-portable.rar` | Asistente gráfico con `llama-server` Vulkan incluido. |
| **macOS ARM64 (CPU)** | `kofu-macos-arm64-cpu.dmg` | `kofu-macos-arm64-cpu-portable.rar` | Imagen `.dmg` con `Kofu.app` lista para arrastrar a `/Applications`. |
| **macOS ARM64 (GPU Metal)** | `kofu-macos-arm64-gpu.dmg` | `kofu-macos-arm64-gpu-portable.rar` | Compilación Apple Silicon con aceleración Metal. |

*(Para usar `llama.cpp` integrado sin instalar Ollama, coloca cualquier archivo `.gguf` en la carpeta `models/` junto a la aplicación o en `~/.local/share/kofu/models/` en instalaciones Linux `.deb`).*

---

## ✨ Funcionalidades Principales

- **🖥️ App Nativa Tauri v2 (Sin Navegador):** ventana de escritorio nativa con WebView del sistema, tema oscuro/claro, telemetría en vivo y streaming SSE.
- **📊 Excel (`.xlsx`) 100% en Rust:** generación y lectura en milisegundos con `rust_xlsxwriter` y `calamine` (múltiples hojas, estilos y fórmulas `=SUM(...)`, cero Python).
- **📄 Word (`.docx`) y PowerPoint (`.pptx`) con Imágenes y Plantillas:** soporte para `.dotx`/`.potx` personalizados, diseño 16:9 widescreen, tema `executive`, márgenes limpios e inserción segura de imágenes locales.
- **📝 Visor y Mini-Editor Integrado (`Ver / Editar`):** previsualiza y edita directamente dentro de Kofu tarjetas de diapositivas, bloques/tablas/imágenes de Word y celdas de Excel.
- **🎯 Edición Contextual por Elemento (`Agregar al contexto`):** selecciona una sola diapositiva, sección u hoja y pídele al modelo un cambio puntual mediante parches JSON (`/office/patch`) sin regenerar todo el archivo.
- **🔍 Ingesta Documental Offline (`Document-Offline`):** lee PDF, Word, PowerPoint, Excel, código, Markdown e imágenes locales con validación estricta de *Magic Numbers*.
- **🛡️ Seguridad Endurecida:** protección CSRF/CORS para orígenes locales y `tauri://`, contención estricta de rutas y límites contra *ZIP bombs*.

---

## 🌿 Ramas del Repositorio

| Rama | Descripción | Stack |
| :--- | :--- | :--- |
| **`main`** *(Actual v1.6)* | Edición principal nativa con Tauri v2, núcleo Rust `kofu-core`, Excel nativo, mini-editor y sidecar Python mínimo. | Rust + Tauri v2 + Python mínimo |
| **`LarIA-(Beta)`** | Variante experimental ultraligera enfocada en mínima huella y respuestas rápidas. | Python (FastAPI) |
| **`kofu-cpp`** | Prototipo nativo previo en C++20. | C++20 |
| **`plantillas`** | Catálogo oficial con paquetes de plantillas `.dotx` y `.potx`. | OpenXML |

---

## 🛠️ Desarrollo desde Código Fuente

### Requisitos
- **Rust** (`rustc` / `cargo` estable)
- **Python 3.10+** (entorno virtual `env/` con `requirements.txt` para el worker ofimático o modo servidor FastAPI)
- **Ollama** (local en `http://127.0.0.1:11434`) o binario `llama-server` en `bin/` + modelo `.gguf` en `models/`
- **Linux (solo para compilar Tauri):**
  ```bash
  sudo apt-get update && sudo apt-get install -y \
    libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf libssl-dev
  ```

### 1. Clonar e instalar dependencias Python
```bash
git clone https://github.com/Kineyo/Proyecto_Kofu.git
cd Proyecto_Kofu

python3 -m venv env
source env/bin/activate   # En Windows: .\env\Scripts\activate
pip install -r requirements.txt
```

### 2. Ejecutar como App Nativa Tauri v2 (Recomendado)
```bash
cargo run --manifest-path src-tauri/Cargo.toml
```

### 3. Ejecutar en Modo Servidor Web / FastAPI (Opcional)
```bash
./env/bin/python main.py --browser
# Interfaz disponible en http://127.0.0.1:8000
```

### 4. Ejecutar Pruebas
```bash
# Pruebas unitarias y de integración en Rust (core, Excel, sidecar)
cargo test --manifest-path rust/kofu-core/Cargo.toml

# Pruebas de backend, seguridad, contratos UI y worker ofimático
./env/bin/pytest -q
```

---

## 🧩 Ingesta Documental Offline (`Document-Offline`)

Kofu integra un motor de extracción y lectura local de documentos con validación de *Magic Numbers*:
- **Documentos:** PDF (`.pdf`), Word (`.docx`), PowerPoint (`.pptx`), Excel (`.xlsx`, `.xls`).
- **Texto y Datos:** Markdown (`.md`), Texto Plano (`.txt`), CSV (`.csv`), JSON (`.json`), XML (`.xml`), HTML (`.html`), código fuente.
- **Imágenes:** PNG, JPG, JPEG, WEBP (tanto en ingesta como embebidas dentro de documentos y presentaciones).

---

## 🗺️ Roadmap de Versiones

- **v0.3 – v1.1:** Generación inicial CLI, integración con Ollama, FastAPI/Uvicorn y soporte multiplataforma.
- **v1.2 – v1.4:** Estabilización de archivos y plantillas OpenXML.
- **v1.5 (Actual):**
  - Migración de la aplicación de escritorio a **Tauri v2** (ventana nativa sin navegador) y núcleo **Rust (`kofu-core` + `kofu-launcher`)** reemplazando por completo a C++.
  - Soporte nativo de **Excel (`.xlsx`)** en Rust puro (`rust_xlsxwriter` + `calamine`).
  - **Sidecar Python mínimo** (`kofu-office-worker` `--daemon`) exclusivo para `.docx`/`.pptx` con inserción de imágenes y preservación de plantillas `.dotx`/`.potx`.
  - **Visor / Mini-Editor** integrado y edición contextual puntual (`Agregar al contexto` → `/office/patch`).
  - Empaquetado portable (`.rar`) e **instaladores offline** (`.deb` con `.desktop`, Windows `-setup.exe`, macOS `.dmg`) con `llama-server` incluido.
  - Identidad visual minimalista renovada y licencia **GNU AGPL v3.0**.

---

## 🛡️ Licencia y Términos de Uso

Kofu es un proyecto de código abierto publicado bajo los términos de la **GNU Affero General Public License v3.0 (AGPL-3.0)**.

- **Uso y Estudio:** Eres libre de descargar, utilizar, inspeccionar y modificar el código para tus proyectos personales, educativos o comerciales.
- **Copyleft y Forks Abiertos:** Cualquier modificación redistribuida o desplegada en red debe mantenerse bajo la misma licencia **AGPL-3.0** y ofrecer acceso al código fuente completo.
- **Modelos de IA:** Los pesos de modelos externos o propios en Hugging Face conservan sus respectivas licencias.
- **Sin Garantías:** El software se proporciona "tal cual" (*AS IS*), sin garantías de ningún tipo.

Para más información, consulta el archivo [`LICENSE`](LICENSE).
