/**
 * Kofu AI v1.5 // Frontend Controller
 * Interfaz vanilla HTML/CSS/JS con soporte completo para:
 * - Chat en streaming SSE vía POST /chat/stream (con fallback a /chat) y Ollama Direct API
 * - Generación ofimática nativa Word (.docx) y PowerPoint (.pptx) con SSE + fallback JSON
 * - Ingesta documental real vía POST /files/upload
 * - Hub de Plantillas y Catálogo Expandido de Modelos, Razonamiento y Flujos del Hub
 * - Parser Markdown seguro por bloques con renderizado rAF, toasts y modales accesibles
 */

let API_BASE = (() => {
  const origin = window.location.origin || "";
  const isTauri =
    typeof window.__TAURI__ !== "undefined" ||
    typeof window.__TAURI_INTERNALS__ !== "undefined" ||
    origin.startsWith("tauri:") ||
    origin === "http://tauri.localhost" ||
    origin === "https://tauri.localhost" ||
    !origin ||
    origin === "null";
  return isTauri ? "http://127.0.0.1:8000" : origin;
})();
const STORAGE_KEY = "kofu_local_workspace_v1";
const MAX_UPLOAD_BYTES = 50 * 1024 * 1024; // 50 MB
const MAX_TEXT_READ_BYTES = 2 * 1024 * 1024; // 2 MB
const VALID_ENGINES = new Set(["kofu", "ollama"]);

const DEFAULT_PARAMS = {
  engine: "kofu",
  model: "hf.co/shebxyd/gemma-3-270m-muda-rag-gguf",
  endpoint: "http://127.0.0.1:11434",
  systemPrompt:
    "Eres Kofu AI, un redactor académico y asistente ofimático profesional. Generas contenidos exhaustivos, estructurados y con excelente sintaxis en español.",
  mode: "local",
  apiKey: "",
  temperature: 0.7,
  topP: 0.9,
  topK: 40,
  repeatPenalty: 1.1,
  numCtx: 8192
};

/* ==========================================================================
   CATÁLOGO INTEGRADO DE FALLBACK (Sincronizado con GET /models/catalog)
   ========================================================================== */
const BUILTIN_MODEL_CATALOG = [
  {
    id: "hf.co/shebxyd/gemma-3-270m-muda-rag-gguf",
    name: "shebxyd/gemma-3-270m-muda-rag-gguf",
    family: "shebxyd Edge",
    tab: "shebxyd",
    badge: "⭐ RECOMENDADO · CEREBRO KOFU",
    size_label: "GGUF · Q8_0 (300 MB)",
    context_window: 8192,
    recommended_for: ["word", "ppt", "excel", "chat"],
    command: "ollama run hf.co/shebxyd/gemma-3-270m-muda-rag-gguf:Q8_0",
    url: "https://huggingface.co/shebxyd/gemma-3-270m-muda-rag-gguf",
    gguf_repo: "shebxyd/gemma-3-270m-muda-rag-gguf",
    gguf_quant: "Q8_0",
    description: "Modelo ultra ligero Gemma 3 270M entrenado para RAG mudo en español/inglés con extracción directa sin muletillas y abstención NO_DATA, cuantizado en Q8_0 de máxima calidad.",
    selectable: true,
    featured: true
  },
  {
    id: "hf.co/shebxyd/Qwen3.5-4B-Base-Muda-RAG-Docs-GGUF",
    name: "shebxyd/Qwen3.5-4B-Base-Muda-RAG-Docs-GGUF",
    family: "shebxyd Edge",
    tab: "shebxyd",
    badge: "CEREBRO DOCUMENTAL 4B",
    size_label: "GGUF · Q4_K_M (2.55 GB)",
    context_window: 8192,
    recommended_for: ["word", "ppt", "excel", "chat"],
    command: "ollama run hf.co/shebxyd/Qwen3.5-4B-Base-Muda-RAG-Docs-GGUF:Q4_K_M",
    url: "https://huggingface.co/shebxyd/Qwen3.5-4B-Base-Muda-RAG-Docs-GGUF",
    gguf_repo: "shebxyd/Qwen3.5-4B-Base-Muda-RAG-Docs-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Cerebro documental silencioso (MOTOR_DOCUMENTAL_MUDO_RAG_V1) entrenado para RAG con tool-calling, JSON-first y formato APA 7 nativo para Word, PowerPoint y Excel.",
    selectable: true,
    featured: true
  },
  {
    id: "hf.co/shebxyd/kofu-gemma4-edge",
    name: "shebxyd/kofu-gemma4-edge",
    family: "shebxyd Edge",
    tab: "shebxyd",
    badge: "⭐ KOFU GEMMA 4 EDGE",
    size_label: "GGUF · Edge",
    context_window: 32768,
    recommended_for: ["chat", "code", "word"],
    command: "ollama run hf.co/shebxyd/kofu-gemma4-edge",
    url: "https://huggingface.co/shebxyd/kofu-gemma4-edge",
    gguf_repo: "shebxyd/kofu-gemma4-edge",
    gguf_quant: "Q4_K_M",
    description: "Modelo basado en google/gemma-4-E4B-it cuantizado en GGUF para ejecución local en Kofu, programación, lógica y ciberseguridad (ES/EN).",
    selectable: true,
    featured: true
  },
  {
    id: "hf.co/shebxyd/kofu-v2-edge",
    name: "shebxyd/kofu-v2-edge",
    family: "shebxyd Edge",
    tab: "shebxyd",
    badge: "KOFU V2 EDGE",
    size_label: "Gemma 2 · 2B",
    context_window: 8192,
    recommended_for: ["chat", "word"],
    command: "ollama run hf.co/shebxyd/kofu-v2-edge",
    url: "https://huggingface.co/shebxyd/kofu-v2-edge",
    gguf_repo: "shebxyd/kofu-v2-edge",
    gguf_quant: "Q4_K_M",
    description: "Basado en google/gemma-2-2b-it en formatos GGUF y Transformers, optimizado para asistentes conversacionales on-device en español e inglés.",
    selectable: true,
    featured: false
  },
  {
    id: "hf.co/shebxyd/kofu-2b-edge",
    name: "shebxyd/kofu-2b-edge",
    family: "shebxyd Edge",
    tab: "shebxyd",
    badge: "KOFU 2B EDGE",
    size_label: "Gemma · 2B",
    context_window: 8192,
    recommended_for: ["chat"],
    command: "ollama run hf.co/shebxyd/kofu-2b-edge",
    url: "https://huggingface.co/shebxyd/kofu-2b-edge",
    gguf_repo: "shebxyd/kofu-2b-edge",
    gguf_quant: "Q4_K_M",
    description: "Basado en google/gemma-2b-it (GGUF / SafeTensors / LiteRT) para ejecución local ligera en dispositivos con baja memoria RAM.",
    selectable: true,
    featured: false
  },
  {
    id: "hf.co/shebxyd/aura-1b-edge",
    name: "shebxyd/aura-1b-edge",
    family: "shebxyd Edge",
    tab: "shebxyd",
    badge: "AURA 1B EDGE",
    size_label: "Gemma 3 · 1B Q4_K_M",
    context_window: 32768,
    recommended_for: ["chat", "code"],
    command: "ollama run hf.co/shebxyd/aura-1b-edge",
    url: "https://huggingface.co/shebxyd/aura-1b-edge",
    gguf_repo: "shebxyd/aura-1b-edge",
    gguf_quant: "Q4_K_M",
    description: "Basado en google/gemma-3-1b-it con LoRA en español (educación, matemáticas, programación y conversación offline).",
    selectable: true,
    featured: false
  },
  {
    id: "hf.co/shebxyd/Kaze-4.7B-A530M-MIT",
    name: "shebxyd/Kaze-4.7B-A530M-MIT",
    family: "shebxyd Edge",
    tab: "shebxyd",
    badge: "KAZE MOE · MIT",
    size_label: "Qwen2 MoE · MIT",
    context_window: 32768,
    recommended_for: ["chat", "code", "word"],
    command: "ollama run hf.co/shebxyd/Kaze-4.7B-A530M-MIT",
    url: "https://huggingface.co/shebxyd/Kaze-4.7B-A530M-MIT",
    gguf_repo: "shebxyd/Kaze-4.7B-A530M-MIT",
    gguf_quant: "Q4_K_M",
    description: "Modelo Sparse MoE (4.7B totales / 530M activos) con licencia MIT, formato GGUF y SafeTensors optimizado para edge-ai.",
    selectable: true,
    featured: false
  },
  {
    id: "hf.co/shebxyd/Kaze-Phi4-MoE-MIT",
    name: "shebxyd/Kaze-Phi4-MoE-MIT",
    family: "shebxyd Edge",
    tab: "shebxyd",
    badge: "KAZE PHI-4 MOE · MIT",
    size_label: "Phi-4 MoE · MIT",
    context_window: 16384,
    recommended_for: ["chat", "code", "powerpoint"],
    command: "ollama run hf.co/shebxyd/Kaze-Phi4-MoE-MIT",
    url: "https://huggingface.co/shebxyd/Kaze-Phi4-MoE-MIT",
    gguf_repo: "shebxyd/Kaze-Phi4-MoE-MIT",
    gguf_quant: "Q4_K_M",
    description: "Modelo MoE basado en microsoft/Phi-4-mini-instruct con sparse-upcycling, UFS streaming y licencia MIT en formato GGUF.",
    selectable: true,
    featured: false
  },
  {
    id: "hf.co/shebxyd/Qwen3.5-2B-Pentest-Local-GGUF",
    name: "shebxyd/Qwen3.5-2B-Pentest-Local-GGUF",
    family: "shebxyd Edge",
    tab: "shebxyd",
    badge: "PENTEST LOCAL GGUF",
    size_label: "Qwen 3.5 · 2B GGUF",
    context_window: 32768,
    recommended_for: ["code", "chat"],
    command: "ollama run hf.co/shebxyd/Qwen3.5-2B-Pentest-Local-GGUF",
    url: "https://huggingface.co/shebxyd/Qwen3.5-2B-Pentest-Local-GGUF",
    gguf_repo: "shebxyd/Qwen3.5-2B-Pentest-Local-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Variante local cuantizada en GGUF orientada a pruebas de seguridad defensiva y análisis técnico offline.",
    selectable: true,
    featured: false
  },
  {
    id: "qwen2.5:7b",
    name: "Qwen 2.5 (7B Instruct)",
    family: "Qwen 2.5",
    tab: "ollama",
    badge: "⭐ RECOMENDADO PRINCIPAL",
    size_label: "~4.7 GB · 7B",
    context_window: 32768,
    recommended_for: ["word", "powerpoint", "chat"],
    command: "ollama run qwen2.5:7b",
    url: "https://ollama.com/library/qwen2.5:7b",
    gguf_repo: "bartowski/Qwen2.5-7B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "El punto ideal entre velocidad y calidad. Excelente redacción académica, formal y empresarial en español.",
    selectable: true,
    featured: true
  },
  {
    id: "qwen2.5:3b",
    name: "Qwen 2.5 (3B Instruct)",
    family: "Qwen 2.5",
    tab: "ollama",
    badge: "⚡ RÁPIDO CPU / LAPTOP",
    size_label: "~2.0 GB · 3B",
    context_window: 32768,
    recommended_for: ["chat", "word", "powerpoint"],
    command: "ollama run qwen2.5:3b",
    url: "https://ollama.com/library/qwen2.5:3b",
    gguf_repo: "bartowski/Qwen2.5-3B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Equilibrado para laptops y equipos con menor VRAM manteniendo buena estructura Markdown y OpenXML.",
    selectable: true,
    featured: false
  },
  {
    id: "qwen2.5:latest",
    name: "Qwen 2.5 (Latest)",
    family: "Qwen 2.5",
    tab: "ollama",
    badge: "ESTÁNDAR",
    size_label: "~4.7 GB · 7B",
    context_window: 32768,
    recommended_for: ["chat", "word", "powerpoint"],
    command: "ollama run qwen2.5:latest",
    url: "https://ollama.com/library/qwen2.5",
    gguf_repo: "bartowski/Qwen2.5-7B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Etiqueta por defecto de la serie Qwen 2.5 Instruct en Ollama para uso general y ofimático.",
    selectable: true,
    featured: false
  },
  {
    id: "qwen2.5:14b",
    name: "Qwen 2.5 (14B Instruct)",
    family: "Qwen 2.5",
    tab: "ollama",
    badge: "💎 ALTA FIDELIDAD",
    size_label: "~9.0 GB · 14B",
    context_window: 32768,
    recommended_for: ["word", "powerpoint", "chat"],
    command: "ollama run qwen2.5:14b",
    url: "https://ollama.com/library/qwen2.5:14b",
    gguf_repo: "bartowski/Qwen2.5-14B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Máxima profundidad de redacción, análisis exhaustivo y razonamiento de alto nivel para GPUs de 12GB+ VRAM.",
    selectable: true,
    featured: false
  },
  {
    id: "qwen2.5:32b",
    name: "Qwen 2.5 (32B Instruct)",
    family: "Qwen 2.5",
    tab: "ollama",
    badge: "🚀 NIVEL ENTERPRISE",
    size_label: "~20 GB · 32B",
    context_window: 32768,
    recommended_for: ["word", "powerpoint", "chat", "code"],
    command: "ollama run qwen2.5:32b",
    url: "https://ollama.com/library/qwen2.5:32b",
    gguf_repo: "bartowski/Qwen2.5-32B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Rendimiento parejo a modelos comerciales cerrados. Pensado para workstations o servidores con alta VRAM.",
    selectable: true,
    featured: false
  },
  {
    id: "qwen2.5-coder:7b",
    name: "Qwen 2.5 Coder (7B)",
    family: "Qwen 2.5",
    tab: "ollama",
    badge: "💻 CÓDIGO Y ESTRUCTURA",
    size_label: "~4.7 GB · 7B",
    context_window: 32768,
    recommended_for: ["code", "word"],
    command: "ollama run qwen2.5-coder:7b",
    url: "https://ollama.com/library/qwen2.5-coder:7b",
    gguf_repo: "bartowski/Qwen2.5-Coder-7B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Especializado en generación técnica, estructuración JSON/OpenXML, tablas complejas y análisis de código.",
    selectable: true,
    featured: false
  },
  {
    id: "qwen2.5-coder:14b",
    name: "Qwen 2.5 Coder (14B)",
    family: "Qwen 2.5",
    tab: "ollama",
    badge: "💻 CODER AVANZADO",
    size_label: "~9.0 GB · 14B",
    context_window: 32768,
    recommended_for: ["code", "word"],
    command: "ollama run qwen2.5-coder:14b",
    url: "https://ollama.com/library/qwen2.5-coder:14b",
    gguf_repo: "bartowski/Qwen2.5-Coder-14B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Arquitectura, auditoría técnica y generación de software compleja con gran precisión sintáctica.",
    selectable: true,
    featured: false
  },
  {
    id: "qwen2.5-coder:3b",
    name: "Qwen 2.5 Coder (3B)",
    family: "Qwen 2.5",
    tab: "ollama",
    badge: "⚡ CODER COMPACTO",
    size_label: "~1.9 GB · 3B",
    context_window: 32768,
    recommended_for: ["code", "chat"],
    command: "ollama run qwen2.5-coder:3b",
    url: "https://ollama.com/library/qwen2.5-coder:3b",
    gguf_repo: "bartowski/Qwen2.5-Coder-3B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Asistente de código rápido de bajo consumo ideal para edición ágil y scripts locales.",
    selectable: true,
    featured: false
  },
  {
    id: "qwen2.5-coder:1.5b",
    name: "Qwen 2.5 Coder (1.5B)",
    family: "Qwen 2.5",
    tab: "ollama",
    badge: "⚡ CODER LIGERO",
    size_label: "~1.0 GB · 1.5B",
    context_window: 32768,
    recommended_for: ["code"],
    command: "ollama run qwen2.5-coder:1.5b",
    url: "https://ollama.com/library/qwen2.5-coder:1.5b",
    gguf_repo: "bartowski/Qwen2.5-Coder-1.5B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Variante ultraligera de programación para equipos modestos o respuestas instantáneas.",
    selectable: true,
    featured: false
  },
  {
    id: "qwen2.5:1.5b",
    name: "Qwen 2.5 (1.5B)",
    family: "Qwen 2.5",
    tab: "ollama",
    badge: "⚡ ULTRA LIGERO",
    size_label: "~1.0 GB · 1.5B",
    context_window: 32768,
    recommended_for: ["chat"],
    command: "ollama run qwen2.5:1.5b",
    url: "https://ollama.com/library/qwen2.5:1.5b",
    gguf_repo: "bartowski/Qwen2.5-1.5B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Diseñado para ejecución rápida en CPU o equipos con memoria restringida.",
    selectable: true,
    featured: false
  },
  {
    id: "qwen2.5:0.5b",
    name: "Qwen 2.5 (0.5B)",
    family: "Qwen 2.5",
    tab: "ollama",
    badge: "🪶 MÍNIMO RECURSOS",
    size_label: "~400 MB · 0.5B",
    context_window: 32768,
    recommended_for: ["chat"],
    command: "ollama run qwen2.5:0.5b",
    url: "https://ollama.com/library/qwen2.5:0.5b",
    gguf_repo: "bartowski/Qwen2.5-0.5B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Huella mínima para pruebas rápidas y hardware muy limitado.",
    selectable: true,
    featured: false
  },
  {
    id: "qwen3:8b",
    name: "Qwen 3 (8B)",
    family: "Qwen 3",
    tab: "reasoning",
    badge: "⭐ NUEVA GENERACIÓN",
    size_label: "~5.2 GB · 8B",
    context_window: 40960,
    recommended_for: ["word", "powerpoint", "chat", "code"],
    command: "ollama run qwen3:8b",
    url: "https://ollama.com/library/qwen3:8b",
    gguf_repo: "unsloth/Qwen3-8B-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Generación Qwen 3 con salto notable en razonamiento, seguimiento de instrucciones y redacción en español.",
    selectable: true,
    featured: true
  },
  {
    id: "gemma3:4b",
    name: "Gemma 3 (4B)",
    family: "Gemma 3",
    tab: "reasoning",
    badge: "GOOGLE GEMMA 3",
    size_label: "~3.3 GB · 4B",
    context_window: 131072,
    recommended_for: ["word", "powerpoint", "chat"],
    command: "ollama run gemma3:4b",
    url: "https://ollama.com/library/gemma3:4b",
    gguf_repo: "bartowski/google_gemma-3-4b-it-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Modelo compacto de Google con ventana extendida de 128K tokens y gran fluidez multilingüe.",
    selectable: true,
    featured: false
  },
  {
    id: "gemma3:12b",
    name: "Gemma 3 (12B)",
    family: "Gemma 3",
    tab: "reasoning",
    badge: "GEMMA 3 PRO",
    size_label: "~8.1 GB · 12B",
    context_window: 131072,
    recommended_for: ["word", "powerpoint", "chat"],
    command: "ollama run gemma3:12b",
    url: "https://ollama.com/library/gemma3:12b",
    gguf_repo: "bartowski/google_gemma-3-12b-it-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Excelente estructuración editorial y síntesis de documentos extensos gracias a su contexto de 128K.",
    selectable: true,
    featured: false
  },
  {
    id: "llama3.2:latest",
    name: "Llama 3.2 (Latest)",
    family: "Llama",
    tab: "ollama",
    badge: "META LLAMA",
    size_label: "~2.0 GB · 3B",
    context_window: 131072,
    recommended_for: ["chat", "word"],
    command: "ollama run llama3.2:latest",
    url: "https://ollama.com/library/llama3.2",
    gguf_repo: "bartowski/Llama-3.2-3B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Modelo compacto oficial de Meta optimizado para diálogo ágil y resúmenes locales.",
    selectable: true,
    featured: false
  },
  {
    id: "llama3.2:3b",
    name: "Llama 3.2 (3B)",
    family: "Llama",
    tab: "ollama",
    badge: "LLAMA COMPACTO",
    size_label: "~2.0 GB · 3B",
    context_window: 131072,
    recommended_for: ["chat", "word"],
    command: "ollama run llama3.2:3b",
    url: "https://ollama.com/library/llama3.2:3b",
    gguf_repo: "bartowski/Llama-3.2-3B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Versión explícita de 3B parámetros de Meta Llama 3.2 para equipos portátiles.",
    selectable: true,
    featured: false
  },
  {
    id: "llama3.1:8b",
    name: "Llama 3.1 (8B)",
    family: "Llama",
    tab: "ollama",
    badge: "LLAMA 8B",
    size_label: "~4.9 GB · 8B",
    context_window: 131072,
    recommended_for: ["word", "powerpoint", "chat"],
    command: "ollama run llama3.1:8b",
    url: "https://ollama.com/library/llama3.1:8b",
    gguf_repo: "bartowski/Meta-Llama-3.1-8B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Modelo versátil de Meta de 8B con soporte extendido de contexto para redacción y análisis.",
    selectable: true,
    featured: false
  },
  {
    id: "mistral:latest",
    name: "Mistral 7B (Latest)",
    family: "Mistral",
    tab: "ollama",
    badge: "MISTRAL AI",
    size_label: "~4.1 GB · 7B",
    context_window: 32768,
    recommended_for: ["chat", "word"],
    command: "ollama run mistral:latest",
    url: "https://ollama.com/library/mistral",
    gguf_repo: "bartowski/Mistral-7B-Instruct-v0.3-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Clásico modelo europeo de 7B equilibrado para conversación y redacción concisa.",
    selectable: true,
    featured: false
  },
  {
    id: "mistral-nemo:latest",
    name: "Mistral NeMo (12B)",
    family: "Mistral",
    tab: "ollama",
    badge: "MULTILINGÜE 128K",
    size_label: "~7.1 GB · 12B",
    context_window: 131072,
    recommended_for: ["word", "powerpoint", "chat"],
    command: "ollama run mistral-nemo:latest",
    url: "https://ollama.com/library/mistral-nemo",
    gguf_repo: "bartowski/Mistral-Nemo-Instruct-2407-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Modelo de 12B desarrollado por Mistral AI y NVIDIA con sólido desempeño en español y contexto largo.",
    selectable: true,
    featured: false
  },
  {
    id: "qwen3.5:4b",
    name: "Qwen 3.5 (4B)",
    family: "Qwen 3.5",
    tab: "reasoning",
    badge: "⭐ QWEN 3.5 COMPACTO",
    size_label: "~3.4 GB · 4B",
    context_window: 131072,
    recommended_for: ["chat", "word", "powerpoint", "code"],
    command: "ollama run qwen3.5:4b",
    url: "https://ollama.com/library/qwen3.5:4b",
    gguf_repo: "unsloth/Qwen3.5-4B-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Modelo Qwen 3.5 compacto de alta densidad cognitiva, ideal para razonamiento fluido y baja latencia.",
    selectable: true,
    featured: true
  },
  {
    id: "qwen3:4b",
    name: "Qwen 3 (4B)",
    family: "Qwen 3",
    tab: "reasoning",
    badge: "QWEN 3 COMPACTO",
    size_label: "~2.6 GB · 4B",
    context_window: 40960,
    recommended_for: ["chat", "word", "code"],
    command: "ollama run qwen3:4b",
    url: "https://ollama.com/library/qwen3:4b",
    gguf_repo: "unsloth/Qwen3-4B-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Equilibrio excepcional entre tamaño de descarga, velocidad de respuesta y razonamiento estructurado.",
    selectable: true,
    featured: false
  },
  {
    id: "qwen3:1.7b",
    name: "Qwen 3 (1.7B)",
    family: "Qwen 3",
    tab: "reasoning",
    badge: "⚡ ULTRA RÁPIDO",
    size_label: "~1.4 GB · 1.7B",
    context_window: 40960,
    recommended_for: ["chat"],
    command: "ollama run qwen3:1.7b",
    url: "https://ollama.com/library/qwen3:1.7b",
    gguf_repo: "unsloth/Qwen3-1.7B-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Modelo sub-2B de la serie Qwen 3 para respuestas inmediatas en laptops o CPU.",
    selectable: true,
    featured: false
  },
  {
    id: "deepseek-r1:7b",
    name: "DeepSeek-R1 (7B)",
    family: "DeepSeek-R1",
    tab: "reasoning",
    badge: "🧠 CHAIN-OF-THOUGHT",
    size_label: "~4.7 GB · 7B",
    context_window: 32768,
    recommended_for: ["chat", "code", "word"],
    command: "ollama run deepseek-r1:7b",
    url: "https://ollama.com/library/deepseek-r1:7b",
    gguf_repo: "bartowski/DeepSeek-R1-Distill-Qwen-7B-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Razonamiento paso a paso destilado sobre Qwen para análisis lógico, matemáticas y arquitectura.",
    selectable: true,
    featured: false
  },
  {
    id: "deepseek-r1:8b",
    name: "DeepSeek-R1 (8B)",
    family: "DeepSeek-R1",
    tab: "reasoning",
    badge: "🧠 COT LLaMA-8B",
    size_label: "~4.9 GB · 8B",
    context_window: 32768,
    recommended_for: ["chat", "code", "word"],
    command: "ollama run deepseek-r1:8b",
    url: "https://ollama.com/library/deepseek-r1:8b",
    gguf_repo: "bartowski/DeepSeek-R1-Distill-Llama-8B-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Variante DeepSeek-R1 de 8B parámetros enfocada en deducción analítica y resolución de problemas.",
    selectable: true,
    featured: false
  },
  {
    id: "phi4-mini:latest",
    name: "Phi-4 Mini (3.8B)",
    family: "Phi-4",
    tab: "reasoning",
    badge: "MICROSOFT PHI-4",
    size_label: "~2.5 GB · 3.8B",
    context_window: 131072,
    recommended_for: ["chat", "code", "word"],
    command: "ollama run phi4-mini:latest",
    url: "https://ollama.com/library/phi4-mini",
    gguf_repo: "bartowski/microsoft_Phi-4-mini-instruct-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Modelo compacto de Microsoft con sólida lógica matemática, código y seguimiento estricto de esquemas JSON.",
    selectable: true,
    featured: false
  },
  {
    id: "hf.co/LiquidAI/LFM3-1.7B-GGUF:Q4_K_M",
    name: "LiquidAI LFM3 (1.7B GGUF)",
    family: "LiquidAI",
    tab: "reasoning",
    badge: "⚡ EDGE ULTRA-RÁPIDO",
    size_label: "~1.1 GB · 1.7B Q4_K_M",
    context_window: 32768,
    recommended_for: ["chat"],
    command: "ollama run hf.co/LiquidAI/LFM3-1.7B-GGUF:Q4_K_M",
    url: "https://huggingface.co/LiquidAI/LFM3-1.7B-GGUF",
    gguf_repo: "LiquidAI/LFM3-1.7B-GGUF",
    gguf_quant: "Q4_K_M",
    description: "Modelo Liquid Foundation Model 3 de 1.7B cuantizado en Q4_K_M para latencia mínima y ejecución local instantánea.",
    selectable: true,
    featured: true
  }
];

const BUILTIN_HUB_RESOURCES = [
  {
    id: "hf-shebxyd-profile",
    name: "Perfil y Librerías de shebxyd",
    family: "shebxyd Edge",
    tab: "shebxyd",
    badge: "PERFIL EN HUGGING FACE",
    size_label: "Hugging Face Hub",
    command: "",
    url: "https://huggingface.co/shebxyd",
    link_label: "Abrir huggingface.co/shebxyd ↗",
    description: "Perfil completo en Hugging Face con modelos Edge, tarjetas de modelo, cuantizaciones GGUF y actualizaciones.",
    selectable: false,
    featured: true,
    primary: true
  },
  {
    id: "hf-shebxyd-muda-rag-synthetic-es",
    name: "Dataset RAG: shebxyd/muda-rag-synthetic-es",
    family: "shebxyd Edge",
    tab: "shebxyd",
    badge: "DATASET RAG · 2,500 EJEMPLOS",
    size_label: "JSONL · 3.03 MB",
    command: "",
    url: "https://huggingface.co/datasets/shebxyd/muda-rag-synthetic-es",
    link_label: "Abrir dataset en Hugging Face ↗",
    description: "Dataset sintético en español para RAG mudo (direct, distractor, json_extract, abstain) integrado en el motor RAG nativo de Kofu.",
    selectable: false,
    featured: true,
    primary: false
  },
  {
    id: "hf-qwen25-7b",
    name: "Qwen2.5-7B-Instruct",
    family: "Qwen 2.5",
    tab: "huggingface",
    badge: "OFICIAL SAFETENSORS",
    size_label: "Hugging Face",
    command: "",
    url: "https://huggingface.co/Qwen/Qwen2.5-7B-Instruct",
    link_label: "Abrir en Hugging Face ↗",
    description: "Pesos oficiales en formato SafeTensors / PyTorch / Transformers. Ideal para vLLM, TGI, SGLang o pipelines en Python.",
    selectable: false,
    featured: false,
    primary: true
  },
  {
    id: "hf-qwen3-collection",
    name: "Colección Oficial Qwen 3",
    family: "Qwen 3",
    tab: "huggingface",
    badge: "COLECCIÓN QWEN 3",
    size_label: "0.6B a 235B",
    command: "",
    url: "https://huggingface.co/collections/Qwen/qwen3-67dd247413f0e2e4f653967f",
    link_label: "Ver Colección Qwen 3 ↗",
    description: "Familia oficial Qwen 3 en Hugging Face con modelos híbridos de razonamiento y variantes optimizadas para español.",
    selectable: false,
    featured: true,
    primary: true
  },
  {
    id: "hf-shebxyd-muda-rag-synthetic-es",
    name: "Dataset RAG: shebxyd/muda-rag-synthetic-es",
    family: "shebxyd Edge",
    tab: "shebxyd",
    badge: "DATASET RAG · 2,500 EJEMPLOS",
    size_label: "JSONL · 3.03 MB",
    command: "",
    url: "https://huggingface.co/datasets/shebxyd/muda-rag-synthetic-es",
    link_label: "Abrir dataset en Hugging Face ↗",
    description: "Dataset sintético en español para RAG mudo (direct, distractor, json_extract, abstain) integrado en el motor RAG nativo de Kofu.",
    selectable: false,
    featured: true,
    primary: false
  },
  {
    id: "hf-gemma3-collection",
    name: "Colección Oficial Google Gemma 3",
    family: "Gemma 3",
    tab: "huggingface",
    badge: "GOOGLE GEMMA 3",
    size_label: "1B a 27B",
    command: "",
    url: "https://huggingface.co/collections/google/gemma-3-release-67c6c6f89c4f76621268bb6d",
    link_label: "Ver Gemma 3 en HF ↗",
    description: "Modelos multilingües Gemma 3 con ventana de contexto de 128k tokens para análisis documental extenso.",
    selectable: false,
    featured: false,
    primary: false
  },
  {
    id: "hf-deepseek-r1",
    name: "DeepSeek-R1 Distill Series",
    family: "DeepSeek-R1",
    tab: "huggingface",
    badge: "REASONING OPEN-WEIGHT",
    size_label: "1.5B a 70B",
    command: "",
    url: "https://huggingface.co/deepseek-ai/DeepSeek-R1",
    link_label: "Ver DeepSeek-R1 en HF ↗",
    description: "Pesos oficiales destilados de DeepSeek-R1 orientados a razonamiento lógico, código y síntesis analítica.",
    selectable: false,
    featured: false,
    primary: false
  },
  {
    id: "hf-phi4-mini",
    name: "Microsoft Phi-4-mini-instruct",
    family: "Phi-4",
    tab: "huggingface",
    badge: "MICROSOFT PHI-4",
    size_label: "3.8B SafeTensors",
    command: "",
    url: "https://huggingface.co/microsoft/Phi-4-mini-instruct",
    link_label: "Ver Phi-4 Mini en HF ↗",
    description: "Pesos oficiales de Phi-4 Mini con soporte multilingüe, razonamiento lógico y baja huella de memoria.",
    selectable: false,
    featured: false,
    primary: false
  },
  {
    id: "hf-qwen25-collection",
    name: "Colección Oficial Qwen 2.5",
    family: "Qwen 2.5",
    tab: "huggingface",
    badge: "COLECCIÓN COMPLETA",
    size_label: "0.5B a 72B",
    command: "",
    url: "https://huggingface.co/collections/Qwen/qwen25-66e2f12258ff0ad1c9119c81",
    link_label: "Ver Colección Completa ↗",
    description: "Colección completa oficial en Hugging Face: modelos base, instruct, matemáticos y especializados en código.",
    selectable: false,
    featured: false,
    primary: true
  },
  {
    id: "gguf-bartowski-qwen25-7b",
    name: "bartowski / Qwen2.5-7B-Instruct-GGUF",
    family: "Qwen 2.5",
    tab: "finetuning",
    badge: "GGUF // CUANTIZADO",
    size_label: "Q4_K_M, Q5_K_M, Q8_0",
    command: "",
    url: "https://huggingface.co/bartowski/Qwen2.5-7B-Instruct-GGUF",
    gguf_repo: "bartowski/Qwen2.5-7B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    link_label: "Descargar GGUF en HF ↗",
    description: "Las cuantizaciones GGUF más estables del ecosistema. Listas para llama.cpp, Ollama (Modelfile) y LM Studio.",
    selectable: false,
    featured: true,
    primary: false
  },
  {
    id: "gguf-unsloth-qwen3",
    name: "unsloth / Qwen3-8B-GGUF",
    family: "Qwen 3",
    tab: "finetuning",
    badge: "UNSLOTH // DYNAMIC GGUF",
    size_label: "Q4_K_M / Dynamic 2.0",
    command: "",
    url: "https://huggingface.co/unsloth/Qwen3-8B-GGUF",
    gguf_repo: "unsloth/Qwen3-8B-GGUF",
    gguf_quant: "Q4_K_M",
    link_label: "Descargar Unsloth Qwen3 ↗",
    description: "Cuantizaciones dinámicas de Unsloth para inferencia veloz y preservación de precisión en razonamiento.",
    selectable: false,
    featured: true,
    primary: false
  },
  {
    id: "gguf-liquid-lfm3",
    name: "LiquidAI / LFM3-1.7B-GGUF",
    family: "LiquidAI",
    tab: "finetuning",
    badge: "EDGE // Q4_K_M",
    size_label: "1.7B GGUF",
    command: "ollama run hf.co/LiquidAI/LFM3-1.7B-GGUF:Q4_K_M",
    url: "https://huggingface.co/LiquidAI/LFM3-1.7B-GGUF",
    gguf_repo: "LiquidAI/LFM3-1.7B-GGUF",
    gguf_quant: "Q4_K_M",
    link_label: "Ver LiquidAI GGUF ↗",
    description: "Cuantización oficial GGUF de Liquid Foundation Model 3 ejecutable directamente desde Ollama.",
    selectable: false,
    featured: false,
    primary: false
  },
  {
    id: "gguf-bartowski-coder",
    name: "bartowski / Qwen2.5-Coder-7B-GGUF",
    family: "Qwen 2.5",
    tab: "finetuning",
    badge: "GGUF CODER",
    size_label: "Q4_K_M a Q8_0",
    command: "",
    url: "https://huggingface.co/bartowski/Qwen2.5-Coder-7B-Instruct-GGUF",
    gguf_repo: "bartowski/Qwen2.5-Coder-7B-Instruct-GGUF",
    gguf_quant: "Q4_K_M",
    link_label: "Descargar Coder GGUF ↗",
    description: "Versión cuantizada en formato GGUF del modelo especializado de programación y análisis técnico.",
    selectable: false,
    featured: false,
    primary: false
  },
  {
    id: "gguf-tobias-uncensored",
    name: "TobiasLogic / qwen-2.5-coder-Uncensored",
    family: "Qwen 2.5",
    tab: "finetuning",
    badge: "FINE-TUNING COMUNITARIO",
    size_label: "Fine-Tuned GGUF",
    command: "ollama run hf.co/TobiasLogic/qwen-2.5-coder-Uncensored:Q4_K_M",
    url: "https://huggingface.co/TobiasLogic/qwen-2.5-coder-Uncensored",
    gguf_repo: "TobiasLogic/qwen-2.5-coder-Uncensored",
    gguf_quant: "Q4_K_M",
    link_label: "Ver en Hugging Face ↗",
    description: "Adaptación afinada orientada a tareas técnicas avanzadas y análisis de sistemas.",
    selectable: false,
    featured: false,
    primary: false
  }
];

const BUILTIN_HUB_WORKFLOWS = [
  {
    id: "wf-tech-arch",
    title: "Informe Técnico de Arquitectura (.docx)",
    badge: "ARQUITECTURA • WORD",
    doc_type: "word",
    format: "word",
    model: "qwen2.5:7b",
    recommended_model: "qwen2.5:7b",
    template: "Tech_Documento_Arquitectura_Sistema.dotx",
    description: "Genera un documento de arquitectura de software con contexto, decisiones de diseño (ADR), diagramas textuales y plan de despliegue.",
    prompt: "Elabora un Documento de Arquitectura de Sistema detallado que incluya resumen ejecutivo, arquitectura lógica y física, decisiones técnicas (ADR), seguridad, observabilidad y estrategia de despliegue.",
    topic: "Arquitectura de Sistema Distribuido Escalable y Observabilidad"
  },
  {
    id: "wf-pitch-exec",
    title: "Propuesta Comercial Ejecutiva (.pptx)",
    badge: "VENTAS • POWERPOINT",
    doc_type: "powerpoint",
    format: "powerpoint",
    model: "qwen3:8b",
    recommended_model: "qwen3:8b",
    template: "Marketing_Pitch_Comercial_Ventas.potx",
    description: "Estructura una presentación ejecutiva de alto impacto con diagnóstico, propuesta de valor, ROI proyectado y plan de implementación.",
    prompt: "Crea una presentación ejecutiva de propuesta comercial con 7 diapositivas: portada, problemática del cliente, solución propuesta, arquitectura de valor, casos de éxito, retorno de inversión y próximos pasos.",
    topic: "Propuesta Comercial y Estrategia de Transformación Digital B2B"
  },
  {
    id: "wf-code-audit",
    title: "Auditoría de Código y Seguridad",
    badge: "CÓDIGO • CHAT",
    doc_type: "",
    format: "chat",
    model: "qwen2.5-coder:7b",
    recommended_model: "qwen2.5-coder:7b",
    template: "",
    description: "Revisa módulos de código o archivos adjuntos buscando vulnerabilidades, cuellos de botella de latencia y mejoras de mantenibilidad.",
    prompt: "Realiza una auditoría técnica exhaustiva del código o sistema descrito: identifica riesgos de seguridad, cuellos de botella de rendimiento, errores de manejo de estado y propón parches concretos.",
    topic: "Realiza una auditoría técnica exhaustiva del código o sistema descrito: identifica riesgos de seguridad, cuellos de botella de rendimiento, errores de manejo de estado y propón parches concretos."
  },
  {
    id: "wf-apa7-synthesis",
    title: "Síntesis Académica APA 7 (.docx)",
    badge: "ACADÉMICO • WORD",
    doc_type: "word",
    format: "word",
    model: "qwen3.5:4b",
    recommended_model: "qwen3.5:4b",
    template: "APA7_Ensayo_Academico.dotx",
    description: "Redacta un ensayo académico riguroso con estructura APA 7ma edición, tesis central, desarrollo argumentativo y referencias.",
    prompt: "Redacta un ensayo académico con normas APA 7ma edición sobre el impacto de los modelos de lenguaje locales (Edge AI) en la privacidad institucional y la productividad documental.",
    topic: "Impacto de los Modelos de Lenguaje Locales (Edge AI) en la Privacidad y Productividad Documental"
  },
  {
    id: "wf-business-plan",
    title: "Plan de Negocios & Análisis FODA (.docx)",
    badge: "NEGOCIOS • WORD",
    doc_type: "word",
    format: "word",
    model: "deepseek-r1:7b",
    recommended_model: "deepseek-r1:7b",
    template: "Corporativo_Plan_Negocios.dotx",
    description: "Construye un plan corporativo completo con análisis FODA, modelo operativo, métricas financieras y hoja de ruta trimestral.",
    prompt: "Elabora un Plan Integral de Negocios corporativo con análisis FODA, propuesta de valor, segmentación de mercado, estructura operativa, KPIs clave y proyección financiera a 12 meses.",
    topic: "Plan Integral de Negocios Corporativo y Análisis FODA"
  },
  {
    id: "wf-startup-deck",
    title: "Pitch Deck Startup Tecnológica (.pptx)",
    badge: "STARTUP • POWERPOINT",
    doc_type: "powerpoint",
    format: "powerpoint",
    model: "gemma3:4b",
    recommended_model: "gemma3:4b",
    template: "Tech_Pitch_Deck_Startup.potx",
    description: "Diseña un deck de inversión para startup tecnológica con tracción, tamaño de mercado, diferenciación y ronda de crecimiento.",
    prompt: "Genera un Pitch Deck de 8 diapositivas para una startup de automatización documental privada: problema, solución, demostración de producto, mercado TAM/SAM/SOM, tracción, ventaja competitiva, equipo y solicitud de inversión.",
    topic: "Pitch Deck de Startup de Automatización Documental Privada"
  }
];

const state = {
  theme: "dark",
  params: { ...DEFAULT_PARAMS },
  conversations: [],
  activeChatId: null,
  attachments: [],
  isGenerating: false,
  abortController: null,
  allTemplates: { word: [], powerpoint: [] },
  cachedPacks: null,
  availableModels: [],
  catalog: {
    models: [...BUILTIN_MODEL_CATALOG],
    hub_resources: [...BUILTIN_HUB_RESOURCES],
    workflows: [...BUILTIN_HUB_WORKFLOWS]
  },
  hubSearchQuery: "",
  lastFocusedElement: null,
  confirmCallback: null,
  lastQuotaWarningAt: 0,
  lastDropdownSignature: "",
  lastHubSignature: "",
  activeDownloads: {},
  viewer: {
    filePath: "",
    snapshot: null,
    activeSheetIndex: 0,
    pendingImageTarget: null,
    isLoading: false,
    isSaving: false
  }
};

const dom = {};

document.addEventListener("DOMContentLoaded", async () => {
  cacheDomElements();
  loadStateFromStorage();
  applyTheme(state.theme, false);
  syncInspectorInputs();
  setInspectorCollapsed(dom.inspectorPanel ? dom.inspectorPanel.classList.contains("collapsed") : true);
  bindEvents();
  renderModelsHub();
  populateModelDropdown(state.availableModels, false);
  updateSendButtonState();

  if (state.conversations.length === 0) {
    createNewConversation();
  } else {
    if (!getActiveConversation()) {
      state.activeChatId = state.conversations[0].id;
    }
    renderChatList();
    renderActiveConversation();
  }

  let tauriPortReady = true;
  const tauriInvoke = getTauriInvoke();
  if (tauriInvoke) {
    try {
      const boundPort = await tauriInvoke("get_api_port");
      if (typeof boundPort === "number" && boundPort > 0 && boundPort <= 65535) {
        API_BASE = `http://127.0.0.1:${boundPort}`;
      } else {
        tauriPortReady = false;
        API_BASE = "";
        if (dom.statusDot) dom.statusDot.className = "status-dot offline";
        if (dom.statusText) dom.statusText.textContent = "Error de puerto del puente local";
        showToast("El servidor local Kofu no reportó un puerto válido (puerto 0).", "error");
      }
    } catch (err) {
      tauriPortReady = false;
      API_BASE = "";
      if (dom.statusDot) dom.statusDot.className = "status-dot offline";
      if (dom.statusText) dom.statusText.textContent = "Error al conectar con el puente Tauri";
      showToast(`No se pudo inicializar el puerto local de Kofu: ${err?.message || err}`, "error");
    }
  }

  if (!tauriPortReady) return;

  await Promise.all([
    checkLocalEngineHealth(true, false),
    fetchModelsCatalog(),
    loadTemplates()
  ]);
});

function cacheDomElements() {
  dom.sidebar = document.getElementById("sidebar");
  dom.sidebarBackdrop = document.getElementById("sidebar-backdrop");
  dom.btnToggleSidebar = document.getElementById("btn-toggle-sidebar");
  dom.btnMobileMenu = document.getElementById("btn-mobile-menu");
  dom.btnNewChat = document.getElementById("btn-new-chat");
  dom.searchChats = document.getElementById("search-chats");
  dom.chatList = document.getElementById("chat-list");
  dom.statusDot = document.getElementById("engine-status-dot");
  dom.statusText = document.getElementById("engine-status-text");
  dom.btnRefreshModels = document.getElementById("btn-refresh-models");
  dom.btnThemeToggle = document.getElementById("btn-theme-toggle");
  dom.btnTopThemeToggle = document.getElementById("btn-top-theme-toggle");
  dom.btnExportAll = document.getElementById("btn-export-all");
  dom.btnImportJson = document.getElementById("btn-import-json");
  dom.fileImportJson = document.getElementById("file-import-json");
  dom.btnShutdown = document.getElementById("btn-shutdown");

  dom.engineSelect = document.getElementById("engine-select");
  dom.modelSelect = document.getElementById("model-select");
  dom.btnModelsHub = document.getElementById("btn-models-hub");
  dom.btnTemplatesHub = document.getElementById("btn-templates-hub");
  dom.btnOfficeViewer = document.getElementById("btn-office-viewer");
  dom.metricTps = document.getElementById("metric-tps");
  dom.metricTokens = document.getElementById("metric-tokens");
  dom.btnExportMd = document.getElementById("btn-export-md");
  dom.btnClearChat = document.getElementById("btn-clear-chat");
  dom.btnToggleInspector = document.getElementById("btn-toggle-inspector");

  dom.chatViewport = document.getElementById("chat-viewport");
  dom.welcomeScreen = document.getElementById("welcome-screen");
  dom.messagesList = document.getElementById("messages-list");

  dom.docTypeSelect = document.getElementById("doc-type-select");
  dom.templateWrapper = document.getElementById("template-wrapper");
  dom.templateSelect = document.getElementById("template-select");

  dom.attachmentBar = document.getElementById("attachment-bar");
  dom.btnAttach = document.getElementById("btn-attach");
  dom.fileInput = document.getElementById("file-input");
  dom.promptInput = document.getElementById("prompt-input");
  dom.charCounter = document.getElementById("char-counter");
  dom.composerModeHint = document.getElementById("composer-mode-hint");
  dom.btnStop = document.getElementById("btn-stop");
  dom.btnSend = document.getElementById("btn-send");

  dom.inspectorPanel = document.getElementById("inspector-panel");
  dom.btnCloseInspector = document.getElementById("btn-close-inspector");
  dom.modeSelect = document.getElementById("mode-select");
  dom.apiKeyGroup = document.getElementById("api-key-group");
  dom.inputApiKey = document.getElementById("input-api-key");
  dom.inputEndpoint = document.getElementById("input-endpoint");
  dom.inputSystemPrompt = document.getElementById("input-system-prompt");
  dom.paramTemp = document.getElementById("param-temp");
  dom.valTemp = document.getElementById("val-temp");
  dom.paramTopP = document.getElementById("param-top-p");
  dom.valTopP = document.getElementById("val-top-p");
  dom.paramTopK = document.getElementById("param-top-k");
  dom.valTopK = document.getElementById("val-top-k");
  dom.paramPenalty = document.getElementById("param-penalty");
  dom.valPenalty = document.getElementById("val-penalty");
  dom.paramCtx = document.getElementById("param-ctx");
  dom.valCtx = document.getElementById("val-ctx");
  dom.btnResetParams = document.getElementById("btn-reset-params");
  dom.btnSaveParams = document.getElementById("btn-save-params");

  dom.templatesModalBackdrop = document.getElementById("templatesModalBackdrop");
  dom.closeTemplatesModal = document.getElementById("closeTemplatesModal");
  dom.templatesGrid = document.getElementById("templatesGrid");
  dom.packsCountBadge = document.getElementById("packsCountBadge");

  dom.modelsModalBackdrop = document.getElementById("modelsModalBackdrop");
  dom.modelsModal = document.getElementById("modelsModal");
  dom.closeModelsModal = document.getElementById("closeModelsModal");
  dom.modelsHubSearch = document.getElementById("models-hub-search");
  dom.modelsCountBadge = document.getElementById("modelsCountBadge");
  dom.gridShebxyd = document.getElementById("grid-shebxyd");
  dom.gridOllama = document.getElementById("grid-ollama");
  dom.gridSpecialized = document.getElementById("grid-specialized");
  dom.gridWorkflows = document.getElementById("grid-workflows");
  dom.gridHuggingface = document.getElementById("grid-huggingface");
  dom.gridFinetuning = document.getElementById("grid-finetuning");

  dom.confirmModalBackdrop = document.getElementById("confirmModalBackdrop");
  dom.confirmModalTitle = document.getElementById("confirmModalTitle");
  dom.confirmModalMessage = document.getElementById("confirmModalMessage");
  dom.closeConfirmModal = document.getElementById("closeConfirmModal");
  dom.confirmModalCancel = document.getElementById("confirmModalCancel");
  dom.confirmModalOk = document.getElementById("confirmModalOk");

  dom.officeViewerBackdrop = document.getElementById("officeViewerBackdrop");
  dom.officeViewerModal = document.getElementById("officeViewerModal");
  dom.officeViewerTitle = document.getElementById("officeViewerTitle");
  dom.officeViewerFormatBadge = document.getElementById("officeViewerFormatBadge");
  dom.officeViewerStatus = document.getElementById("officeViewerStatus");
  dom.officeViewerPathInput = document.getElementById("officeViewerPathInput");
  dom.btnViewerLoad = document.getElementById("btn-viewer-load");
  dom.btnViewerSave = document.getElementById("btn-viewer-save");
  dom.closeOfficeViewerModal = document.getElementById("closeOfficeViewerModal");
  dom.officeViewerBody = document.getElementById("officeViewerBody");
  dom.officeViewerImageInput = document.getElementById("officeViewerImageInput");

  dom.toastContainer = document.getElementById("toast-container");
}

function loadStateFromStorage() {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return;
    const parsed = JSON.parse(raw);
    let migrated = false;

    if (parsed.theme === "light" || parsed.theme === "dark") {
      state.theme = parsed.theme;
    }
    if (parsed.params && typeof parsed.params === "object") {
      state.params = { ...DEFAULT_PARAMS, ...parsed.params };
      if (!VALID_ENGINES.has(state.params.engine)) {
        state.params.engine = "kofu";
        migrated = true;
      }
    }
    if (Array.isArray(parsed.conversations)) {
      state.conversations = parsed.conversations.filter(isValidConversation);
    }
    if (typeof parsed.activeChatId === "string") {
      state.activeChatId = parsed.activeChatId;
    }

    if (migrated) {
      saveStateToStorage();
    }
  } catch (err) {
    console.warn("Error leyendo almacenamiento local:", err);
  }
}

function saveStateToStorage() {
  try {
    const payload = {
      theme: state.theme,
      params: state.params,
      conversations: state.conversations,
      activeChatId: state.activeChatId
    };
    localStorage.setItem(STORAGE_KEY, JSON.stringify(payload));
  } catch (err) {
    console.warn("No se pudo guardar en localStorage:", err);
    const isQuotaError =
      err &&
      (err.name === "QuotaExceededError" ||
        err.name === "NS_ERROR_DOM_QUOTA_REACHED" ||
        err.code === 22 ||
        err.code === 1014 ||
        /quota/i.test(err.message || ""));
    const now = Date.now();
    if (now - state.lastQuotaWarningAt > 30000) {
      state.lastQuotaWarningAt = now;
      showToast(
        isQuotaError
          ? "Almacenamiento local lleno (cuota excedida). Exporta y limpia sesiones antiguas."
          : "No se pudo guardar el estado en el almacenamiento local.",
        "warning"
      );
    }
  }
}

const SUN_ICON_PATH =
  "M12 7a5 5 0 1 0 0 10 5 5 0 0 0 0-10zm0-5h2v3h-2V2zm0 17h2v3h-2v-3zM2 11h3v2H2v-2zm17 0h3v2h-3v-2zM4.22 5.64l1.41-1.41 2.12 2.12-1.41 1.41-2.12-2.12zm12.02 12.02l1.41-1.41 2.12 2.12-1.41 1.41-2.12-2.12zm1.41-12.02l2.12-2.12 1.41 1.41-2.12 2.12-1.41-1.41zM5.64 17.66l2.12-2.12 1.41 1.41-2.12 2.12-1.41-1.41z";
const MOON_ICON_PATH =
  "M12 3a9 9 0 1 0 9 9c0-.46-.04-.92-.1-1.36a5.389 5.389 0 0 1-4.4 2.26 5.403 5.403 0 0 1-3.14-9.8c-.44-.06-.9-.1-1.36-.1z";

function applyTheme(theme, persist = true) {
  state.theme = theme;
  document.documentElement.setAttribute("data-theme", theme);
  const isDark = theme === "dark";
  const nextLabel = isDark ? "Claro" : "Oscuro";
  const iconPath = isDark ? SUN_ICON_PATH : MOON_ICON_PATH;

  [dom.btnThemeToggle, dom.btnTopThemeToggle].forEach((btn) => {
    if (!btn) return;
    btn.setAttribute("aria-pressed", String(isDark));
    btn.title = isDark ? "Cambiar a modo claro" : "Cambiar a modo oscuro";
    const pathEl = btn.querySelector("path");
    if (pathEl) pathEl.setAttribute("d", iconPath);
    const labelEl = btn.querySelector(".theme-toggle-label, .hide-when-collapsed");
    if (labelEl) labelEl.textContent = nextLabel;
  });

  if (persist) {
    saveStateToStorage();
  }
}

function getOllamaEndpoint() {
  const raw = (state.params.endpoint || DEFAULT_PARAMS.endpoint).trim().replace(/\/+$/, "");
  if (!/^https?:\/\//i.test(raw)) {
    return `http://${raw}`;
  }
  return raw;
}

function syncInspectorInputs() {
  if (!VALID_ENGINES.has(state.params.engine)) {
    state.params.engine = "kofu";
    saveStateToStorage();
  }
  if (dom.engineSelect) dom.engineSelect.value = state.params.engine;
  if (dom.modelSelect) {
    ensureModelOptionExists(state.params.model);
    dom.modelSelect.value = state.params.model;
  }
  if (dom.modeSelect) {
    dom.modeSelect.value = state.params.mode || "local";
    dom.apiKeyGroup.classList.toggle("hidden", state.params.mode !== "online");
    dom.composerModeHint.textContent =
      state.params.mode === "online"
        ? "Modo Híbrido Cloud • Word & PPTX"
        : "100% Offline • Word & PPTX Nativo";
  }
  if (dom.inputApiKey) dom.inputApiKey.value = state.params.apiKey || "";
  if (dom.inputEndpoint) dom.inputEndpoint.value = state.params.endpoint || DEFAULT_PARAMS.endpoint;
  if (dom.inputSystemPrompt) dom.inputSystemPrompt.value = state.params.systemPrompt;
  if (dom.paramTemp) {
    dom.paramTemp.value = state.params.temperature;
    dom.valTemp.textContent = state.params.temperature;
  }
  if (dom.paramTopP) {
    dom.paramTopP.value = state.params.topP;
    dom.valTopP.textContent = state.params.topP;
  }
  if (dom.paramTopK) {
    dom.paramTopK.value = state.params.topK;
    dom.valTopK.textContent = state.params.topK;
  }
  if (dom.paramPenalty) {
    dom.paramPenalty.value = state.params.repeatPenalty;
    dom.valPenalty.textContent = state.params.repeatPenalty;
  }
  if (dom.paramCtx) {
    dom.paramCtx.value = state.params.numCtx;
    dom.valCtx.textContent = state.params.numCtx;
  }
}

function ensureModelOptionExists(modelName) {
  if (!modelName || !dom.modelSelect) return;
  const exists = Array.from(dom.modelSelect.options).some(
    (o) => o.value.toLowerCase() === modelName.toLowerCase()
  );
  if (!exists) {
    const opt = document.createElement("option");
    opt.value = modelName;
    opt.textContent = modelName;
    dom.modelSelect.appendChild(opt);
  } else {
    const match = Array.from(dom.modelSelect.options).find(
      (o) => o.value.toLowerCase() === modelName.toLowerCase()
    );
    if (match) state.params.model = match.value;
  }
}

function setInspectorCollapsed(collapsed) {
  if (!dom.inspectorPanel) return;
  const isCollapsed = Boolean(collapsed);
  dom.inspectorPanel.classList.toggle("collapsed", isCollapsed);
  dom.inspectorPanel.setAttribute("aria-hidden", String(isCollapsed));
  dom.inspectorPanel.inert = isCollapsed;
}

function toggleMobileSidebar(forceOpen) {
  const isOpen =
    typeof forceOpen === "boolean"
      ? forceOpen
      : !dom.sidebar.classList.contains("mobile-open");
  dom.sidebar.classList.toggle("mobile-open", isOpen);
  dom.sidebarBackdrop.classList.toggle("open", isOpen);
  if (dom.btnMobileMenu) {
    dom.btnMobileMenu.setAttribute("aria-expanded", String(isOpen));
  }
}

function bindEvents() {
  dom.btnToggleSidebar.addEventListener("click", () => {
    if (window.innerWidth <= 860) {
      toggleMobileSidebar(false);
    } else {
      dom.sidebar.classList.toggle("collapsed");
    }
  });

  if (dom.btnMobileMenu) {
    dom.btnMobileMenu.addEventListener("click", () => toggleMobileSidebar());
  }

  if (dom.sidebarBackdrop) {
    dom.sidebarBackdrop.addEventListener("click", () => toggleMobileSidebar(false));
  }

  dom.btnNewChat.addEventListener("click", () => {
    createNewConversation();
    if (window.innerWidth <= 860) toggleMobileSidebar(false);
  });

  dom.searchChats.addEventListener("input", (e) => {
    renderChatList(e.target.value.trim().toLowerCase());
  });

  const toggleTheme = () => {
    applyTheme(state.theme === "dark" ? "light" : "dark");
  };
  if (dom.btnThemeToggle) dom.btnThemeToggle.addEventListener("click", toggleTheme);
  if (dom.btnTopThemeToggle) dom.btnTopThemeToggle.addEventListener("click", toggleTheme);

  dom.btnToggleInspector.addEventListener("click", () => {
    const willCollapse = !dom.inspectorPanel.classList.contains("collapsed");
    setInspectorCollapsed(willCollapse);
  });

  dom.btnCloseInspector.addEventListener("click", () => {
    setInspectorCollapsed(true);
  });

  dom.modeSelect.addEventListener("change", (e) => {
    state.params.mode = e.target.value;
    dom.apiKeyGroup.classList.toggle("hidden", state.params.mode !== "online");
    dom.composerModeHint.textContent =
      state.params.mode === "online"
        ? "Modo Híbrido Cloud • Word & PPTX"
        : "100% Offline • Word & PPTX Nativo";
    saveStateToStorage();
  });

  dom.inputApiKey.addEventListener("input", (e) => {
    state.params.apiKey = e.target.value.trim();
    saveStateToStorage();
  });

  dom.engineSelect.addEventListener("change", (e) => {
    const nextEngine = VALID_ENGINES.has(e.target.value) ? e.target.value : "kofu";
    state.params.engine = nextEngine;
    dom.engineSelect.value = nextEngine;
    saveStateToStorage();
    checkLocalEngineHealth(true, false);
  });

  dom.modelSelect.addEventListener("change", (e) => {
    if (e.target.value === "__open_catalog__") {
      e.target.value = state.params.model || "";
      openModelsHub();
      return;
    }
    state.params.model = e.target.value;
    saveStateToStorage();
  });

  dom.btnRefreshModels.addEventListener("click", async () => {
    showToast("Sincronizando modelos locales...", "info");
    await Promise.all([
      checkLocalEngineHealth(true, true),
      fetchModelsCatalog()
    ]);
  });

  // Sliders
  dom.paramTemp.addEventListener("input", (e) => (dom.valTemp.textContent = e.target.value));
  dom.paramTopP.addEventListener("input", (e) => (dom.valTopP.textContent = e.target.value));
  dom.paramTopK.addEventListener("input", (e) => (dom.valTopK.textContent = e.target.value));
  dom.paramPenalty.addEventListener("input", (e) => (dom.valPenalty.textContent = e.target.value));
  dom.paramCtx.addEventListener("input", (e) => (dom.valCtx.textContent = e.target.value));

  dom.btnSaveParams.addEventListener("click", () => {
    state.params.endpoint = dom.inputEndpoint.value.trim() || DEFAULT_PARAMS.endpoint;
    state.params.systemPrompt = dom.inputSystemPrompt.value.trim();
    state.params.temperature = parseFloat(dom.paramTemp.value);
    state.params.topP = parseFloat(dom.paramTopP.value);
    state.params.topK = parseInt(dom.paramTopK.value, 10);
    state.params.repeatPenalty = parseFloat(dom.paramPenalty.value);
    state.params.numCtx = parseInt(dom.paramCtx.value, 10);
    saveStateToStorage();
    setInspectorCollapsed(true);
    showToast("Ajustes de inferencia guardados.", "success");
  });

  dom.btnResetParams.addEventListener("click", () => {
    state.params = { ...DEFAULT_PARAMS };
    syncInspectorInputs();
    saveStateToStorage();
    showToast("Parámetros restaurados a valores por defecto.", "info");
  });

  // Selector de formato ofimático
  dom.docTypeSelect.addEventListener("change", () => {
    const docType = dom.docTypeSelect.value;
    dom.templateWrapper.classList.toggle("hidden", !docType || docType === "excel");
    updateTemplateDropdown();
  });

  // Sugerencias de la pantalla de bienvenida
  document.querySelectorAll(".suggestion-card").forEach((card) => {
    card.addEventListener("click", () => {
      const promptText = card.getAttribute("data-prompt");
      const docType = card.getAttribute("data-type") || "";
      const template = card.getAttribute("data-template") || "";

      applyComposerPreset({ prompt: promptText, docType, template });
      handleSendMessage();
    });
  });

  // Textarea auto-ajustable y atajos
  dom.promptInput.addEventListener("input", () => {
    autoResizeTextarea();
    dom.charCounter.textContent = `${dom.promptInput.value.length} caracteres`;
    updateSendButtonState();
  });

  dom.promptInput.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      handleSendMessage();
    }
  });

  document.addEventListener("keydown", (e) => {
    if (e.key === "Tab") {
      const openBackdrop = document.querySelector(".templates-modal-backdrop.open");
      if (openBackdrop) {
        trapModalFocus(e, openBackdrop);
        return;
      }
    }
    if (e.key === "Escape") {
      if (dom.confirmModalBackdrop.classList.contains("open")) {
        closeConfirmModal();
        return;
      }
      if (dom.templatesModalBackdrop.classList.contains("open")) {
        closeTemplatesHub();
        return;
      }
      if (dom.modelsModalBackdrop.classList.contains("open")) {
        closeModelsHub();
        return;
      }
      if (dom.officeViewerBackdrop && dom.officeViewerBackdrop.classList.contains("open")) {
        closeOfficeViewer();
        return;
      }
      if (dom.sidebar.classList.contains("mobile-open")) {
        toggleMobileSidebar(false);
        return;
      }
      if (state.isGenerating) stopGeneration();
    }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "b") {
      e.preventDefault();
      if (window.innerWidth <= 860) {
        toggleMobileSidebar();
      } else {
        dom.sidebar.classList.toggle("collapsed");
      }
    }
  });

  dom.btnSend.addEventListener("click", () => handleSendMessage());
  dom.btnStop.addEventListener("click", () => stopGeneration());

  // Adjuntar archivos locales
  dom.btnAttach.addEventListener("click", () => dom.fileInput.click());
  dom.fileInput.addEventListener("change", handleFileSelection);

  // Exportar e importar
  dom.btnExportMd.addEventListener("click", exportCurrentChatMarkdown);
  dom.btnClearChat.addEventListener("click", () => {
    const chat = getActiveConversation();
    if (!chat || chat.messages.length === 0) return;
    showConfirmModal(
      "Limpiar sesión actual",
      "Se eliminarán todos los mensajes de esta conversación. Esta acción no se puede deshacer.",
      clearCurrentChat
    );
  });
  dom.btnExportAll.addEventListener("click", exportFullDatabaseJson);
  dom.btnImportJson.addEventListener("click", () => dom.fileImportJson.click());
  dom.fileImportJson.addEventListener("change", importDatabaseJson);

  // Apagar servidor
  dom.btnShutdown.addEventListener("click", () => {
    showConfirmModal(
      "Apagar servidor Kofu AI",
      "¿Detener el servidor local Kofu AI?",
      async () => {
        if (state.isGenerating) stopGeneration();
        try {
          await fetch(`${API_BASE}/system/shutdown`, {
            method: "POST",
            signal: withTimeoutSignal(8000)
          });
        } catch (_) {}
        document.body.innerHTML = `
          <div style="height:100dvh;display:flex;align-items:center;justify-content:center;background:#000000;color:#b8b8c2;font-family:sans-serif;text-align:center;">
            <div>
              <h1 style="color:#ffffff;margin-bottom:12px;">Kofu AI v1.5</h1>
              <p>El servidor local se ha detenido correctamente.</p>
              <p style="font-size:13px;margin-top:8px;color:#7c7c86;">Es posible cerrar esta ventana de forma segura.</p>
            </div>
          </div>
        `;
        setTimeout(() => window.close(), 1200);
      }
    );
  });

  // Hubs en Top Bar
  dom.btnTemplatesHub.addEventListener("click", openTemplatesHub);
  dom.closeTemplatesModal.addEventListener("click", closeTemplatesHub);
  dom.templatesModalBackdrop.addEventListener("click", (e) => {
    if (e.target === dom.templatesModalBackdrop) closeTemplatesHub();
  });

  dom.btnModelsHub.addEventListener("click", openModelsHub);
  dom.closeModelsModal.addEventListener("click", closeModelsHub);
  dom.modelsModalBackdrop.addEventListener("click", (e) => {
    if (e.target === dom.modelsModalBackdrop) closeModelsHub();
  });

  if (dom.modelsHubSearch) {
    dom.modelsHubSearch.addEventListener("input", (e) => {
      state.hubSearchQuery = (e.target.value || "").trim().toLowerCase();
      renderModelsHub();
    });
  }

  // Confirm modal
  dom.closeConfirmModal.addEventListener("click", closeConfirmModal);
  dom.confirmModalCancel.addEventListener("click", closeConfirmModal);
  dom.confirmModalBackdrop.addEventListener("click", (e) => {
    if (e.target === dom.confirmModalBackdrop) closeConfirmModal();
  });
  dom.confirmModalOk.addEventListener("click", () => {
    const cb = state.confirmCallback;
    closeConfirmModal();
    if (typeof cb === "function") cb();
  });

  // Tabs de Modelos con soporte de teclado
  const modelTabs = Array.from(document.querySelectorAll(".model-nav-tab"));
  modelTabs.forEach((btn, idx) => {
    btn.addEventListener("click", () => switchModelTab(btn.getAttribute("data-tab")));
    btn.addEventListener("keydown", (e) => {
      if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
        e.preventDefault();
        const nextIdx =
          e.key === "ArrowRight"
            ? (idx + 1) % modelTabs.length
            : (idx - 1 + modelTabs.length) % modelTabs.length;
        modelTabs[nextIdx].focus();
        switchModelTab(modelTabs[nextIdx].getAttribute("data-tab"));
      }
    });
  });

  // Delegación global para descargas nativas y enlaces externos en Tauri WebView
  document.addEventListener("click", async (e) => {
    const downloadAnchor = e.target.closest(".download-action-btn[href], .template-download-btn[href]");
    if (downloadAnchor) {
      const invoke = getTauriInvoke();
      if (!invoke) return;
      const rawHref = downloadAnchor.getAttribute("href") || "";
      if (!rawHref || rawHref === "#") return;
      e.preventDefault();
      const kind = downloadAnchor.classList.contains("template-download-btn") ? "package" : "output";
      let filename = "";
      try {
        const parsed = new URL(downloadAnchor.href, window.location.origin);
        const seg = parsed.pathname.split("/").filter(Boolean).pop() || "";
        filename = decodeURIComponent(seg);
      } catch (_) {
        const seg = rawHref.split("?")[0].split("/").filter(Boolean).pop() || "";
        filename = decodeURIComponent(seg);
      }
      if (!filename) {
        filename = (downloadAnchor.getAttribute("download") || "").trim();
      }
      if (!filename) {
        showToast("No se pudo determinar el nombre del archivo a guardar.", "error");
        return;
      }
      try {
        const savedPath = await invoke("save_file_as", { kind, filename });
        if (savedPath !== null && savedPath !== undefined && savedPath !== "") {
          showToast(`Archivo guardado en: ${savedPath}`, "success");
        }
      } catch (err) {
        showToast(`No se pudo guardar el archivo: ${err?.message || err}`, "error");
      }
      return;
    }

    const externalAnchor = e.target.closest('a[target="_blank"][href]');
    if (externalAnchor) {
      const invoke = getTauriInvoke();
      if (!invoke) return;
      try {
        const parsed = new URL(externalAnchor.href);
        const isHttp = parsed.protocol === "https:" || parsed.protocol === "http:";
        const isLocal = parsed.hostname === "localhost" || parsed.hostname === "127.0.0.1";
        if (isHttp && !isLocal) {
          e.preventDefault();
          await invoke("open_external_url", { url: externalAnchor.href });
        }
      } catch (err) {
        showToast(`No se pudo abrir el enlace externo: ${err?.message || err}`, "error");
      }
    }
  });

  // Delegación de eventos dentro de #modelsModal para tarjetas dinámicas
  initModelsModalDelegation();

  // Visor y Mini-Editor Office + botón "Ver / Editar" en mensajes
  initOfficeViewerEvents();
}

function applyComposerPreset({ prompt, docType = "", template = "", model = "" }) {
  if (dom.docTypeSelect) {
    dom.docTypeSelect.value = docType;
    dom.templateWrapper.classList.toggle("hidden", !docType || docType === "excel");
    updateTemplateDropdown();
  }

  if (template && dom.templateSelect) {
    const targetLower = template.toLowerCase();
    const keywords = targetLower.split(/\s+/).filter((w) => w.length > 2);
    let matched = false;
    Array.from(dom.templateSelect.options).forEach((opt) => {
      const val = opt.value.toLowerCase();
      if (!matched && val && (val === targetLower || val.includes(targetLower) || keywords.some((k) => val.includes(k)))) {
        opt.selected = true;
        matched = true;
      }
    });
    if (!matched) {
      const opt = document.createElement("option");
      opt.value = template;
      opt.textContent = template.replace(/\.[^.]+$/, "");
      opt.selected = true;
      dom.templateSelect.appendChild(opt);
    }
  }

  if (model) {
    state.params.model = model;
    ensureModelOptionExists(model);
    if (dom.modelSelect) dom.modelSelect.value = state.params.model;
    saveStateToStorage();
  }

  if (typeof prompt === "string" && dom.promptInput) {
    dom.promptInput.value = prompt;
    dom.charCounter.textContent = `${prompt.length} caracteres`;
    autoResizeTextarea();
    updateSendButtonState();
  }
}

function autoResizeTextarea() {
  dom.promptInput.style.height = "auto";
  dom.promptInput.style.height = `${Math.min(dom.promptInput.scrollHeight, 200)}px`;
}

function updateSendButtonState() {
  const hasText = dom.promptInput.value.trim().length > 0;
  const hasReadyAttachments = state.attachments.some((a) => !a.uploading);
  const isUploading = state.attachments.some((a) => a.uploading);
  dom.btnSend.disabled = state.isGenerating || isUploading || (!hasText && !hasReadyAttachments);
}

/* ==========================================================================
   GESTIÓN DE CONVERSACIONES
   ========================================================================== */
function getActiveConversation() {
  return state.conversations.find((c) => c.id === state.activeChatId) || null;
}

function createNewConversation() {
  if (state.isGenerating) stopGeneration();
  const newChat = {
    id: "chat_" + Date.now() + "_" + Math.random().toString(36).slice(2, 6),
    title: "Nueva sesión",
    createdAt: Date.now(),
    messages: []
  };
  state.conversations.unshift(newChat);
  state.activeChatId = newChat.id;
  saveStateToStorage();
  renderChatList();
  renderActiveConversation();
  dom.promptInput.focus();
}

function deleteConversation(id, event) {
  event.stopPropagation();
  if (state.isGenerating) stopGeneration();
  state.conversations = state.conversations.filter((c) => c.id !== id);
  if (state.activeChatId === id) {
    state.activeChatId = state.conversations[0]?.id || null;
  }
  if (!state.activeChatId) {
    createNewConversation();
    return;
  }
  saveStateToStorage();
  renderChatList(dom.searchChats.value.trim().toLowerCase());
  renderActiveConversation();
}

function renderChatList(filterText = "") {
  dom.chatList.innerHTML = "";
  const filtered = state.conversations.filter((c) =>
    (c.title || "Sesión").toLowerCase().includes(filterText)
  );

  if (filtered.length === 0) {
    const empty = document.createElement("div");
    empty.className = "chat-list-empty";
    empty.textContent = filterText ? "No se encontraron sesiones" : "Sin sesiones";
    dom.chatList.appendChild(empty);
    return;
  }

  filtered.forEach((chat) => {
    const item = document.createElement("div");
    item.className = `chat-item ${chat.id === state.activeChatId ? "active" : ""}`;
    item.setAttribute("role", "listitem");

    const selectBtn = document.createElement("button");
    selectBtn.type = "button";
    selectBtn.className = "chat-item-select";
    selectBtn.setAttribute("aria-current", chat.id === state.activeChatId ? "page" : "false");
    selectBtn.innerHTML = `<span class="chat-item-title">${escapeHtml(chat.title || "Nueva sesión")}</span>`;
    selectBtn.addEventListener("click", () => {
      if (state.isGenerating) stopGeneration();
      state.activeChatId = chat.id;
      saveStateToStorage();
      renderChatList(dom.searchChats.value.trim().toLowerCase());
      renderActiveConversation();
      if (window.innerWidth <= 860) toggleMobileSidebar(false);
    });

    const actions = document.createElement("div");
    actions.className = "chat-item-actions";

    const delBtn = document.createElement("button");
    delBtn.type = "button";
    delBtn.className = "chat-action-btn";
    delBtn.title = "Eliminar sesión";
    delBtn.setAttribute("aria-label", `Eliminar sesión ${chat.title || "Nueva sesión"}`);
    delBtn.textContent = "✕";
    delBtn.addEventListener("click", (ev) => deleteConversation(chat.id, ev));

    actions.appendChild(delBtn);
    item.appendChild(selectBtn);
    item.appendChild(actions);
    dom.chatList.appendChild(item);
  });
}

function renderActiveConversation() {
  const chat = getActiveConversation();
  dom.messagesList.innerHTML = "";

  if (!chat || chat.messages.length === 0) {
    dom.welcomeScreen.classList.remove("hidden");
    updateTokenMetrics(0);
    return;
  }

  dom.welcomeScreen.classList.add("hidden");
  let totalChars = 0;

  chat.messages.forEach((msg, index) => {
    totalChars += (msg.content || "").length;
    appendMessageToDom(msg.role, msg.content, index, false, msg.downloadInfo);
  });

  updateTokenMetrics(Math.ceil(totalChars / 4));
  scrollToBottom();
}

function buildDownloadCardHtml(downloadInfo) {
  if (!downloadInfo || !downloadInfo.filename) return "";
  const isWord = Boolean(downloadInfo.isWord);
  const isExcel =
    Boolean(downloadInfo.isExcel) ||
    downloadInfo.format === "xlsx" ||
    /\.xlsx$/i.test(downloadInfo.filename);
  const format = downloadInfo.format || (isWord ? "docx" : isExcel ? "xlsx" : "pptx");
  const safeUrl = isSafeUrl(downloadInfo.url) ? downloadInfo.url : null;
  const safeFilename = escapeHtml(downloadInfo.filename);
  const fileRef = downloadInfo.filePath || downloadInfo.filename;
  const subtitle = isWord
    ? "Documento Word (.docx)"
    : isExcel
    ? "Hoja de cálculo Excel (.xlsx)"
    : "Presentación PowerPoint (.pptx)";
  const iconSrc = isWord
    ? "assets/icons/doc-word.svg"
    : isExcel
    ? "assets/icons/doc-excel.svg"
    : "assets/icons/doc-slides.svg";
  const icon = `<img src="${iconSrc}" alt="${escapeHtml(format.toUpperCase())}" class="download-icon-img" width="28" height="28">`;

  const actionHtml = safeUrl
    ? `<a href="${escapeHtml(safeUrl)}" download="${safeFilename}" class="download-action-btn">Descargar</a>`
    : `<span class="download-action-btn expired" title="Enlace temporal expirado">Expirado</span>`;

  return `
    <div class="download-card">
      <div class="download-card-content">
        <div class="download-icon" aria-hidden="true">${icon}</div>
        <div class="download-meta">
          <span class="download-title">${safeFilename}</span>
          <span class="download-subtitle">${subtitle}</span>
        </div>
      </div>
      <div class="download-card-actions">
        <button type="button" class="viewer-open-btn" data-file-path="${escapeHtml(fileRef)}" data-format="${escapeHtml(format)}">Ver / Editar</button>
        ${actionHtml}
      </div>
    </div>
  `;
}

function appendMessageToDom(role, content, msgIndex, isStreaming = false, downloadInfo = null) {
  const row = document.createElement("div");
  row.className = `message-row ${role}`;

  if (role === "user") {
    const bubble = document.createElement("div");
    bubble.className = "user-bubble";
    bubble.textContent = content || "";
    row.appendChild(bubble);
  } else {
    const downloadCardHtml = buildDownloadCardHtml(downloadInfo);

    row.innerHTML = `
      <div class="assistant-wrapper">
        <div class="assistant-avatar ${isStreaming ? "assistant-Avatar-pulse" : ""}" aria-hidden="true"><img src="assets/icons/assistant-mark.svg" alt="" class="assistant-avatar-img" width="26" height="26"></div>
        <div class="assistant-content">
          <div class="markdown-body">${renderMarkdown(content)}</div>
          ${downloadCardHtml}
          <div class="message-toolbar">
            <button type="button" class="msg-tool-btn btn-copy-msg">Copiar texto</button>
          </div>
        </div>
      </div>
    `;
    const copyBtn = row.querySelector(".btn-copy-msg");
    copyBtn.addEventListener("click", async () => {
      const chat = getActiveConversation();
      const liveText = chat?.messages?.[msgIndex]?.content ?? content;
      try {
        await copyTextToClipboard(liveText);
        copyBtn.textContent = "¡Copiado!";
        setTimeout(() => (copyBtn.textContent = "Copiar texto"), 1400);
      } catch (_) {
        showToast("No se pudo copiar al portapapeles.", "error");
      }
    });
    bindCodeBlockCopyButtons(row);
  }

  dom.messagesList.appendChild(row);
  return row;
}

/* ==========================================================================
   ADJUNTOS LOCALES E INGESTA DOCUMENTAL (/files/upload)
   ========================================================================== */
async function handleFileSelection(e) {
  const files = Array.from(e.target.files || []);
  dom.fileInput.value = "";

  for (const file of files) {
    if (file.size > MAX_UPLOAD_BYTES) {
      showToast(`"${file.name}" excede el límite de 50 MB.`, "error");
      continue;
    }

    const isCodeOrPlain = /\.(py|js|ts|css|c|cpp|h|sh)$/i.test(file.name);
    if (isCodeOrPlain) {
      if (file.size > MAX_TEXT_READ_BYTES) {
        showToast(`"${file.name}" excede el límite de 2 MB para lectura local.`, "error");
        continue;
      }
      readLocalTextFile(file);
      continue;
    }

    // Subir e ingestar en backend vía POST /files/upload
    const attachmentEntry = {
      name: file.name,
      uploading: true,
      content: ""
    };
    state.attachments.push(attachmentEntry);
    renderAttachmentChips();
    updateSendButtonState();

    try {
      const formData = new FormData();
      formData.append("file", file);
      if (state.params.mode === "online" && state.params.apiKey) {
        formData.append("api_key", state.params.apiKey);
      }

      const resp = await fetch(`${API_BASE}/files/upload`, {
        method: "POST",
        body: formData,
        signal: withTimeoutSignal(120000)
      });

      if (!resp.ok) {
        const errBody = await resp.json().catch(() => ({}));
        throw new Error(errBody.detail || errBody.error || `Error HTTP ${resp.status}`);
      }

      const data = await resp.json();
      if (!state.attachments.includes(attachmentEntry)) {
        continue;
      }
      attachmentEntry.uploading = false;
      attachmentEntry.content = data.text_content || "";
      attachmentEntry.storedPath = data.stored_path || "";
      showToast(`Archivo "${file.name}" procesado.`, "success");
    } catch (err) {
      const idx = state.attachments.indexOf(attachmentEntry);
      if (idx !== -1) {
        state.attachments.splice(idx, 1);
        showToast(`No se pudo procesar "${file.name}": ${err.message}`, "error");
      }
    } finally {
      renderAttachmentChips();
      updateSendButtonState();
    }
  }
}

function readLocalTextFile(file) {
  const reader = new FileReader();
  reader.onload = (ev) => {
    state.attachments.push({
      name: file.name,
      uploading: false,
      content: String(ev.target.result || "")
    });
    renderAttachmentChips();
    updateSendButtonState();
  };
  reader.onerror = () => {
    showToast(`Error leyendo "${file.name}".`, "error");
  };
  reader.readAsText(file);
}

function renderAttachmentChips() {
  if (state.attachments.length === 0) {
    dom.attachmentBar.classList.add("hidden");
    dom.attachmentBar.innerHTML = "";
    return;
  }

  dom.attachmentBar.classList.remove("hidden");
  dom.attachmentBar.innerHTML = "";

  state.attachments.forEach((item, idx) => {
    const chip = document.createElement("div");
    const isTarget = item.kind === "office-target";
    chip.className = isTarget ? "attachment-chip office-target" : "attachment-chip";
    const statusLabel = item.uploading ? " (procesando...)" : "";
    const icon = isTarget ? "🎯" : "📎";
    const displayLabel = isTarget ? (item.label || item.name) : item.name;
    chip.innerHTML = `
      <span>${icon} ${escapeHtml(displayLabel)}${escapeHtml(statusLabel)}</span>
      <button type="button" class="attachment-remove" title="Quitar" aria-label="Quitar ${escapeHtml(displayLabel)}">✕</button>
    `;
    chip.querySelector(".attachment-remove").addEventListener("click", () => {
      state.attachments.splice(idx, 1);
      renderAttachmentChips();
      updateSendButtonState();
    });
    dom.attachmentBar.appendChild(chip);
  });
}

/* ==========================================================================
   ENVÍO, INFERENCIA STREAMING Y GENERACIÓN OFIMÁTICA
   ========================================================================== */
async function handleSendMessage() {
  if (state.isGenerating) return;
  if (state.attachments.some((a) => a.uploading)) {
    showToast("Esperando a que terminen de procesarse los archivos adjuntos.", "warning");
    return;
  }

  const rawText = dom.promptInput.value.trim();
  if (!rawText && state.attachments.length === 0) return;

  const chat = getActiveConversation();
  if (!chat) return;

  const docType = dom.docTypeSelect.value;
  const selectedTemplate = dom.templateSelect.value;

  const officeTargets = state.attachments.filter((a) => a.kind === "office-target");
  const regularAttachments = state.attachments.filter((a) => a.kind !== "office-target");

  let attachedText = "";
  if (regularAttachments.length > 0) {
    attachedText = regularAttachments
      .map((a) => `[Archivo: ${a.name}]\n${a.content}`)
      .join("\n\n");
  }
  if (state.attachments.length > 0) {
    state.attachments = [];
    renderAttachmentChips();
  }

  let composedPrompt = rawText;
  if (officeTargets.length > 0) {
    const targetSummary = officeTargets
      .map((t) => `[Objetivo Office (${(t.format || "").toUpperCase()}): ${t.label} • id=${t.targetId}]`)
      .join("\n");
    composedPrompt = [rawText, targetSummary, attachedText].filter(Boolean).join("\n\n");
  } else if (attachedText) {
    composedPrompt = `${rawText}\n\n${attachedText}`.trim();
  }

  if (chat.messages.length === 0) {
    const prefix =
      docType === "word"
        ? "Doc: "
        : docType === "powerpoint"
        ? "PPT: "
        : docType === "excel"
        ? "XLS: "
        : "";
    chat.title = (prefix + (rawText || "Documento sin título")).slice(0, 36);
    renderChatList(dom.searchChats.value.trim().toLowerCase());
  }

  chat.messages.push({ role: "user", content: composedPrompt });
  dom.promptInput.value = "";
  dom.charCounter.textContent = "0 caracteres";
  autoResizeTextarea();
  dom.welcomeScreen.classList.add("hidden");

  appendMessageToDom("user", composedPrompt, chat.messages.length - 1);

  setGeneratingState(true);
  scrollToBottom();

  if (officeTargets.length > 0) {
    await handleOfficeTargetPatch(rawText, officeTargets, attachedText, chat);
  } else if (docType === "word" || docType === "powerpoint" || docType === "excel") {
    await handleOfficeGeneration(docType, rawText, selectedTemplate, attachedText, chat);
  } else {
    await handleChatGeneration(composedPrompt, chat);
  }
}

function buildInferenceOptionsPayload() {
  return {
    temperature: state.params.temperature,
    top_p: state.params.topP,
    top_k: state.params.topK,
    repeat_penalty: state.params.repeatPenalty,
    num_ctx: state.params.numCtx,
    system_prompt: state.params.systemPrompt || undefined
  };
}

function buildConnectionErrorMessage(err) {
  const baseMessage =
    "No se pudo conectar con Kofu/Ollama. Verifica que el backend local y el servicio Ollama estén iniciados.";
  const status = err?.httpStatus;
  const detail = err?.detail || (err?.message && !err.message.includes("Failed to fetch") ? err.message : "");
  if (status && [418, 500, 502, 503].includes(status)) {
    return `${baseMessage} (HTTP ${status}${detail ? `: ${detail}` : ""})`;
  }
  if (detail && detail !== baseMessage) {
    return `${baseMessage} (${detail})`;
  }
  return baseMessage;
}

async function handleOfficeGeneration(docType, topic, template, sourceContent, chat) {
  const isWord = docType === "word";
  const isExcel = docType === "excel";
  const baseEndpoint = isWord ? "/office/word" : isExcel ? "/office/excel" : "/office/powerpoint";
  const docLabel = isWord
    ? "Documento Word (.docx)"
    : isExcel
    ? "Hoja de cálculo Excel (.xlsx)"
    : "Presentación PowerPoint (.pptx)";
  const cleanTopic =
    topic ||
    (sourceContent
      ? isWord
        ? "Documento técnico basado en archivos adjuntos"
        : isExcel
        ? "Libro de cálculo basado en archivos adjuntos"
        : "Presentación ejecutiva basada en archivos adjuntos"
      : isWord
      ? "Documento_Kofu"
      : isExcel
      ? "Libro_Kofu"
      : "Presentacion_Kofu");
  const safeName =
    cleanTopic
      .substring(0, 28)
      .replace(/[^a-zA-Z0-9_-]/g, "_")
      .replace(/^_+|_+$/g, "") || (isWord ? "Documento" : isExcel ? "Libro" : "Presentacion");
  const uniqueSuffix = Date.now().toString(36).slice(-4);
  const filename = isWord
    ? `Kofu_${safeName}_${uniqueSuffix}.docx`
    : isExcel
    ? `Kofu_${safeName}_${uniqueSuffix}.xlsx`
    : `Kofu_${safeName}_${uniqueSuffix}.pptx`;

  const assistantMsg = {
    role: "assistant",
    content: `Generando ${docLabel} con Kofu...\n*Modelo:* \`${state.params.model}\` ${template && !isExcel ? `• *Plantilla:* \`${template}\`` : ""}`
  };
  chat.messages.push(assistantMsg);
  const assistantRow = appendMessageToDom("assistant", assistantMsg.content, chat.messages.length - 1, true);
  const markdownContainer = assistantRow.querySelector(".markdown-body");
  const avatarEl = assistantRow.querySelector(".assistant-avatar");

  const progressEl = document.createElement("div");
  progressEl.className = "office-progress";
  progressEl.innerHTML = `
    <div class="office-progress-header">
      <span class="office-progress-label">Iniciando generación...</span>
      <span class="office-progress-pct">10%</span>
    </div>
    <div class="office-progress-bar">
      <div class="office-progress-fill" style="width: 10%"></div>
    </div>
  `;
  markdownContainer.insertAdjacentElement("afterend", progressEl);

  const setProgress = (pct, label) => {
    if (!assistantRow.isConnected) return;
    const labelEl = progressEl.querySelector(".office-progress-label");
    const pctEl = progressEl.querySelector(".office-progress-pct");
    const fillEl = progressEl.querySelector(".office-progress-fill");
    if (labelEl && label) labelEl.textContent = label;
    if (pctEl) pctEl.textContent = `${pct}%`;
    if (fillEl) fillEl.style.width = `${Math.max(0, Math.min(100, pct))}%`;
  };

  const controller = new AbortController();
  state.abortController = controller;
  const signal = controller.signal;

  const body = {
    topic: cleanTopic,
    filename,
    template: template || undefined,
    doc_size: document.getElementById("doc-size-select")?.value || "standard",
    writing_style: document.getElementById("writing-style-select")?.value || "auto",
    style: isWord ? "professional" : undefined,
    theme: isWord || isExcel ? undefined : "professional",
    modo: state.params.mode || "local",
    model: state.params.model,
    api_key: state.params.mode === "online" ? state.params.apiKey : undefined,
    source_content: sourceContent || undefined,
    ...buildInferenceOptionsPayload(),
    num_ctx: Math.max(state.params.numCtx || 4096, 4096)
  };

  try {
    let resultData = null;

    if (isExcel) {
      setProgress(25, "Estructurando hojas, columnas y fórmulas...");
      const xlsxSnapshot = await buildXlsxSnapshotFromPrompt(cleanTopic, sourceContent, signal);
      setProgress(70, "Compilando libro .xlsx nativo en Rust...");
      const excelPayload = {
        filename,
        title: xlsxSnapshot.title || cleanTopic,
        sheets: xlsxSnapshot.sheets
      };
      resultData = await callOfficeBridgeApi(
        "/office/excel",
        excelPayload,
        "generate_excel",
        { outputPath: filename, payload: excelPayload },
        signal
      );
    } else {
      // Intentar endpoint SSE si está disponible
      const streamResp = await fetch(`${API_BASE}${baseEndpoint}/stream`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(body),
        signal
      }).catch((err) => {
        if (err.name === "AbortError") throw err;
        return null;
      });

      if (streamResp && streamResp.ok && (streamResp.headers.get("content-type") || "").includes("text/event-stream")) {
        resultData = await consumeOfficeSseStream(streamResp, setProgress);
      } else {
        if (streamResp && !streamResp.ok && streamResp.status !== 404 && streamResp.status !== 405) {
          const errBody = await streamResp.json().catch(() => ({}));
          const error = new Error(errBody.detail || errBody.error || "Fallo en la generación ofimática.");
          error.httpStatus = streamResp.status;
          error.detail = errBody.detail || errBody.error;
          throw error;
        }

        setProgress(35, "Generando estructura y contenido...");
        const jsonResp = await fetch(`${API_BASE}${baseEndpoint}`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(body),
          signal
        });

        if (!jsonResp.ok) {
          const errBody = await jsonResp.json().catch(() => ({}));
          const error = new Error(errBody.detail || errBody.error || "Fallo en la generación ofimática.");
          error.httpStatus = jsonResp.status;
          error.detail = errBody.detail || errBody.error;
          throw error;
        }
        resultData = await jsonResp.json();
      }
    }

    if (assistantRow.isConnected) {
      setProgress(100, "Documento listo");
      progressEl.remove();
    }

    const storedFilePath = resultData.file_path || resultData.path || "";
    const derivedFilename = storedFilePath ? storedFilePath.split(/[\\/]/).pop() : "";
    const finalFilename = resultData.filename || derivedFilename || filename;
    const rawDownloadUrl =
      resultData.download_url ||
      `/files/download/${encodeURIComponent(finalFilename)}`;
    const downloadUrl =
      rawDownloadUrl.startsWith("/") && API_BASE
        ? `${API_BASE}${rawDownloadUrl}`
        : rawDownloadUrl;
    const backupSaved = Boolean(resultData.backup_saved);
    const hasSectionCount = typeof resultData.section_count === "number" && resultData.section_count > 0;
    const hasWordCount = typeof resultData.word_count === "number" && resultData.word_count > 0;
    const extensionLine = hasSectionCount && hasWordCount
      ? `- **Extensión:** ${resultData.section_count} secciones (~${resultData.word_count} palabras)\n`
      : hasSectionCount
      ? `- **Extensión:** ${resultData.section_count} secciones\n`
      : hasWordCount
      ? `- **Extensión:** ~${resultData.word_count} palabras\n`
      : "";
    const ragSources = Array.isArray(resultData.rag_sources)
      ? resultData.rag_sources.filter(Boolean)
      : [];
    const ragLine = ragSources.length > 0
      ? `- **Fuentes RAG:** ${ragSources.slice(0, 6).join(", ")}\n`
      : "";

    assistantMsg.content =
      `✅ **${docLabel} generado con éxito.**\n\n` +
      `- **Tema:** ${cleanTopic}\n` +
      (template && !isExcel ? `- **Plantilla aplicada:** \`${template.replace(/\.[^.]+$/, "")}\`\n` : "") +
      extensionLine +
      ragLine +
      (backupSaved ? `- **Copia de seguridad:** Guardada en la carpeta \`/archivos\`\n` : "");

    assistantMsg.downloadInfo = {
      url: downloadUrl,
      filename: finalFilename,
      filePath: storedFilePath || finalFilename,
      format: isWord ? "docx" : isExcel ? "xlsx" : "pptx",
      isWord,
      isExcel
    };
    if (assistantRow.isConnected) {
      markdownContainer.innerHTML = renderMarkdown(assistantMsg.content);
      markdownContainer.insertAdjacentHTML("afterend", buildDownloadCardHtml(assistantMsg.downloadInfo));
    }
  } catch (err) {
    if (assistantRow.isConnected) {
      progressEl.remove();
    }
    if (err.name === "AbortError") {
      assistantMsg.content += "\n\n*[Generación cancelada por el usuario]*";
    } else {
      const actionMsg = buildConnectionErrorMessage(err);
      assistantMsg.content = `❌ **Error al generar el documento:** ${actionMsg}`;
      if (assistantRow.isConnected) {
        showToast(actionMsg, "error");
      }
    }
    if (assistantRow.isConnected) {
      markdownContainer.innerHTML = renderMarkdown(assistantMsg.content);
    }
  } finally {
    if (state.abortController === controller) {
      state.abortController = null;
      setGeneratingState(false);
    }
    if (assistantRow.isConnected) {
      avatarEl.classList.remove("assistant-Avatar-pulse");
    }
    saveStateToStorage();
    if (assistantRow.isConnected && isNearBottom()) {
      scrollToBottom();
    }
  }
}

async function readSseStream(resp, onEvent) {
  if (!resp || !resp.body) return;
  const reader = resp.body.getReader();
  const decoder = new TextDecoder("utf-8");
  let buffer = "";

  const processSseFrame = (frameText) => {
    const dataLines = frameText
      .split(/\r?\n/)
      .filter((l) => l.startsWith("data:"))
      .map((l) => l.slice(5).trim());
    if (dataLines.length === 0) return;

    const rawJson = dataLines.join("\n");
    let parsed = null;
    try {
      parsed = JSON.parse(rawJson);
    } catch (_) {
      return;
    }
    onEvent(parsed);
  };

  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });

    const frames = buffer.split(/\r?\n\r?\n/);
    buffer = frames.pop() || "";
    for (const frame of frames) {
      processSseFrame(frame);
    }
  }

  buffer += decoder.decode();
  if (buffer.trim()) {
    for (const frame of buffer.split(/\r?\n\r?\n/)) {
      if (frame.trim()) processSseFrame(frame);
    }
  }
}

async function consumeOfficeSseStream(resp, onProgress) {
  let finalResult = null;

  await readSseStream(resp, (parsed) => {
    if (parsed.type === "error" || parsed.error) {
      const error = new Error(parsed.detail || parsed.error || "Error en la generación ofimática.");
      error.httpStatus = parsed.code;
      error.detail = parsed.detail || parsed.error;
      throw error;
    }
    if (parsed.type === "progress" || typeof parsed.percent === "number" || typeof parsed.progress === "number") {
      onProgress(parsed.percent ?? parsed.progress ?? 50, parsed.message || "Procesando...");
    }
    if (parsed.type === "done" && parsed.result) {
      finalResult = parsed.result;
    } else if (parsed.done || parsed.download_url || parsed.filename) {
      finalResult = parsed;
    }
  });

  if (!finalResult) {
    throw new Error("El flujo SSE finalizó sin datos del documento.");
  }
  return finalResult;
}

function extractThinkingAndContent(rawText) {
  const text = String(rawText || "");
  const closeIdx = text.indexOf("</think>");
  if (closeIdx !== -1) {
    const visibleText = text.slice(closeIdx + "</think>".length).replace(/^\s+/, "");
    return { isThinking: false, visibleText };
  }
  const openIdx = text.indexOf("<think>");
  if (openIdx !== -1) {
    const before = text.slice(0, openIdx).trim();
    return { isThinking: true, visibleText: before };
  }
  return { isThinking: false, visibleText: text };
}

function splitStableMarkdownPrefix(text) {
  const normalized = String(text || "").replace(/\r\n/g, "\n");
  const lines = normalized.split("\n");
  let openFenceLen = 0;
  let lastBoundaryOffset = 0;
  let charOffset = 0;

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (openFenceLen === 0) {
      const fenceMatch = line.match(/^\s*(`{3,})(.*)$/);
      if (fenceMatch) {
        openFenceLen = fenceMatch[1].length;
      }
    } else {
      const closeRe = new RegExp(`^\\s*\`{${openFenceLen},}\\s*$`);
      if (closeRe.test(line)) {
        openFenceLen = 0;
      }
    }
    charOffset += line.length + (i < lines.length - 1 ? 1 : 0);
    if (openFenceLen === 0 && line.trim() === "" && i < lines.length - 1) {
      lastBoundaryOffset = charOffset;
    }
  }

  return {
    stablePrefix: normalized.slice(0, lastBoundaryOffset),
    activeTail: normalized.slice(lastBoundaryOffset)
  };
}

function createStreamRenderer(row, container, getText, startTime, getTokenCount) {
  let rafId = null;
  let lastRenderedText = null;
  let lastStablePrefix = "";
  let stableEl = null;
  let activeEl = null;

  const ensureStreamContainers = () => {
    if (stableEl && activeEl && stableEl.parentNode === container && activeEl.parentNode === container) {
      return;
    }
    container.innerHTML = "";
    stableEl = document.createElement("div");
    activeEl = document.createElement("div");
    container.appendChild(stableEl);
    container.appendChild(activeEl);
    lastStablePrefix = "";
  };

  const renderNow = () => {
    rafId = null;
    if (!row || !row.isConnected || !container || !container.isConnected) return;
    const fullText = getText();
    if (fullText === lastRenderedText) return;
    lastRenderedText = fullText;

    const shouldScroll = isNearBottom();
    ensureStreamContainers();

    const { isThinking, visibleText } = extractThinkingAndContent(fullText);
    if (isThinking && !visibleText) {
      stableEl.innerHTML = "";
      lastStablePrefix = "";
      activeEl.innerHTML = '<div class="thinking-badge"><span class="thinking-dot"></span>Pensando...</div>';
      updateStreamMetrics(fullText, startTime, getTokenCount());
      if (shouldScroll) {
        scrollToBottom();
      }
      return;
    }

    const { stablePrefix, activeTail } = splitStableMarkdownPrefix(visibleText);
    if (stablePrefix !== lastStablePrefix) {
      if (stablePrefix.startsWith(lastStablePrefix)) {
        const delta = stablePrefix.slice(lastStablePrefix.length);
        if (delta) {
          stableEl.insertAdjacentHTML("beforeend", renderMarkdown(delta));
        }
      } else {
        stableEl.innerHTML = renderMarkdown(stablePrefix);
      }
      lastStablePrefix = stablePrefix;
    }
    activeEl.innerHTML = renderMarkdown(activeTail);

    updateStreamMetrics(fullText, startTime, getTokenCount());
    if (shouldScroll) {
      scrollToBottom();
    }
  };

  const scheduleStreamRender = () => {
    if (rafId !== null) return;
    rafId = requestAnimationFrame(renderNow);
  };

  const flushSync = () => {
    if (rafId !== null) {
      cancelAnimationFrame(rafId);
      rafId = null;
    }
    if (!row || !row.isConnected || !container || !container.isConnected) return;
    const text = getText();
    const shouldScroll = isNearBottom();
    lastRenderedText = text;
    stableEl = null;
    activeEl = null;
    lastStablePrefix = "";
    container.innerHTML = renderMarkdown(text);
    updateStreamMetrics(text, startTime, getTokenCount());
    if (shouldScroll) {
      scrollToBottom();
    }
  };

  return { scheduleStreamRender, flushSync };
}

async function handleChatGeneration(prompt, chat) {
  const assistantMsg = { role: "assistant", content: "" };
  chat.messages.push(assistantMsg);
  const assistantRow = appendMessageToDom("assistant", "Pensando...", chat.messages.length - 1, true);
  const markdownContainer = assistantRow.querySelector(".markdown-body");
  const avatarEl = assistantRow.querySelector(".assistant-avatar");

  const startTime = performance.now();
  let generatedTokens = 0;

  const streamRenderer = createStreamRenderer(
    assistantRow,
    markdownContainer,
    () => assistantMsg.content,
    startTime,
    () => generatedTokens
  );

  const controller = new AbortController();
  state.abortController = controller;
  const signal = controller.signal;

  try {
    if (state.params.engine === "ollama") {
      await streamOllamaDirect(
        prompt,
        (chunk) => {
          assistantMsg.content += chunk;
          generatedTokens++;
          streamRenderer.scheduleStreamRender();
        },
        signal
      );
      streamRenderer.flushSync();
    } else {
      await streamKofuChat(
        prompt,
        (chunk) => {
          assistantMsg.content += chunk;
          generatedTokens++;
          streamRenderer.scheduleStreamRender();
        },
        (finalText) => {
          if (typeof finalText === "string" && finalText && (!assistantMsg.content || finalText.length >= assistantMsg.content.length)) {
            assistantMsg.content = finalText;
          }
        },
        signal
      );
      streamRenderer.flushSync();
    }
  } catch (err) {
    if (err.name === "AbortError") {
      assistantMsg.content =
        (assistantMsg.content ? `${assistantMsg.content}\n\n` : "") +
        "*[Generación detenida por el usuario]*";
      streamRenderer.flushSync();
    } else {
      const errorMsg = buildConnectionErrorMessage(err);
      assistantMsg.content =
        (assistantMsg.content ? `${assistantMsg.content}\n\n` : "") +
        `> ⚠️ **Error de conexión:** ${errorMsg}`;
      streamRenderer.flushSync();
      if (assistantRow.isConnected) {
        showToast(errorMsg, "error");
      }
    }
  } finally {
    if (state.abortController === controller) {
      state.abortController = null;
      setGeneratingState(false);
    }
    if (assistantRow.isConnected) {
      avatarEl.classList.remove("assistant-Avatar-pulse");
      bindCodeBlockCopyButtons(assistantRow);
    }
    saveStateToStorage();
    if (assistantRow.isConnected && isNearBottom()) {
      scrollToBottom();
    }
  }
}

async function streamKofuChat(prompt, onChunk, onDone, signal) {
  const payload = {
    message: prompt,
    model: state.params.model,
    modo: state.params.mode || "local",
    api_key: state.params.mode === "online" ? state.params.apiKey : undefined,
    show_thinking: false,
    ...buildInferenceOptionsPayload()
  };

  const resp = await fetch(`${API_BASE}/chat/stream`, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      Accept: "text/event-stream"
    },
    signal,
    body: JSON.stringify(payload)
  });

  if (resp.status === 404 || resp.status === 405) {
    const fallbackResp = await fetch(`${API_BASE}/chat`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      signal,
      body: JSON.stringify(payload)
    });
    if (!fallbackResp.ok) {
      const errBody = await fallbackResp.json().catch(() => ({}));
      const errMsg = errBody.detail || errBody.error || `Error HTTP ${fallbackResp.status}`;
      const error = new Error(errMsg);
      error.httpStatus = fallbackResp.status;
      error.detail = errMsg;
      throw error;
    }
    const data = await fallbackResp.json();
    onDone(data.response || "");
    return;
  }

  if (!resp.ok) {
    const errBody = await resp.json().catch(() => ({}));
    const errMsg = errBody.detail || errBody.error || `Error HTTP ${resp.status}`;
    const error = new Error(errMsg);
    error.httpStatus = resp.status;
    error.detail = errMsg;
    throw error;
  }

  const contentType = resp.headers.get("content-type") || "";
  if (!contentType.includes("text/event-stream") || !resp.body) {
    const data = await resp.json();
    onDone(data.response || "");
    return;
  }

  await readSseStream(resp, (parsed) => {
    if (parsed.type === "error") {
      const errMsg = parsed.detail || parsed.error || "Error en streaming de Kofu.";
      const error = new Error(errMsg);
      error.httpStatus = parsed.code;
      error.detail = errMsg;
      throw error;
    }
    if (parsed.type === "chunk" && typeof parsed.delta === "string" && parsed.delta) {
      onChunk(parsed.delta);
    } else if (parsed.type === "done") {
      onDone(parsed.response || "");
    }
  });
}

async function streamOllamaDirect(prompt, onChunk, signal) {
  const endpoint = getOllamaEndpoint();
  const messages = [];
  if (state.params.systemPrompt) {
    messages.push({ role: "system", content: state.params.systemPrompt });
  }
  messages.push({ role: "user", content: prompt });

  const resp = await fetch(`${endpoint}/api/chat`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    signal,
    body: JSON.stringify({
      model: state.params.model,
      messages,
      stream: true,
      options: {
        temperature: state.params.temperature,
        top_p: state.params.topP,
        top_k: state.params.topK,
        repeat_penalty: state.params.repeatPenalty,
        num_ctx: state.params.numCtx
      }
    })
  });

  if (!resp.ok) {
    const error = new Error(`Ollama respondió con estado ${resp.status}`);
    error.httpStatus = resp.status;
    throw error;
  }

  const reader = resp.body.getReader();
  const decoder = new TextDecoder("utf-8");
  let buffer = "";

  const processLine = (line) => {
    if (!line.trim()) return;
    let obj = null;
    try {
      obj = JSON.parse(line);
    } catch (_) {
      return;
    }
    if (obj && obj.error) {
      throw new Error(String(obj.error));
    }
    const text = obj?.message?.content || "";
    if (text) onChunk(text);
  };

  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });
    const lines = buffer.split(/\r?\n/);
    buffer = lines.pop() || "";

    for (const line of lines) {
      processLine(line);
    }
  }

  buffer += decoder.decode();
  if (buffer.trim()) {
    for (const line of buffer.split(/\r?\n/)) {
      processLine(line);
    }
  }
}

function updateStreamMetrics(fullText, startTime, tokenCount) {
  const elapsedSec = Math.max((performance.now() - startTime) / 1000, 0.1);
  const tokEst = Math.max(tokenCount, Math.ceil((fullText || "").length / 4));
  dom.metricTps.textContent = `${(tokEst / elapsedSec).toFixed(1)} tok/s`;
  dom.metricTokens.textContent = `${tokEst} tokens`;
}

function updateLiveStreamUI(container, fullText, startTime, tokenCount) {
  if (!container || !container.isConnected) return;
  const shouldScroll = isNearBottom();
  container.innerHTML = renderMarkdown(fullText);
  updateStreamMetrics(fullText, startTime, tokenCount);
  if (shouldScroll) {
    scrollToBottom();
  }
}

function stopGeneration() {
  if (state.abortController) {
    state.abortController.abort();
  }
  setGeneratingState(false);
}

function setGeneratingState(active) {
  state.isGenerating = active;
  dom.btnSend.classList.toggle("hidden", active);
  dom.btnStop.classList.toggle("hidden", !active);
  updateSendButtonState();
}

/* ==========================================================================
   SINCRONIZACIÓN CON BACKEND (Catálogo, Modelos, Salud y Plantillas)
   ========================================================================== */
function normalizeModelTag(tag) {
  const lower = String(tag || "").trim().toLowerCase();
  if (!lower) return "";
  return lower.endsWith(":latest") ? lower.slice(0, -7) : lower;
}

function isModelInstalled(modelId, installedList) {
  const target = String(modelId || "").trim().toLowerCase();
  if (!target || !Array.isArray(installedList) || installedList.length === 0) return false;
  const targetNorm = normalizeModelTag(target);
  return installedList.some((inst) => {
    const instLower = String(inst || "").trim().toLowerCase();
    return instLower === target || normalizeModelTag(instLower) === targetNorm;
  });
}

function findPreferredModel(models) {
  if (!models || models.length === 0) return "qwen2.5:7b";
  const qwen =
    models.find((m) => m.toLowerCase().includes("qwen2.5:7b")) ||
    models.find((m) => m.toLowerCase().includes("qwen3.5:4b")) ||
    models.find((m) => m.toLowerCase().includes("qwen3:8b")) ||
    models.find((m) => m.toLowerCase().includes("qwen2.5-coder:7b")) ||
    models.find((m) => m.toLowerCase().includes("qwen2.5:14b")) ||
    models.find((m) => m.toLowerCase().includes("qwen2.5:3b")) ||
    models.find((m) => m.toLowerCase().includes("qwen")) ||
    models.find((m) => m.toLowerCase().includes("lfm3"));
  return qwen || models[0];
}

function getSelectableCatalogModels() {
  const source = Array.isArray(state.catalog?.models) && state.catalog.models.length > 0
    ? state.catalog.models
    : BUILTIN_MODEL_CATALOG;
  return source.filter((m) => m && m.id && m.selectable === true);
}

function getCatalogGroupLabel(entry) {
  const tab = (entry.tab || "").toLowerCase();
  const fam = (entry.family || "").toLowerCase();
  if (tab === "shebxyd" || fam.includes("shebxyd") || fam.includes("liquid")) {
    return "Modelos Edge & shebxyd";
  }
  if (fam.includes("qwen 3") || fam.includes("deepseek") || tab === "reasoning" || tab === "specialized") {
    return "Qwen 3 & Razonamiento";
  }
  if (fam.includes("qwen 2.5")) {
    return "Familia Qwen 2.5";
  }
  return "Gemma 3 / Phi-4 / Llama / Mistral";
}

function populateModelDropdown(installedModels = [], persist = true) {
  if (!dom.modelSelect) return;
  const installed = Array.isArray(installedModels) ? installedModels : [];
  const prevModel = state.params.model;

  const signature = `installed-only||${installed.join("\u0000")}||${prevModel}`;
  if (signature === state.lastDropdownSignature && dom.modelSelect.options.length > 0) {
    return;
  }
  state.lastDropdownSignature = signature;

  dom.modelSelect.innerHTML = "";

  const seenLower = new Set();
  const seenNorm = new Set();
  if (installed.length > 0) {
    const localGroup = document.createElement("optgroup");
    localGroup.label = "Modelos descargados";
    installed.forEach((m) => {
      const lower = String(m || "").trim().toLowerCase();
      const norm = normalizeModelTag(lower);
      if (!lower || seenLower.has(lower) || seenNorm.has(norm)) return;
      seenLower.add(lower);
      seenNorm.add(norm);

      const opt = document.createElement("option");
      opt.value = m;
      if (lower.includes("shebxyd") || lower.includes("kofu") || lower.includes("aura") || lower.includes("kaze")) {
        opt.textContent = `✓ ✦ ${m}`;
      } else if (lower.includes("qwen")) {
        opt.textContent = `✓ ⭐ ${m}`;
      } else {
        opt.textContent = `✓ ${m}`;
      }
      localGroup.appendChild(opt);
    });
    if (localGroup.children.length > 0) {
      dom.modelSelect.appendChild(localGroup);
    }
  } else {
    const emptyOpt = document.createElement("option");
    emptyOpt.value = "";
    emptyOpt.disabled = true;
    emptyOpt.textContent = "Sin modelos descargados";
    dom.modelSelect.appendChild(emptyOpt);
  }

  const dlOpt = document.createElement("option");
  dlOpt.value = "__open_catalog__";
  dlOpt.textContent = "↓ Descargar otro modelo…";
  dom.modelSelect.appendChild(dlOpt);

  if (installed.length > 0) {
    if (!state.params.model || !isModelInstalled(state.params.model, installed)) {
      state.params.model = findPreferredModel(installed);
    }
    dom.modelSelect.value = state.params.model;
  } else {
    dom.modelSelect.value = "";
  }
  state.lastDropdownSignature = `installed-only||${installed.join("\u0000")}||${state.params.model}`;

  if (persist || state.params.model !== prevModel) {
    saveStateToStorage();
  }
}

async function fetchModelsCatalog() {
  try {
    const res = await fetch(`${API_BASE}/models/catalog`, {
      signal: withTimeoutSignal(2500)
    });
    if (!res.ok) return;
    const data = await res.json();
    if (data && Array.isArray(data.models) && data.models.length > 0) {
      const rawResources = Array.isArray(data.resources)
        ? data.resources
        : Array.isArray(data.hub_resources)
        ? data.hub_resources
        : BUILTIN_HUB_RESOURCES;
      const nextCatalog = {
        models: data.models,
        resources: rawResources,
        hub_resources: rawResources,
        workflows: Array.isArray(data.workflows) ? data.workflows : BUILTIN_HUB_WORKFLOWS
      };
      const prevInstalledKey = state.availableModels.join("\u0000");
      if (state.availableModels.length === 0 && Array.isArray(data.installed_models) && data.installed_models.length > 0) {
        state.availableModels = data.installed_models;
      }
      const nextInstalledKey = state.availableModels.join("\u0000");
      const prevIdsKey = (state.catalog?.models || []).map((m) => m.id).join("\u0000");
      const nextIdsKey = nextCatalog.models.map((m) => m.id).join("\u0000");

      state.catalog = nextCatalog;
      if (prevIdsKey !== nextIdsKey || prevInstalledKey !== nextInstalledKey) {
        populateModelDropdown(state.availableModels, false);
        renderModelsHub();
      }
    }
  } catch (_) {
    // Mantiene el catálogo integrado de fallback
  }
}

async function checkLocalEngineHealth(populateModels = false, forceRefresh = false) {
  const prevModelsKey = state.availableModels.join("\u0000");
  try {
    const res = await fetch(`${API_BASE}/health`, { signal: withTimeoutSignal(2500) });
    if (res.ok) {
      const data = await res.json();
      const shortVer = String(data.version || "1.5").split(".").slice(0, 2).join(".") || "1.5";
      const activeEngine = String(data.active_engine || "").toLowerCase();
      const llamaRunning = Boolean(data.llama_server_running);
      const ollamaOk = Boolean(data.ollama_available);
      const localGgufs = Array.isArray(data.local_ggufs) ? data.local_ggufs : [];

      let models =
        Array.isArray(data.models) && data.models.length > 0
          ? data.models
          : Array.isArray(data.ollama_modelos_instalados) && data.ollama_modelos_instalados.length > 0
          ? data.ollama_modelos_instalados
          : Array.isArray(data.models)
          ? data.models
          : [];

      if (activeEngine === "llama-server" || llamaRunning) {
        dom.statusDot.className = "status-dot online";
        dom.statusText.textContent = `Kofu v${shortVer} • llama.cpp OK`;
      } else if (ollamaOk && (models.length > 0 || localGgufs.length > 0 || activeEngine === "ollama" || (!("models" in data) && !("ollama_modelos_instalados" in data)))) {
        dom.statusDot.className = "status-dot online";
        dom.statusText.textContent = `Kofu v${shortVer} • Ollama (Fallback)`;
      } else {
        dom.statusDot.className = "status-dot warning";
        dom.statusText.textContent = "Kofu OK • Sin modelo activo";
      }

      if (forceRefresh) {
        const mRes = await fetch(`${API_BASE}/ollama/models`, {
          signal: withTimeoutSignal(3000)
        }).catch(() => null);
        if (mRes && mRes.ok) {
          const mData = await mRes.json();
          if (Array.isArray(mData.models)) {
            models = mData.models;
          }
        }
      }

      state.availableModels = models;
      const nextModelsKey = models.join("\u0000");
      if (populateModels && (nextModelsKey !== prevModelsKey || forceRefresh)) {
        populateModelDropdown(models, false);
        renderModelsHub();
      }
      return;
    }
  } catch (_) {}

  // Solo intenta Ollama directo si /health del backend falló o no es alcanzable
  try {
    const endpoint = getOllamaEndpoint();
    const res = await fetch(`${endpoint}/api/tags`, { signal: withTimeoutSignal(1500) });
    if (res.ok) {
      const data = await res.json();
      dom.statusDot.className = "status-dot warning";
      dom.statusText.textContent = "Ollama Directo • Sin Backend";
      const names = Array.isArray(data.models) ? data.models.map((m) => m.name) : [];
      state.availableModels = names;
      const nextModelsKey = names.join("\u0000");
      if (populateModels && (nextModelsKey !== prevModelsKey || forceRefresh)) {
        populateModelDropdown(names, false);
        renderModelsHub();
      }
      return;
    }
  } catch (_) {}

  dom.statusDot.className = "status-dot offline";
  dom.statusText.textContent = "Servidor y Ollama desconectados";
  if (populateModels && forceRefresh) {
    populateModelDropdown(state.availableModels, false);
    renderModelsHub();
  }
}

async function loadTemplates() {
  try {
    const res = await fetch(`${API_BASE}/templates`, {
      signal: withTimeoutSignal(8000)
    });
    if (!res.ok) return;
    state.allTemplates = await res.json();
    updateTemplateDropdown();
  } catch (_) {}
}

function updateTemplateDropdown() {
  const docType = dom.docTypeSelect.value;
  dom.templateSelect.innerHTML = '<option value="">Plantilla por defecto</option>';

  if (docType && state.allTemplates[docType]) {
    state.allTemplates[docType].forEach((t) => {
      const opt = document.createElement("option");
      opt.value = t;
      opt.textContent = t.replace(/\.[^.]+$/, "");
      dom.templateSelect.appendChild(opt);
    });
  }
}

/* ==========================================================================
   HUBS: PLANTILLAS, MODELOS & FLUJOS DEL HUB
   ========================================================================== */
function openModal(backdrop, focusTarget) {
  state.lastFocusedElement = document.activeElement;
  backdrop.classList.add("open");
  backdrop.setAttribute("aria-hidden", "false");
  if (focusTarget) focusTarget.focus();
}

function closeModal(backdrop) {
  backdrop.classList.remove("open");
  backdrop.setAttribute("aria-hidden", "true");
  if (state.lastFocusedElement && typeof state.lastFocusedElement.focus === "function") {
    state.lastFocusedElement.focus();
    state.lastFocusedElement = null;
  }
}

async function openTemplatesHub() {
  openModal(dom.templatesModalBackdrop, dom.closeTemplatesModal);
  if (!state.cachedPacks) {
    await fetchTemplatePacks();
  }
}

async function fetchTemplatePacks() {
  dom.templatesGrid.innerHTML =
    '<div style="grid-column: 1/-1; text-align:center; padding: 20px; color: var(--text-muted);">Cargando catálogo oficial de plantillas...</div>';
  try {
    const res = await fetch(`${API_BASE}/templates/packages`, {
      signal: withTimeoutSignal(8000)
    });
    if (!res.ok) {
      throw new Error(`HTTP ${res.status}`);
    }
    state.cachedPacks = await res.json();
    renderTemplatePacks(state.cachedPacks);
  } catch (_) {
    dom.templatesGrid.innerHTML = `
      <div style="grid-column: 1/-1; text-align:center; padding: 20px; color: var(--accent-danger);">
        <p style="margin-bottom: 10px;">No se pudo conectar al catálogo de plantillas.</p>
        <button type="button" class="btn-secondary" id="btn-retry-packs">Reintentar</button>
      </div>
    `;
    const retryBtn = document.getElementById("btn-retry-packs");
    if (retryBtn) retryBtn.addEventListener("click", fetchTemplatePacks);
  }
}

function closeTemplatesHub() {
  closeModal(dom.templatesModalBackdrop);
}

function renderTemplatePacks(packs) {
  dom.templatesGrid.innerHTML = "";
  if (!Array.isArray(packs) || packs.length === 0) {
    dom.templatesGrid.innerHTML =
      '<div style="grid-column: 1/-1; text-align:center; color: var(--text-muted);">No hay paquetes disponibles.</div>';
    return;
  }

  dom.packsCountBadge.textContent = `${packs.length} Paquetes Disponibles`;

  packs.forEach((p) => {
    const card = document.createElement("div");
    card.className = "template-pack-card";
    const downloadHref = p.filename
      ? `${API_BASE}/templates/packages/download/${encodeURIComponent(p.filename)}`
      : "#";
    const tplCount = p.template_count ?? p.templates_count ?? 6;
    card.innerHTML = `
      <div class="pack-card-header">
        <span class="pack-card-icon" aria-hidden="true">${escapeHtml(p.icon || "📦")}</span>
        <span class="pack-card-badge">${escapeHtml(tplCount)} Plantillas</span>
      </div>
      <div class="pack-card-title">${escapeHtml(p.title || p.name || "Paquete")}</div>
      <p class="pack-card-desc">${escapeHtml(p.description || "")}</p>
      <a href="${escapeHtml(downloadHref)}" class="template-download-btn">
        Descargar Paquete (.zip)
      </a>
    `;
    dom.templatesGrid.appendChild(card);
  });
}

function openModelsHub() {
  renderModelsHub();
  openModal(dom.modelsModalBackdrop, dom.modelsHubSearch || dom.closeModelsModal);
}

function closeModelsHub() {
  closeModal(dom.modelsModalBackdrop);
}

function showConfirmModal(title, message, onConfirm) {
  dom.confirmModalTitle.textContent = title;
  dom.confirmModalMessage.textContent = message;
  state.confirmCallback = onConfirm;
  openModal(dom.confirmModalBackdrop, dom.confirmModalOk);
}

function closeConfirmModal() {
  state.confirmCallback = null;
  closeModal(dom.confirmModalBackdrop);
}

function switchModelTab(tabId) {
  document.querySelectorAll(".model-nav-tab").forEach((btn) => {
    const active = btn.getAttribute("data-tab") === tabId;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-selected", String(active));
  });
  document.querySelectorAll(".model-tab-pane").forEach((pane) => {
    const active = pane.id === tabId;
    pane.classList.toggle("active", active);
    pane.hidden = !active;
  });
}

function matchesHubSearch(item, query) {
  if (!query) return true;
  const docType = item.doc_type ?? (item.format === "chat" ? "" : item.format) ?? "";
  const model = item.model ?? item.recommended_model ?? "";
  const prompt = item.prompt ?? item.topic ?? "";
  const haystack = [
    item.id,
    item.name,
    item.title,
    item.family,
    item.badge,
    item.description,
    item.command,
    model,
    docType,
    item.format,
    item.template,
    prompt,
    ...(Array.isArray(item.recommended_for) ? item.recommended_for : [])
  ]
    .filter(Boolean)
    .join(" ")
    .toLowerCase();
  return haystack.includes(query);
}

function buildModelOrResourceCardHtml(entry, installedList) {
  const isSelectable = entry.selectable === true && Boolean(entry.id);
  const isDownloadable = Boolean(entry.id) && (entry.selectable === true || Boolean(entry.gguf_repo));
  const isInstalled = Boolean(entry.installed) || (isSelectable && isModelInstalled(entry.id, installedList));
  const badgeUpper = String(entry.badge || "").toUpperCase();
  let badgeVariant = "";
  if (badgeUpper.includes("CÓDIGO") || badgeUpper.includes("CODER") || badgeUpper.includes("REASON")) {
    badgeVariant = "specialized";
  } else if (badgeUpper.includes("ALTA") || badgeUpper.includes("14B") || badgeUpper.includes("12B")) {
    badgeVariant = "quality";
  } else if (badgeUpper.includes("LIGERO") || badgeUpper.includes("EDGE") || badgeUpper.includes("1.7B")) {
    badgeVariant = "lightweight";
  } else if (badgeUpper.includes("ENTERPRISE") || badgeUpper.includes("32B")) {
    badgeVariant = "premium";
  }

  const installedBadgeHtml = isInstalled
    ? '<span class="model-installed-badge">✓ Instalado</span>'
    : "";

  const ctxLabel = entry.context_window
    ? `${Math.round(entry.context_window / 1024)}k ctx`
    : "";
  const recTags = Array.isArray(entry.recommended_for) ? entry.recommended_for : [];
  const metaPillsHtml =
    ctxLabel || recTags.length > 0
      ? `<div class="model-meta-tags">
          ${ctxLabel ? `<span class="model-meta-pill">${escapeHtml(ctxLabel)}</span>` : ""}
          ${recTags.map((r) => `<span class="model-meta-pill">${escapeHtml(r)}</span>`).join("")}
        </div>`
      : "";

  const cmdHtml = entry.command
    ? `<div class="model-code-box">
        <code>${escapeHtml(entry.command)}</code>
        <button type="button" class="copy-cmd-btn" data-copy="${escapeHtml(entry.command)}" title="Copiar comando" aria-label="Copiar comando ${escapeHtml(entry.command)}">📋</button>
      </div>`
    : "";

  const useModelBtnHtml = isSelectable
    ? `<button type="button" class="btn-use-model" data-model="${escapeHtml(entry.id)}">Seleccionar en Kofu</button>`
    : "";

  let downloadBtnHtml = "";
  let progressBarHtml = "";
  if (isDownloadable && !isInstalled) {
    const activeDl = state.activeDownloads?.[entry.id];
    const isActiveDl = activeDl && (activeDl.state === "queued" || activeDl.state === "downloading");
    const pct = isActiveDl ? Math.max(0, Math.min(100, Math.round(Number(activeDl.progress_pct || 0)))) : 0;
    if (isActiveDl) {
      downloadBtnHtml = `<button type="button" class="btn-download-model model-link-btn" data-model="${escapeHtml(entry.id)}" data-downloading="true">Cancelar (${pct}%)</button>`;
    } else {
      downloadBtnHtml = `<button type="button" class="btn-download-model model-link-btn" data-model="${escapeHtml(entry.id)}">Descargar</button>`;
    }
    progressBarHtml = `
      <div class="model-dl-progress-wrap ${isActiveDl ? "" : "hidden"}" data-dl-progress="${escapeHtml(entry.id)}">
        <div class="model-dl-progress-head">
          <span>Descargando…</span>
          <span class="model-dl-pct">${pct}%</span>
        </div>
        <div class="usage-bar-track">
          <div class="usage-bar-fill fill-cyan" style="width: ${pct}%"></div>
        </div>
      </div>`;
  }

  const safeUrl = isSafeUrl(entry.url) ? entry.url : "";
  const linkLabel =
    entry.link_label ||
    (safeUrl.includes("ollama.com") ? "Ver en Ollama ↗" : "Hugging Face ↗");
  const linkClass = !useModelBtnHtml ? "model-link-btn primary" : "model-link-btn";
  const linkHtml = safeUrl
    ? `<a href="${escapeHtml(safeUrl)}" target="_blank" rel="noopener noreferrer" class="${linkClass}">${escapeHtml(linkLabel)}</a>`
    : "";

  return `
    <div class="model-card ${entry.featured ? "featured" : ""}">
      <div class="model-card-badges-row">
        <span class="model-card-badge ${badgeVariant}">${escapeHtml(entry.badge || entry.family || "MODELO")}</span>
        ${installedBadgeHtml}
      </div>
      <div class="model-card-header">
        <h4>${escapeHtml(entry.name || entry.id)}</h4>
        ${entry.size_label ? `<span class="model-size-tag">${escapeHtml(entry.size_label)}</span>` : ""}
      </div>
      <p class="model-card-desc">${escapeHtml(entry.description || "")}</p>
      ${metaPillsHtml}
      ${cmdHtml}
      ${progressBarHtml}
      <div class="model-card-actions">
        ${useModelBtnHtml}
        ${downloadBtnHtml}
        ${linkHtml}
      </div>
    </div>
  `;
}

function buildWorkflowCardHtml(wf) {
  const docType = wf.doc_type ?? (wf.format === "chat" ? "" : wf.format) ?? "";
  const model = wf.model ?? wf.recommended_model ?? "";
  const prompt = wf.prompt ?? wf.topic ?? "";
  const formatLabel =
    docType === "word"
      ? "Word (.docx)"
      : docType === "powerpoint"
      ? "PowerPoint (.pptx)"
      : "Chat Técnico";

  return `
    <div class="model-card workflow-card featured">
      <div class="model-card-badges-row">
        <span class="model-card-badge specialized">${escapeHtml(wf.badge || "FLUJO HUB")}</span>
        <span class="model-size-tag">${escapeHtml(formatLabel)}</span>
      </div>
      <div class="model-card-header">
        <h4>${escapeHtml(wf.title || "Flujo Kofu")}</h4>
      </div>
      <p class="model-card-desc">${escapeHtml(wf.description || "")}</p>
      <div class="model-meta-tags">
        ${model ? `<span class="model-meta-pill">Modelo: ${escapeHtml(model)}</span>` : ""}
        ${wf.template ? `<span class="model-meta-pill">${escapeHtml(wf.template.replace(/\.[^.]+$/, ""))}</span>` : ""}
      </div>
      <div class="model-card-actions">
        <button
          type="button"
          class="btn-use-workflow"
          data-prompt="${escapeHtml(prompt)}"
          data-type="${escapeHtml(docType)}"
          data-template="${escapeHtml(wf.template || "")}"
          data-model="${escapeHtml(model)}"
        >Usar flujo</button>
      </div>
    </div>
  `;
}

function renderModelsHub() {
  if (!dom.modelsModal) return;

  const query = state.hubSearchQuery || "";
  const installedList = state.availableModels || [];
  const models = Array.isArray(state.catalog?.models) ? state.catalog.models : BUILTIN_MODEL_CATALOG;
  const resources = Array.isArray(state.catalog?.resources)
    ? state.catalog.resources
    : Array.isArray(state.catalog?.hub_resources)
    ? state.catalog.hub_resources
    : BUILTIN_HUB_RESOURCES;
  const workflows = Array.isArray(state.catalog?.workflows) ? state.catalog.workflows : BUILTIN_HUB_WORKFLOWS;

  const allCombined = [...models, ...resources];

  const byTab = {
    shebxyd: [],
    ollama: [],
    specialized: [],
    huggingface: [],
    finetuning: []
  };

  allCombined.forEach((item) => {
    if (!matchesHubSearch(item, query)) return;
    const rawTab = String(item.tab || "ollama").toLowerCase();
    const targetTab = rawTab === "reasoning" ? "specialized" : rawTab;
    if (byTab[targetTab]) {
      byTab[targetTab].push(item);
    }
  });

  const filteredWorkflows = workflows.filter((wf) => matchesHubSearch(wf, query));

  const renderGrid = (gridEl, items, renderer, emptyMsg) => {
    if (!gridEl) return;
    if (!items || items.length === 0) {
      gridEl.innerHTML = `<div class="models-empty-state">${escapeHtml(emptyMsg)}</div>`;
      return;
    }
    gridEl.innerHTML = items.map(renderer).join("");
  };

  const emptySearchMsg = query
    ? `No hay coincidencias para "${query}" en esta categoría.`
    : "No hay entradas disponibles en esta categoría.";

  renderGrid(
    dom.gridShebxyd,
    byTab.shebxyd,
    (m) => buildModelOrResourceCardHtml(m, installedList),
    emptySearchMsg
  );
  renderGrid(
    dom.gridOllama,
    byTab.ollama,
    (m) => buildModelOrResourceCardHtml(m, installedList),
    emptySearchMsg
  );
  renderGrid(
    dom.gridSpecialized,
    byTab.specialized,
    (m) => buildModelOrResourceCardHtml(m, installedList),
    emptySearchMsg
  );
  renderGrid(
    dom.gridWorkflows,
    filteredWorkflows,
    (wf) => buildWorkflowCardHtml(wf),
    emptySearchMsg
  );
  renderGrid(
    dom.gridHuggingface,
    byTab.huggingface,
    (m) => buildModelOrResourceCardHtml(m, installedList),
    emptySearchMsg
  );
  renderGrid(
    dom.gridFinetuning,
    byTab.finetuning,
    (m) => buildModelOrResourceCardHtml(m, installedList),
    emptySearchMsg
  );

  const visibleCount =
    byTab.shebxyd.length +
    byTab.ollama.length +
    byTab.specialized.length +
    byTab.huggingface.length +
    byTab.finetuning.length +
    filteredWorkflows.length;

  if (dom.modelsCountBadge) {
    dom.modelsCountBadge.textContent = `${visibleCount} Modelos y Entradas`;
  }
}

function setModelDownloadButtonsState(modelId, downloading, label, pctOverride = null) {
  const pctMatch = typeof label === "string" ? label.match(/(\d+)\s*%/) : null;
  const pct = pctOverride != null
    ? Math.max(0, Math.min(100, Math.round(Number(pctOverride))))
    : pctMatch
      ? Math.max(0, Math.min(100, parseInt(pctMatch[1], 10)))
      : 0;

  if (dom.modelsModal) {
    dom.modelsModal.querySelectorAll(".btn-download-model").forEach((btn) => {
      if (btn.getAttribute("data-model") !== modelId) return;
      if (downloading) {
        btn.setAttribute("data-downloading", "true");
      } else {
        btn.removeAttribute("data-downloading");
      }
      btn.textContent = label;
    });
    dom.modelsModal.querySelectorAll(".model-dl-progress-wrap").forEach((wrap) => {
      if (wrap.getAttribute("data-dl-progress") !== modelId) return;
      wrap.classList.toggle("hidden", !downloading);
      const fill = wrap.querySelector(".usage-bar-fill");
      const pctEl = wrap.querySelector(".model-dl-pct");
      if (fill) fill.style.width = `${pct}%`;
      if (pctEl) pctEl.textContent = `${pct}%`;
    });
  }

  const globalBar = document.getElementById("global-download-bar");
  const globalLabel = document.getElementById("global-dl-label");
  const globalPct = document.getElementById("global-dl-pct");
  const globalFill = document.getElementById("global-dl-fill");
  if (globalBar) {
    globalBar.classList.toggle("hidden", !downloading);
    if (downloading) {
      if (globalLabel) globalLabel.textContent = `Descargando ${modelId}…`;
      if (globalPct) globalPct.textContent = `${pct}%`;
      if (globalFill) globalFill.style.width = `${pct}%`;
    }
  }
}

function stopModelDownloadPolling(modelId) {
  const existing = state.activeDownloads?.[modelId];
  if (existing?.timerId) {
    clearInterval(existing.timerId);
  }
  if (state.activeDownloads && modelId in state.activeDownloads) {
    delete state.activeDownloads[modelId];
  }
}

function initModelsModalDelegation() {
  if (!dom.modelsModal) return;

  dom.modelsModal.addEventListener("click", async (e) => {
    const copyBtn = e.target.closest(".copy-cmd-btn");
    if (copyBtn) {
      e.stopPropagation();
      const textToCopy = copyBtn.getAttribute("data-copy");
      if (!textToCopy) return;
      const originalLabel = copyBtn.dataset.originalLabel || copyBtn.textContent || "📋";
      copyBtn.dataset.originalLabel = originalLabel;

      try {
        await copyTextToClipboard(textToCopy);
        copyBtn.textContent = "✓ Copiado";
        copyBtn.classList.add("copied");
        setTimeout(() => {
          copyBtn.textContent = originalLabel;
          copyBtn.classList.remove("copied");
        }, 2000);
      } catch (_) {
        copyBtn.textContent = "Error";
        setTimeout(() => {
          copyBtn.textContent = originalLabel;
        }, 2000);
      }
      return;
    }

    const downloadBtn = e.target.closest(".btn-download-model");
    if (downloadBtn) {
      const modelId = downloadBtn.getAttribute("data-model");
      if (!modelId) return;

      const activeEntry = state.activeDownloads?.[modelId];
      const isDownloading =
        downloadBtn.getAttribute("data-downloading") === "true" ||
        activeEntry?.state === "queued" ||
        activeEntry?.state === "downloading";

      if (isDownloading) {
        stopModelDownloadPolling(modelId);
        setModelDownloadButtonsState(modelId, false, "Descargar");
        try {
          await fetch(`${API_BASE}/models/download/cancel`, {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ model_id: modelId })
          });
          showToast(`Descarga cancelada: ${modelId}`, "info");
        } catch (err) {
          showToast(`No se pudo cancelar la descarga: ${err?.message || err}`, "error");
        }
        return;
      }

      state.activeDownloads[modelId] = { state: "queued", progress_pct: 0, timerId: null };
      setModelDownloadButtonsState(modelId, true, "Cancelar (0%)");

      try {
        const startResp = await fetch(`${API_BASE}/models/download`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ model_id: modelId, provider: "auto" })
        });
        if (!startResp.ok) {
          const errBody = await startResp.json().catch(() => ({}));
          throw new Error(errBody.detail || errBody.error || `Error HTTP ${startResp.status}`);
        }

        let pollInFlight = false;
        const timerId = setInterval(async () => {
          if (pollInFlight || !state.activeDownloads[modelId]) return;
          pollInFlight = true;
          try {
            const stResp = await fetch(
              `${API_BASE}/models/download/status?model_id=${encodeURIComponent(modelId)}`,
              { signal: withTimeoutSignal(4000) }
            );
            if (!stResp.ok) return;
            const stPayload = await stResp.json();
            const dl = stPayload.download || stPayload;
            if (!dl || !dl.state) return;

            if (dl.state === "queued" || dl.state === "downloading") {
              if (state.activeDownloads[modelId]) {
                state.activeDownloads[modelId].state = dl.state;
                state.activeDownloads[modelId].progress_pct = dl.progress_pct || 0;
              }
              const pct = Math.max(0, Math.min(100, Math.round(Number(dl.progress_pct || 0))));
              setModelDownloadButtonsState(modelId, true, `Cancelar (${pct}%)`);
            } else if (dl.state === "completed") {
              stopModelDownloadPolling(modelId);
              showToast(`Modelo "${modelId}" descargado y listo.`, "success");
              await Promise.all([
                checkLocalEngineHealth(true, true),
                fetchModelsCatalog()
              ]);
              state.params.model = modelId;
              ensureModelOptionExists(modelId);
              if (dom.modelSelect) dom.modelSelect.value = state.params.model;
              saveStateToStorage();
              renderModelsHub();
            } else if (dl.state === "failed") {
              stopModelDownloadPolling(modelId);
              setModelDownloadButtonsState(modelId, false, "Descargar");
              showToast(dl.error || `Error al descargar "${modelId}".`, "error");
            } else if (dl.state === "cancelled") {
              stopModelDownloadPolling(modelId);
              setModelDownloadButtonsState(modelId, false, "Descargar");
            }
          } catch (_) {
            // Reintenta en el siguiente intervalo de 800 ms
          } finally {
            pollInFlight = false;
          }
        }, 800);

        if (state.activeDownloads[modelId]) {
          state.activeDownloads[modelId].timerId = timerId;
        } else {
          clearInterval(timerId);
        }
      } catch (err) {
        stopModelDownloadPolling(modelId);
        setModelDownloadButtonsState(modelId, false, "Descargar");
        showToast(err?.message || `No se pudo iniciar la descarga de "${modelId}".`, "error");
      }
      return;
    }

    const useModelBtn = e.target.closest(".btn-use-model");
    if (useModelBtn) {
      const modelName = useModelBtn.getAttribute("data-model");
      if (!modelName) return;
      if (!isModelInstalled(modelName, state.availableModels || [])) {
        const card = useModelBtn.closest(".model-card");
        const dlBtn = card?.querySelector(".btn-download-model");
        if (dlBtn) {
          showToast(`"${modelName}" no está descargado. Iniciando descarga…`, "info");
          dlBtn.click();
          return;
        }
      }
      state.params.model = modelName;
      ensureModelOptionExists(modelName);
      if (dom.modelSelect) dom.modelSelect.value = state.params.model;
      saveStateToStorage();
      closeModelsHub();
      showToast(`Modelo activo: ${state.params.model}`, "success");
      return;
    }

    const workflowBtn = e.target.closest(".btn-use-workflow");
    if (workflowBtn) {
      const prompt = workflowBtn.getAttribute("data-prompt") || "";
      const docType = workflowBtn.getAttribute("data-type") || "";
      const template = workflowBtn.getAttribute("data-template") || "";
      const model = workflowBtn.getAttribute("data-model") || "";

      applyComposerPreset({ prompt, docType, template, model });
      closeModelsHub();
      if (dom.promptInput) dom.promptInput.focus();
      showToast("Flujo cargado en el compositor.", "success");
    }
  });
}

/* ==========================================================================
   PARSER MARKDOWN SEGURO POR BLOQUES
   ========================================================================== */
function decodeHtmlEntities(str) {
  return String(str)
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&amp;/g, "&");
}

function renderInlineMarkdown(escapedText) {
  const placeholders = [];
  const stashToken = (html) => {
    const idx = placeholders.length;
    placeholders.push(html);
    return `\uE000KOFU_TOK_${idx}\uE000`;
  };
  const restoreTokens = (str) =>
    str.replace(/\uE000KOFU_TOK_(\d+)\uE000/g, (_, idx) => placeholders[Number(idx)] ?? "");

  const formatEmphasis = (str) => {
    let s = str.replace(/\*\*([^*\n]+?)\*\*/g, "<strong>$1</strong>");
    s = s.replace(/(^|[^*])\*([^*\n]+?)\*(?!\*)/g, "$1<em>$2</em>");
    return s;
  };

  let out = escapedText;
  // 1. Protect inline code spans first so *, **, and [text](url) inside code are untouched
  out = out.replace(/`([^`\n]+)`/g, (_, codeBody) =>
    stashToken(`<code class="inline-code">${codeBody}</code>`)
  );

  // 2. Protect [label](url) links before bold/italic so URLs with * or _ are never corrupted
  out = out.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (_, label, rawUrl) => {
    const decodedUrl = decodeHtmlEntities(rawUrl);
    if (!isSafeUrl(decodedUrl)) {
      return restoreTokens(formatEmphasis(label));
    }
    const safeLabel = restoreTokens(formatEmphasis(label));
    return stashToken(
      `<a href="${escapeHtml(decodedUrl)}" target="_blank" rel="noopener noreferrer">${safeLabel}</a>`
    );
  });

  // 3. Apply bold and italic to remaining text
  out = formatEmphasis(out);

  // 4. Restore stashed inline code and link tokens
  return restoreTokens(out);
}

function isMarkdownTableStart(lines, idx) {
  return (
    idx + 1 < lines.length &&
    lines[idx].includes("|") &&
    /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)+\|?\s*$/.test(lines[idx + 1])
  );
}

function renderMarkdown(rawText) {
  if (!rawText) return "";

  const { visibleText } = extractThinkingAndContent(rawText);
  if (!visibleText) return "";

  const lines = String(visibleText).replace(/\r\n/g, "\n").split("\n");
  const htmlBlocks = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];

    // Fenced code block
    const fenceMatch = line.match(/^\s*(`{3,})(.*)$/);
    if (fenceMatch) {
      const fence = fenceMatch[1];
      const info = (fenceMatch[2] || "").trim();
      const lang = info.split(/\s+/)[0] || "code";
      const closeRe = new RegExp(`^\\s*\`{${fence.length},}\\s*$`);
      const codeLines = [];
      i++;
      while (i < lines.length && !closeRe.test(lines[i])) {
        codeLines.push(lines[i]);
        i++;
      }
      if (i < lines.length) i++; // skip closing fence
      htmlBlocks.push(`
        <div class="code-block-wrapper">
          <div class="code-block-header">
            <span>${escapeHtml(lang)}</span>
            <button type="button" class="copy-code-btn">Copiar código</button>
          </div>
          <pre><code>${escapeHtml(codeLines.join("\n"))}</code></pre>
        </div>
      `);
      continue;
    }

    // Blank line
    if (!line.trim()) {
      i++;
      continue;
    }

    // Horizontal rule
    if (/^\s*(?:---|\*\*\*|___)\s*$/.test(line)) {
      htmlBlocks.push("<hr>");
      i++;
      continue;
    }

    // Headings (# to ####)
    const headingMatch = line.match(/^(#{1,4})\s+(.*)$/);
    if (headingMatch) {
      const level = headingMatch[1].length;
      htmlBlocks.push(`<h${level}>${renderInlineMarkdown(escapeHtml(headingMatch[2]))}</h${level}>`);
      i++;
      continue;
    }

    // Blockquote
    if (/^>\s?/.test(line)) {
      const quoteLines = [];
      while (i < lines.length && /^>\s?/.test(lines[i])) {
        quoteLines.push(renderInlineMarkdown(escapeHtml(lines[i].replace(/^>\s?/, ""))));
        i++;
      }
      htmlBlocks.push(`<blockquote><p>${quoteLines.join("<br>")}</p></blockquote>`);
      continue;
    }

    // Unordered list
    if (/^\s*[-*]\s+/.test(line)) {
      const items = [];
      while (i < lines.length && /^\s*[-*]\s+/.test(lines[i])) {
        items.push(`<li>${renderInlineMarkdown(escapeHtml(lines[i].replace(/^\s*[-*]\s+/, "")))}</li>`);
        i++;
      }
      htmlBlocks.push(`<ul>${items.join("")}</ul>`);
      continue;
    }

    // Ordered list
    if (/^\s*\d+\.\s+/.test(line)) {
      const items = [];
      while (i < lines.length && /^\s*\d+\.\s+/.test(lines[i])) {
        items.push(`<li>${renderInlineMarkdown(escapeHtml(lines[i].replace(/^\s*\d+\.\s+/, "")))}</li>`);
        i++;
      }
      htmlBlocks.push(`<ol>${items.join("")}</ol>`);
      continue;
    }

    // Markdown table
    if (isMarkdownTableStart(lines, i)) {
      const parseRow = (rowStr) =>
        rowStr
          .trim()
          .replace(/^\|/, "")
          .replace(/\|$/, "")
          .split("|")
          .map((c) => renderInlineMarkdown(escapeHtml(c.trim())));

      const headers = parseRow(line);
      i += 2; // skip header + separator
      const bodyRows = [];
      while (i < lines.length && lines[i].includes("|") && lines[i].trim() !== "") {
        bodyRows.push(parseRow(lines[i]));
        i++;
      }
      const thead = `<thead><tr>${headers.map((h) => `<th>${h}</th>`).join("")}</tr></thead>`;
      const tbody = `<tbody>${bodyRows
        .map((r) => `<tr>${headers.map((_, colIdx) => `<td>${r[colIdx] ?? ""}</td>`).join("")}</tr>`)
        .join("")}</tbody>`;
      htmlBlocks.push(`<table>${thead}${tbody}</table>`);
      continue;
    }

    // Paragraph (consume until blank line or next block construct)
    const paraLines = [];
    while (
      i < lines.length &&
      lines[i].trim() !== "" &&
      !/^\s*`{3,}/.test(lines[i]) &&
      !/^(#{1,4})\s+/.test(lines[i]) &&
      !/^>\s?/.test(lines[i]) &&
      !/^\s*[-*]\s+/.test(lines[i]) &&
      !/^\s*\d+\.\s+/.test(lines[i]) &&
      !/^\s*(?:---|\*\*\*|___)\s*$/.test(lines[i]) &&
      !isMarkdownTableStart(lines, i)
    ) {
      paraLines.push(renderInlineMarkdown(escapeHtml(lines[i])));
      i++;
    }
    if (paraLines.length === 0) {
      paraLines.push(renderInlineMarkdown(escapeHtml(lines[i])));
      i++;
    }
    htmlBlocks.push(`<p>${paraLines.join("<br>")}</p>`);
  }

  return htmlBlocks.join("");
}

function bindCodeBlockCopyButtons(container) {
  container.querySelectorAll(".copy-code-btn").forEach((btn) => {
    btn.onclick = async () => {
      const codeEl = btn.closest(".code-block-wrapper").querySelector("code");
      try {
        await copyTextToClipboard(codeEl.textContent);
        btn.textContent = "¡Copiado!";
        setTimeout(() => (btn.textContent = "Copiar código"), 1400);
      } catch (_) {
        showToast("No se pudo copiar el código.", "error");
      }
    };
  });
}

/* ==========================================================================
   TOASTS, VALIDACIÓN Y UTILIDADES
   ========================================================================== */
function showToast(message, type = "info") {
  if (!dom.toastContainer) return;
  const toast = document.createElement("div");
  toast.className = `toast toast-${type}`;
  toast.textContent = message;
  dom.toastContainer.appendChild(toast);
  setTimeout(() => {
    toast.remove();
  }, 3800);
}

function isSafeUrl(url) {
  if (typeof url !== "string" || !url.trim()) return false;
  const trimmed = url.trim();
  if (trimmed.startsWith("/") && !trimmed.startsWith("//")) return true;
  if (trimmed.startsWith("#")) return true;
  try {
    const parsed = new URL(trimmed, window.location.origin);
    return parsed.protocol === "http:" || parsed.protocol === "https:";
  } catch (_) {
    return false;
  }
}

function isValidConversation(c) {
  if (!c || typeof c !== "object") return false;
  if (typeof c.id !== "string" || !c.id) return false;
  if (typeof c.title !== "string") return false;
  if (!Array.isArray(c.messages)) return false;
  return c.messages.every(
    (m) =>
      m &&
      typeof m === "object" &&
      (m.role === "user" || m.role === "assistant") &&
      typeof m.content === "string"
  );
}

function sanitizeConversation(c) {
  return {
    id: String(c.id),
    title: String(c.title).slice(0, 120),
    createdAt: typeof c.createdAt === "number" ? c.createdAt : Date.now(),
    messages: c.messages.map((m) => {
      const clean = { role: m.role, content: m.content };
      if (m.downloadInfo && typeof m.downloadInfo === "object" && typeof m.downloadInfo.filename === "string") {
        clean.downloadInfo = {
          filename: m.downloadInfo.filename,
          filePath: typeof m.downloadInfo.filePath === "string" ? m.downloadInfo.filePath : m.downloadInfo.filename,
          format: typeof m.downloadInfo.format === "string" ? m.downloadInfo.format : undefined,
          isWord: Boolean(m.downloadInfo.isWord),
          isExcel: Boolean(m.downloadInfo.isExcel),
          url: isSafeUrl(m.downloadInfo.url) ? m.downloadInfo.url : ""
        };
      }
      return clean;
    })
  };
}

function updateTokenMetrics(count) {
  dom.metricTokens.textContent = `${count} tokens`;
}

function clearCurrentChat() {
  if (state.isGenerating) stopGeneration();
  const chat = getActiveConversation();
  if (!chat) return;
  chat.messages = [];
  saveStateToStorage();
  renderActiveConversation();
  showToast("Sesión limpiada.", "info");
}

function exportCurrentChatMarkdown() {
  const chat = getActiveConversation();
  if (!chat || chat.messages.length === 0) {
    showToast("No hay mensajes para exportar.", "warning");
    return;
  }

  const mdLines = [`# ${chat.title}\n`];
  chat.messages.forEach((m) => {
    const title = m.role === "user" ? "## Usuario" : `## Kofu AI (${state.params.model})`;
    mdLines.push(`${title}\n\n${m.content}\n`);
  });

  const safeTitle =
    (chat.title || "kofu_chat")
      .replace(/[/\\:*?"<>|\s]+/g, "_")
      .replace(/^_+|_+$/g, "") || "kofu_chat";
  downloadBlob(mdLines.join("\n"), `${safeTitle}.md`, "text/markdown");
}

function exportFullDatabaseJson() {
  const exportPayload = {
    theme: state.theme,
    params: { ...state.params, apiKey: "" },
    conversations: state.conversations,
    activeChatId: state.activeChatId
  };
  const data = JSON.stringify(exportPayload, null, 2);
  downloadBlob(data, `kofu_backup_${Date.now()}.json`, "application/json");
}

function importDatabaseJson(e) {
  const file = e.target.files?.[0];
  dom.fileImportJson.value = "";
  if (!file) return;

  const reader = new FileReader();
  reader.onload = (ev) => {
    try {
      const imported = JSON.parse(ev.target.result);
      if (!imported || !Array.isArray(imported.conversations)) {
        throw new Error("Estructura JSON inválida");
      }
      const valid = imported.conversations.filter(isValidConversation).map(sanitizeConversation);
      if (valid.length === 0 && imported.conversations.length > 0) {
        throw new Error("Ninguna conversación válida encontrada");
      }
      if (state.isGenerating) stopGeneration();
      state.conversations = valid;
      state.activeChatId = state.conversations[0]?.id || null;
      if (!state.activeChatId) {
        createNewConversation();
      } else {
        saveStateToStorage();
        renderChatList();
        renderActiveConversation();
      }
      showToast(`Se importaron ${valid.length} sesiones correctamente.`, "success");
    } catch (_) {
      showToast("El archivo JSON no tiene un formato de respaldo válido.", "error");
    }
  };
  reader.onerror = () => showToast("No se pudo leer el archivo JSON.", "error");
  reader.readAsText(file);
}

function withTimeoutSignal(ms) {
  if (typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function") {
    return AbortSignal.timeout(ms);
  }
  return undefined;
}

async function copyTextToClipboard(text) {
  const value = String(text ?? "");
  if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
    try {
      await navigator.clipboard.writeText(value);
      return;
    } catch (_) {
      // Fallback to execCommand below (e.g. non-HTTPS or PyWebView)
    }
  }
  const textarea = document.createElement("textarea");
  textarea.value = value;
  textarea.setAttribute("readonly", "");
  textarea.style.position = "fixed";
  textarea.style.top = "-9999px";
  textarea.style.left = "-9999px";
  document.body.appendChild(textarea);
  textarea.select();
  let ok = false;
  try {
    ok = document.execCommand("copy");
  } finally {
    textarea.remove();
  }
  if (!ok) {
    throw new Error("No se pudo copiar al portapapeles.");
  }
}

function trapModalFocus(e, backdrop) {
  const focusable = Array.from(
    backdrop.querySelectorAll(
      'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])'
    )
  ).filter((el) => el.offsetParent !== null && !el.closest("[hidden]"));

  if (focusable.length === 0) {
    e.preventDefault();
    return;
  }
  const first = focusable[0];
  const last = focusable[focusable.length - 1];
  if (e.shiftKey) {
    if (document.activeElement === first || !backdrop.contains(document.activeElement)) {
      e.preventDefault();
      last.focus();
    }
  } else if (document.activeElement === last || !backdrop.contains(document.activeElement)) {
    e.preventDefault();
    first.focus();
  }
}

function isNearBottom(threshold = 120) {
  if (!dom.chatViewport) return true;
  const { scrollHeight, scrollTop, clientHeight } = dom.chatViewport;
  return scrollHeight - scrollTop - clientHeight < threshold;
}

function downloadBlob(content, filename, mimeType) {
  const blob = new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  a.click();
  URL.revokeObjectURL(url);
}

function scrollToBottom() {
  dom.chatViewport.scrollTop = dom.chatViewport.scrollHeight;
}

function escapeHtml(str) {
  return String(str)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

/* ==========================================================================
   EXCEL NATIVO, VISOR & MINI-EDITOR OFFICE Y TARGETED PATCHING
   ========================================================================== */

function getTauriInvoke() {
  return window.__TAURI__?.core?.invoke || window.__TAURI__?.tauri?.invoke || null;
}

async function callOfficeBridgeApi(endpoint, httpPayload, tauriCommand, tauriArgs, signal) {
  let networkError = null;
  try {
    const resp = await fetch(`${API_BASE}${endpoint}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(httpPayload),
      signal
    });
    if (!resp.ok) {
      const errBody = await resp.json().catch(() => ({}));
      const error = new Error(errBody.detail || errBody.error || `Error HTTP ${resp.status}`);
      error.httpStatus = resp.status;
      error.detail = errBody.detail || errBody.error;
      throw error;
    }
    return await resp.json();
  } catch (err) {
    if (err.name === "AbortError" || err.httpStatus) throw err;
    networkError = err;
  }

  const invoke = getTauriInvoke();
  if (invoke && tauriCommand) {
    return await invoke(tauriCommand, tauriArgs || {});
  }
  throw networkError || new Error("No se pudo conectar al servicio Office.");
}

async function callLlmSingleTurn(prompt, systemPrompt, signal) {
  const effectiveSystem = systemPrompt || state.params.systemPrompt || "";
  if (state.params.engine === "ollama") {
    const endpoint = getOllamaEndpoint();
    const messages = [];
    if (effectiveSystem) messages.push({ role: "system", content: effectiveSystem });
    messages.push({ role: "user", content: prompt });

    const resp = await fetch(`${endpoint}/api/chat`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      signal,
      body: JSON.stringify({
        model: state.params.model,
        messages,
        stream: false,
        options: {
          temperature: Math.min(state.params.temperature, 0.4),
          top_p: state.params.topP,
          top_k: state.params.topK,
          repeat_penalty: state.params.repeatPenalty,
          num_ctx: state.params.numCtx
        }
      })
    });
    if (!resp.ok) {
      const error = new Error(`Ollama respondió con estado ${resp.status}`);
      error.httpStatus = resp.status;
      throw error;
    }
    const data = await resp.json();
    if (data?.error) throw new Error(String(data.error));
    return data?.message?.content || data?.response || "";
  }

  const payload = {
    message: prompt,
    model: state.params.model,
    modo: state.params.mode || "local",
    api_key: state.params.mode === "online" ? state.params.apiKey : undefined,
    direct: true,
    ...buildInferenceOptionsPayload(),
    system_prompt: effectiveSystem || undefined
  };

  try {
    const resp = await fetch(`${API_BASE}/chat`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      signal,
      body: JSON.stringify(payload)
    });
    if (!resp.ok) {
      const errBody = await resp.json().catch(() => ({}));
      const error = new Error(errBody.detail || errBody.error || `Error HTTP ${resp.status}`);
      error.httpStatus = resp.status;
      error.detail = errBody.detail || errBody.error;
      throw error;
    }
    const data = await resp.json();
    return data.response || "";
  } catch (err) {
    if (err.name === "AbortError" || err.httpStatus) throw err;
    const invoke = getTauriInvoke();
    if (invoke) {
      return await invoke("chat", {
        prompt,
        model: state.params.model,
        systemPrompt: effectiveSystem || null,
        temperature: Math.min(state.params.temperature, 0.4)
      });
    }
    throw err;
  }
}

function extractJsonObjectFromText(rawText) {
  const cleaned = String(rawText || "")
    .replace(/<think>[\s\S]*?<\/think>/gi, "")
    .trim();

  const candidates = [];
  const fenceMatch = cleaned.match(/```(?:json)?\s*([\s\S]*?)```/i);
  if (fenceMatch && fenceMatch[1]) {
    candidates.push(fenceMatch[1].trim());
  }
  candidates.push(cleaned);

  for (const cand of candidates) {
    try {
      const parsed = JSON.parse(cand);
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        return parsed;
      }
    } catch (_) {}
  }

  const firstBrace = cleaned.indexOf("{");
  if (firstBrace !== -1) {
    let depth = 0;
    let inString = false;
    let escapeNext = false;
    for (let i = firstBrace; i < cleaned.length; i++) {
      const ch = cleaned[i];
      if (escapeNext) {
        escapeNext = false;
        continue;
      }
      if (ch === "\\" && inString) {
        escapeNext = true;
        continue;
      }
      if (ch === '"') {
        inString = !inString;
        continue;
      }
      if (!inString) {
        if (ch === "{") depth++;
        else if (ch === "}") {
          depth--;
          if (depth === 0) {
            const slice = cleaned.slice(firstBrace, i + 1);
            try {
              const parsed = JSON.parse(slice);
              if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
                return parsed;
              }
            } catch (_) {}
            break;
          }
        }
      }
    }
  }
  throw new Error("La respuesta del modelo no contiene un objeto JSON válido.");
}

async function buildXlsxSnapshotFromPrompt(topic, sourceContent, signal) {
  try {
    const directParsed = JSON.parse(topic);
    if (directParsed && Array.isArray(directParsed.sheets)) {
      return normalizeXlsxSnapshot(directParsed, topic);
    }
  } catch (_) {}

  const systemPrompt =
    "Eres un generador experto de libros Excel (.xlsx) en JSON. " +
    "Devuelve ÚNICAMENTE un objeto JSON válido (sin texto adicional) con el esquema exacto:\n" +
    '{"title":"Título","sheets":[{"id":"sheet_0","name":"Hoja1","headers":["Col A","Col B","Total"],"rows":[["Item",10,"=B2*2"]],"formulas":{"C2":"=B2*2"}}]}\n' +
    "Usa números JSON para valores numéricos, fórmulas reales de Excel empezando por '=' y nombres de hoja de máximo 31 caracteres.";

  const userPrompt = [
    `Genera la estructura JSON de un libro Excel (.xlsx) para: ${topic}`,
    sourceContent ? `Datos de referencia:\n${sourceContent}` : ""
  ]
    .filter(Boolean)
    .join("\n\n");

  const rawReply = await callLlmSingleTurn(userPrompt, systemPrompt, signal);
  const parsed = extractJsonObjectFromText(rawReply);
  return normalizeXlsxSnapshot(parsed, topic);
}

function normalizeXlsxSnapshot(raw, fallbackTitle) {
  const sheetsRaw = Array.isArray(raw.sheets) && raw.sheets.length > 0
    ? raw.sheets
    : [{
        id: "sheet_0",
        name: "Resumen",
        headers: ["Concepto", "Valor"],
        rows: [[fallbackTitle || "Dato", 0]],
        formulas: null
      }];

  const sheets = sheetsRaw.map((s, idx) => {
    const headers = Array.isArray(s.headers) ? s.headers.map((h) => String(h ?? "")) : [];
    const rows = Array.isArray(s.rows)
      ? s.rows.map((r) => (Array.isArray(r) ? r : [r]))
      : [];
    const formulas =
      s.formulas && typeof s.formulas === "object" && !Array.isArray(s.formulas)
        ? s.formulas
        : null;
    return {
      id: typeof s.id === "string" && s.id.trim() ? s.id.trim() : `sheet_${idx}`,
      name: String(s.name || `Hoja${idx + 1}`).slice(0, 31),
      headers,
      rows,
      formulas
    };
  });

  return {
    title: typeof raw.title === "string" && raw.title.trim() ? raw.title.trim() : fallbackTitle,
    sheets
  };
}

function getOfficeTargetSchemaHint(format, elementData) {
  if (format === "pptx") {
    return '{"title": "...", "body": "...", "notes": "...", "image_path": null, "image_position": "right"}';
  }
  if (format === "xlsx") {
    return '{"name": "...", "headers": ["..."], "rows": [["..."]], "formulas": {"C2": "=B2*1.16"}}';
  }
  const kind = elementData?.kind || "paragraph";
  return `{"kind": "${kind}", "text": "...", "level": 1, "items": ["..."], "rows": [["..."]], "image_path": null, "caption": "..."}`;
}

async function handleOfficeTargetPatch(rawText, targets, extraSourceText, chat) {
  const target = targets[0];
  const assistantMsg = {
    role: "assistant",
    content: `Aplicando edición dirigida sobre **${target.label}** (\`${target.targetId}\`)...`
  };
  chat.messages.push(assistantMsg);
  const assistantRow = appendMessageToDom("assistant", assistantMsg.content, chat.messages.length - 1, true);
  const markdownContainer = assistantRow.querySelector(".markdown-body");
  const avatarEl = assistantRow.querySelector(".assistant-avatar");

  const controller = new AbortController();
  state.abortController = controller;
  const signal = controller.signal;

  try {
    const schemaHint = getOfficeTargetSchemaHint(target.format, target.elementData);
    const systemPrompt =
      `Eres un editor preciso de documentos Office (${(target.format || "").toUpperCase()}). ` +
      `Debes actualizar ÚNICAMENTE el elemento "${target.targetId}" siguiendo la instrucción del usuario. ` +
      `Devuelve ÚNICAMENTE un objeto JSON válido con los campos actualizados de ese único elemento (sin texto ni explicaciones fuera del JSON). ` +
      `Esquema de referencia: ${schemaHint}`;

    const prompt = [
      `Archivo: ${target.filePath}`,
      `Elemento objetivo (${target.label}, id="${target.targetId}"):`,
      JSON.stringify(target.elementData, null, 2),
      `Instrucción de cambio: ${rawText || "Mejora y refina el contenido manteniendo su estructura."}`,
      extraSourceText ? `Contexto adicional:\n${extraSourceText}` : ""
    ]
      .filter(Boolean)
      .join("\n\n");

    const llmReply = await callLlmSingleTurn(prompt, systemPrompt, signal);
    const patchObj = extractJsonObjectFromText(llmReply);
    delete patchObj.id;

    const patchResult = await callOfficeBridgeApi(
      "/office/patch",
      { path: target.filePath, target_id: target.targetId, patch: patchObj },
      "patch_office_element",
      { path: target.filePath, targetId: target.targetId, patch: patchObj },
      signal
    );

    const updatedSnapshot = patchResult.snapshot || null;
    const storedPath = patchResult.file_path || patchResult.path || target.filePath;
    const filename =
      patchResult.filename || storedPath.split(/[\\/]/).pop() || target.filePath;
    const rawDownloadUrl =
      patchResult.download_url || `/files/download/${encodeURIComponent(filename)}`;
    const downloadUrl =
      rawDownloadUrl.startsWith("/") && API_BASE
        ? `${API_BASE}${rawDownloadUrl}`
        : rawDownloadUrl;

    if (
      updatedSnapshot &&
      state.viewer.filePath &&
      (state.viewer.filePath === target.filePath ||
        state.viewer.filePath === storedPath ||
        state.viewer.filePath.split(/[\\/]/).pop() === filename)
    ) {
      state.viewer.snapshot = updatedSnapshot;
      state.viewer.filePath = storedPath;
      renderOfficeViewerBody();
      if (dom.officeViewerStatus) {
        dom.officeViewerStatus.textContent = `Parcheado ${target.targetId}`;
      }
    }

    assistantMsg.content =
      `✅ **Elemento \`${target.targetId}\` actualizado sin regenerar el resto del documento.**\n\n` +
      `- **Objetivo:** ${target.label}\n` +
      `- **Archivo:** \`${filename}\`\n\n` +
      `\`\`\`json\n${JSON.stringify(patchObj, null, 2)}\n\`\`\``;

    assistantMsg.downloadInfo = {
      url: downloadUrl,
      filename,
      filePath: storedPath,
      format: target.format,
      isWord: target.format === "docx",
      isExcel: target.format === "xlsx"
    };

    if (assistantRow.isConnected) {
      markdownContainer.innerHTML = renderMarkdown(assistantMsg.content);
      markdownContainer.insertAdjacentHTML("afterend", buildDownloadCardHtml(assistantMsg.downloadInfo));
      bindCodeBlockCopyButtons(assistantRow);
    }
    showToast(`Elemento ${target.targetId} actualizado.`, "success");
  } catch (err) {
    if (err.name === "AbortError") {
      assistantMsg.content += "\n\n*[Edición cancelada por el usuario]*";
    } else {
      const msg = err.detail || err.message || "Error aplicando parche al documento.";
      assistantMsg.content = `❌ **No se pudo aplicar el parche a \`${target.targetId}\`:** ${msg}`;
      if (assistantRow.isConnected) showToast(msg, "error");
    }
    if (assistantRow.isConnected) {
      markdownContainer.innerHTML = renderMarkdown(assistantMsg.content);
    }
  } finally {
    if (state.abortController === controller) {
      state.abortController = null;
      setGeneratingState(false);
    }
    if (assistantRow.isConnected) {
      avatarEl.classList.remove("assistant-Avatar-pulse");
    }
    saveStateToStorage();
    if (assistantRow.isConnected && isNearBottom()) {
      scrollToBottom();
    }
  }
}

function initOfficeViewerEvents() {
  if (dom.btnOfficeViewer) {
    dom.btnOfficeViewer.addEventListener("click", () => openOfficeViewer());
  }
  if (dom.closeOfficeViewerModal) {
    dom.closeOfficeViewerModal.addEventListener("click", closeOfficeViewer);
  }
  if (dom.officeViewerBackdrop) {
    dom.officeViewerBackdrop.addEventListener("click", (e) => {
      if (e.target === dom.officeViewerBackdrop) closeOfficeViewer();
    });
  }
  if (dom.btnViewerLoad) {
    dom.btnViewerLoad.addEventListener("click", () => {
      const targetPath = (dom.officeViewerPathInput?.value || "").trim();
      if (!targetPath) {
        showToast("Ingresa una ruta o nombre de archivo (.docx, .pptx, .xlsx).", "warning");
        return;
      }
      inspectOfficeFileInViewer(targetPath);
    });
  }
  if (dom.officeViewerPathInput) {
    dom.officeViewerPathInput.addEventListener("keydown", (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        dom.btnViewerLoad?.click();
      }
    });
  }
  if (dom.btnViewerSave) {
    dom.btnViewerSave.addEventListener("click", saveActiveViewerSnapshot);
  }
  if (dom.officeViewerImageInput) {
    dom.officeViewerImageInput.addEventListener("change", handleViewerImageSelected);
  }
  if (dom.messagesList) {
    dom.messagesList.addEventListener("click", (e) => {
      const openBtn = e.target.closest(".viewer-open-btn");
      if (openBtn) {
        const filePath = openBtn.getAttribute("data-file-path") || "";
        if (filePath) openOfficeViewer(filePath);
      }
    });
  }
}

function openOfficeViewer(filePath = "") {
  if (!dom.officeViewerBackdrop) return;
  openModal(dom.officeViewerBackdrop, dom.officeViewerPathInput || dom.closeOfficeViewerModal);
  if (filePath) {
    if (dom.officeViewerPathInput) dom.officeViewerPathInput.value = filePath;
    inspectOfficeFileInViewer(filePath);
  } else if (state.viewer.snapshot) {
    renderOfficeViewerBody();
  }
}

function closeOfficeViewer() {
  if (!dom.officeViewerBackdrop) return;
  closeModal(dom.officeViewerBackdrop);
}

async function inspectOfficeFileInViewer(filePath) {
  if (!filePath || state.viewer.isLoading) return;
  state.viewer.isLoading = true;
  if (dom.officeViewerStatus) dom.officeViewerStatus.textContent = "Inspeccionando...";
  if (dom.btnViewerSave) dom.btnViewerSave.disabled = true;
  if (dom.officeViewerBody) {
    dom.officeViewerBody.innerHTML =
      '<div class="office-viewer-empty">Cargando estructura del documento...</div>';
  }

  try {
    const resp = await callOfficeBridgeApi(
      "/office/inspect",
      { path: filePath, file_path: filePath },
      "inspect_office_file",
      { path: filePath }
    );
    const snapshot = resp?.snapshot ? resp.snapshot : resp;
    if (!snapshot || !snapshot.format) {
      throw new Error("Respuesta de inspección inválida.");
    }
    state.viewer.filePath = filePath;
    state.viewer.snapshot = snapshot;
    state.viewer.activeSheetIndex = 0;

    if (dom.officeViewerFormatBadge) {
      dom.officeViewerFormatBadge.textContent = snapshot.format.toUpperCase();
    }
    if (dom.officeViewerTitle) {
      dom.officeViewerTitle.textContent = snapshot.title || filePath.split(/[\\/]/).pop();
    }
    if (dom.officeViewerStatus) {
      dom.officeViewerStatus.textContent = "Cargado";
    }
    if (dom.btnViewerSave) {
      dom.btnViewerSave.disabled = false;
    }
    renderOfficeViewerBody();
  } catch (err) {
    if (dom.officeViewerStatus) dom.officeViewerStatus.textContent = "Error";
    if (dom.officeViewerBody) {
      dom.officeViewerBody.innerHTML = `<div class="office-viewer-empty">❌ ${escapeHtml(err.detail || err.message || "No se pudo inspeccionar el archivo.")}</div>`;
    }
    showToast(err.detail || err.message || "Error al inspeccionar el archivo.", "error");
  } finally {
    state.viewer.isLoading = false;
  }
}

async function saveActiveViewerSnapshot() {
  const snap = state.viewer.snapshot;
  const outputPath = (dom.officeViewerPathInput?.value || state.viewer.filePath || "").trim();
  if (!snap || !outputPath || state.viewer.isSaving) return;

  state.viewer.isSaving = true;
  if (dom.btnViewerSave) dom.btnViewerSave.disabled = true;
  if (dom.officeViewerStatus) dom.officeViewerStatus.textContent = "Guardando...";

  try {
    const resp = await callOfficeBridgeApi(
      "/office/save",
      { output_path: outputPath, snapshot: snap },
      "save_office_snapshot",
      { outputPath, snapshot: snap }
    );
    state.viewer.filePath = resp.file_path || resp.path || outputPath;
    if (dom.officeViewerPathInput) dom.officeViewerPathInput.value = state.viewer.filePath;
    if (dom.officeViewerStatus) dom.officeViewerStatus.textContent = "Guardado ✓";
    showToast("Documento guardado correctamente.", "success");
  } catch (err) {
    if (dom.officeViewerStatus) dom.officeViewerStatus.textContent = "Error al guardar";
    showToast(err.detail || err.message || "No se pudo guardar el documento.", "error");
  } finally {
    state.viewer.isSaving = false;
    if (dom.btnViewerSave) dom.btnViewerSave.disabled = false;
  }
}

function resolvePreviewImageUrl(imagePath) {
  if (!imagePath) return "";
  const raw = String(imagePath).trim();
  if (!raw) return "";
  if (
    raw.startsWith("blob:") ||
    raw.startsWith("data:") ||
    raw.startsWith("http://") ||
    raw.startsWith("https://") ||
    raw.startsWith("/office/preview-asset/")
  ) {
    return raw;
  }
  const basename = raw.split(/[\\/]/).pop();
  if (!basename) return "";
  return `${API_BASE}/office/preview-asset/${encodeURIComponent(basename)}`;
}

function colIndexToExcelLetters(colIdx) {
  let n = colIdx + 1;
  let letters = "";
  while (n > 0) {
    const rem = (n - 1) % 26;
    letters = String.fromCharCode(65 + rem) + letters;
    n = Math.floor((n - 1) / 26);
  }
  return letters;
}

function addOfficeTargetToContext(targetId) {
  const snap = state.viewer.snapshot;
  if (!snap || !state.viewer.filePath) return;

  let elementData = null;
  let label = targetId;

  if (snap.format === "pptx") {
    const idx = (snap.slides || []).findIndex((s) => s.id === targetId);
    if (idx !== -1) {
      elementData = JSON.parse(JSON.stringify(snap.slides[idx]));
      label = `Slide ${idx + 1}: ${elementData.title || targetId}`;
    }
  } else if (snap.format === "docx") {
    const idx = (snap.blocks || []).findIndex((b) => b.id === targetId);
    if (idx !== -1) {
      elementData = JSON.parse(JSON.stringify(snap.blocks[idx]));
      const snippet = (elementData.text || elementData.caption || targetId).slice(0, 28);
      label = `Docx (${elementData.kind}): ${snippet}`;
    }
  } else if (snap.format === "xlsx") {
    const idx = (snap.sheets || []).findIndex((s) => s.id === targetId);
    if (idx !== -1) {
      elementData = JSON.parse(JSON.stringify(snap.sheets[idx]));
      label = `Hoja: ${elementData.name || targetId}`;
    }
  }

  if (!elementData) return;

  state.attachments = state.attachments.filter(
    (a) => !(a.kind === "office-target" && a.filePath === state.viewer.filePath && a.targetId === targetId)
  );
  state.attachments.push({
    kind: "office-target",
    name: label,
    uploading: false,
    filePath: state.viewer.filePath,
    format: snap.format,
    targetId,
    label,
    elementData
  });
  renderAttachmentChips();
  updateSendButtonState();
  closeOfficeViewer();
  if (dom.promptInput) dom.promptInput.focus();
  showToast(`"${label}" agregado al contexto del chat.`, "success");
}

function triggerViewerImagePicker(kind, index) {
  state.viewer.pendingImageTarget = { kind, index };
  if (dom.officeViewerImageInput) {
    dom.officeViewerImageInput.value = "";
    dom.officeViewerImageInput.click();
  }
}

async function handleViewerImageSelected(e) {
  const file = e.target.files?.[0];
  const pending = state.viewer.pendingImageTarget;
  state.viewer.pendingImageTarget = null;
  if (!file || !pending || !state.viewer.snapshot) return;

  if (file.size > 15 * 1024 * 1024) {
    showToast("La imagen excede el máximo de 15 MB.", "error");
    return;
  }

  try {
    let savedPath = "";
    const base64Data = await new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(String(reader.result || ""));
      reader.onerror = () => reject(new Error("Error leyendo imagen local."));
      reader.readAsDataURL(file);
    });

    const uploadResp = await fetch(`${API_BASE}/office/upload-asset`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ filename: file.name, data_base64: base64Data })
    }).catch(() => null);

    if (uploadResp && uploadResp.ok) {
      const data = await uploadResp.json();
      savedPath = data.path || "";
    } else {
      const formData = new FormData();
      formData.append("file", file);
      const fallbackResp = await fetch(`${API_BASE}/files/upload`, {
        method: "POST",
        body: formData
      });
      if (!fallbackResp.ok) {
        const errBody = await fallbackResp.json().catch(() => ({}));
        throw new Error(errBody.detail || errBody.error || "No se pudo subir la imagen seleccionada.");
      }
      const fallbackData = await fallbackResp.json();
      savedPath = fallbackData.stored_path || "";
    }

    if (!savedPath) throw new Error("No se recibió la ruta de la imagen.");

    if (pending.kind === "pptx" && state.viewer.snapshot.slides?.[pending.index]) {
      state.viewer.snapshot.slides[pending.index].image_path = savedPath;
      if (!state.viewer.snapshot.slides[pending.index].image_position) {
        state.viewer.snapshot.slides[pending.index].image_position = "right";
      }
    } else if (pending.kind === "docx" && state.viewer.snapshot.blocks?.[pending.index]) {
      state.viewer.snapshot.blocks[pending.index].image_path = savedPath;
    }
    renderOfficeViewerBody();
    showToast(`Imagen "${file.name}" asignada.`, "success");
  } catch (err) {
    showToast(err.message || "Error cargando imagen.", "error");
  }
}

function renderOfficeViewerBody() {
  const container = dom.officeViewerBody;
  const snap = state.viewer.snapshot;
  if (!container) return;

  if (!snap) {
    container.innerHTML =
      '<div class="office-viewer-empty">Sin documento cargado.</div>';
    return;
  }

  container.innerHTML = "";

  const metaBar = document.createElement("div");
  metaBar.className = "office-viewer-doc-meta";
  metaBar.innerHTML = `<span class="format-label">Título del documento:</span>`;
  const titleInput = document.createElement("input");
  titleInput.type = "text";
  titleInput.className = "text-input";
  titleInput.value = snap.title || "";
  titleInput.addEventListener("input", (ev) => {
    snap.title = ev.target.value;
    if (dom.officeViewerTitle) dom.officeViewerTitle.textContent = snap.title || "Documento";
  });
  metaBar.appendChild(titleInput);
  container.appendChild(metaBar);

  if (snap.format === "pptx") {
    renderPptxViewerEditor(container, snap);
  } else if (snap.format === "docx") {
    renderDocxViewerEditor(container, snap);
  } else if (snap.format === "xlsx") {
    renderXlsxViewerEditor(container, snap);
  }
}

function renderPptxViewerEditor(container, snap) {
  const list = document.createElement("div");
  list.className = "pptx-deck-list";
  const slides = Array.isArray(snap.slides) ? snap.slides : (snap.slides = []);

  slides.forEach((slide, idx) => {
    const card = document.createElement("div");
    card.className = "pptx-slide-card";

    const header = document.createElement("div");
    header.className = "pptx-slide-header";
    header.innerHTML = `<span class="pptx-slide-badge">Slide ${idx + 1} • ${escapeHtml(slide.id)}</span>`;
    const addCtxBtn = document.createElement("button");
    addCtxBtn.type = "button";
    addCtxBtn.className = "btn-add-context";
    addCtxBtn.textContent = "Agregar al contexto";
    addCtxBtn.addEventListener("click", () => addOfficeTargetToContext(slide.id));
    header.appendChild(addCtxBtn);
    card.appendChild(header);

    const canvas = document.createElement("div");
    canvas.className = "pptx-slide-canvas";

    const slideTitleInput = document.createElement("input");
    slideTitleInput.type = "text";
    slideTitleInput.className = "text-input pptx-slide-title-input";
    slideTitleInput.placeholder = "Título de la diapositiva";
    slideTitleInput.value = slide.title || "";
    slideTitleInput.addEventListener("input", (e) => {
      slide.title = e.target.value;
    });
    canvas.appendChild(slideTitleInput);

    const bodyArea = document.createElement("textarea");
    bodyArea.className = "text-input pptx-slide-body-input";
    bodyArea.placeholder = "Contenido de la diapositiva...";
    bodyArea.value = slide.body || "";
    bodyArea.addEventListener("input", (e) => {
      slide.body = e.target.value;
    });
    canvas.appendChild(bodyArea);

    const mediaPane = document.createElement("div");
    mediaPane.className = "pptx-slide-media-pane";
    const previewUrl = resolvePreviewImageUrl(slide.image_path);
    if (previewUrl) {
      const img = document.createElement("img");
      img.className = "office-preview-img";
      img.src = previewUrl;
      img.alt = `Imagen Slide ${idx + 1}`;
      img.onerror = () => {
        img.style.display = "none";
      };
      mediaPane.appendChild(img);
    } else {
      const placeholder = document.createElement("div");
      placeholder.style.cssText = "font-size:12px;color:var(--text-muted);margin:auto;text-align:center;";
      placeholder.textContent = "Sin imagen adjunta";
      mediaPane.appendChild(placeholder);
    }

    const imgControls = document.createElement("div");
    imgControls.className = "office-image-controls";

    const pickBtn = document.createElement("button");
    pickBtn.type = "button";
    pickBtn.className = "office-mini-btn";
    pickBtn.textContent = "Elegir imagen";
    pickBtn.addEventListener("click", () => triggerViewerImagePicker("pptx", idx));
    imgControls.appendChild(pickBtn);

    if (slide.image_path) {
      const clearBtn = document.createElement("button");
      clearBtn.type = "button";
      clearBtn.className = "office-mini-btn";
      clearBtn.textContent = "Quitar";
      clearBtn.addEventListener("click", () => {
        slide.image_path = null;
        renderOfficeViewerBody();
      });
      imgControls.appendChild(clearBtn);
    }

    const posSelect = document.createElement("select");
    posSelect.className = "format-select";
    ["right", "left", "center"].forEach((pos) => {
      const opt = document.createElement("option");
      opt.value = pos;
      opt.textContent = pos;
      if ((slide.image_position || "right") === pos) opt.selected = true;
      posSelect.appendChild(opt);
    });
    posSelect.addEventListener("change", (e) => {
      slide.image_position = e.target.value;
    });
    imgControls.appendChild(posSelect);
    mediaPane.appendChild(imgControls);
    canvas.appendChild(mediaPane);
    card.appendChild(canvas);

    const notesRow = document.createElement("div");
    notesRow.className = "pptx-slide-notes-row";
    notesRow.innerHTML = `<label>Notas del presentador</label>`;
    const notesArea = document.createElement("textarea");
    notesArea.className = "text-input";
    notesArea.rows = 2;
    notesArea.placeholder = "Notas opcionales...";
    notesArea.value = slide.notes || "";
    notesArea.addEventListener("input", (e) => {
      slide.notes = e.target.value || null;
    });
    notesRow.appendChild(notesArea);
    card.appendChild(notesRow);

    list.appendChild(card);
  });

  container.appendChild(list);
}

function renderDocxViewerEditor(container, snap) {
  const list = document.createElement("div");
  list.className = "docx-blocks-list";
  const blocks = Array.isArray(snap.blocks) ? snap.blocks : (snap.blocks = []);

  blocks.forEach((blk, idx) => {
    const card = document.createElement("div");
    card.className = "docx-block-card";

    const header = document.createElement("div");
    header.className = "docx-block-header";
    header.innerHTML = `
      <div class="docx-block-meta">
        <span class="docx-kind-badge">${escapeHtml(blk.kind || "paragraph")}</span>
        <span class="pptx-slide-badge">${escapeHtml(blk.id)}</span>
      </div>
    `;
    const addCtxBtn = document.createElement("button");
    addCtxBtn.type = "button";
    addCtxBtn.className = "btn-add-context";
    addCtxBtn.textContent = "Agregar al contexto";
    addCtxBtn.addEventListener("click", () => addOfficeTargetToContext(blk.id));
    header.appendChild(addCtxBtn);
    card.appendChild(header);

    if (blk.kind === "heading") {
      const row = document.createElement("div");
      row.style.cssText = "display:flex;gap:8px;align-items:center;";
      const lvl = document.createElement("select");
      lvl.className = "format-select";
      [1, 2, 3, 4].forEach((n) => {
        const opt = document.createElement("option");
        opt.value = String(n);
        opt.textContent = `H${n}`;
        if (Number(blk.level || 1) === n) opt.selected = true;
        lvl.appendChild(opt);
      });
      lvl.addEventListener("change", (e) => {
        blk.level = parseInt(e.target.value, 10) || 1;
      });
      const txt = document.createElement("input");
      txt.type = "text";
      txt.className = "text-input";
      txt.value = blk.text || "";
      txt.addEventListener("input", (e) => {
        blk.text = e.target.value;
      });
      row.appendChild(lvl);
      row.appendChild(txt);
      card.appendChild(row);
    } else if (blk.kind === "bullets") {
      const area = document.createElement("textarea");
      area.className = "text-input";
      area.rows = Math.max(3, (blk.items || []).length);
      area.placeholder = "Un elemento por línea...";
      area.value = (blk.items || []).join("\n");
      area.addEventListener("input", (e) => {
        blk.items = e.target.value.split(/\r?\n/).filter((l) => l.trim().length > 0);
      });
      card.appendChild(area);
    } else if (blk.kind === "table") {
      const table = document.createElement("table");
      table.className = "docx-table-editor";
      const rows = Array.isArray(blk.rows) ? blk.rows : (blk.rows = [[""]]);
      rows.forEach((rowArr, rIdx) => {
        const tr = document.createElement("tr");
        rowArr.forEach((cellVal, cIdx) => {
          const td = document.createElement("td");
          const inp = document.createElement("input");
          inp.type = "text";
          inp.value = String(cellVal ?? "");
          inp.addEventListener("input", (e) => {
            blk.rows[rIdx][cIdx] = e.target.value;
          });
          td.appendChild(inp);
          tr.appendChild(td);
        });
        table.appendChild(tr);
      });
      card.appendChild(table);
    } else if (blk.kind === "image") {
      const previewUrl = resolvePreviewImageUrl(blk.image_path);
      if (previewUrl) {
        const img = document.createElement("img");
        img.className = "office-preview-img";
        img.src = previewUrl;
        img.alt = blk.caption || `Imagen ${idx + 1}`;
        img.onerror = () => {
          img.style.display = "none";
        };
        card.appendChild(img);
      }
      const controls = document.createElement("div");
      controls.className = "office-image-controls";
      const pickBtn = document.createElement("button");
      pickBtn.type = "button";
      pickBtn.className = "office-mini-btn";
      pickBtn.textContent = "Elegir imagen";
      pickBtn.addEventListener("click", () => triggerViewerImagePicker("docx", idx));
      controls.appendChild(pickBtn);
      card.appendChild(controls);

      const capInput = document.createElement("input");
      capInput.type = "text";
      capInput.className = "text-input";
      capInput.placeholder = "Pie de imagen (caption)...";
      capInput.value = blk.caption || "";
      capInput.addEventListener("input", (e) => {
        blk.caption = e.target.value || null;
      });
      card.appendChild(capInput);
    } else {
      const area = document.createElement("textarea");
      area.className = "text-input";
      area.rows = 3;
      area.value = blk.text || "";
      area.addEventListener("input", (e) => {
        blk.text = e.target.value;
      });
      card.appendChild(area);
    }

    list.appendChild(card);
  });

  container.appendChild(list);
}

function renderXlsxViewerEditor(container, snap) {
  const wrap = document.createElement("div");
  wrap.className = "xlsx-viewer-container";

  const sheets = Array.isArray(snap.sheets) && snap.sheets.length > 0
    ? snap.sheets
    : (snap.sheets = [{ id: "sheet_0", name: "Hoja1", headers: ["A", "B"], rows: [["", ""]], formulas: null }]);
  if (state.viewer.activeSheetIndex >= sheets.length) {
    state.viewer.activeSheetIndex = 0;
  }

  const tabsBar = document.createElement("div");
  tabsBar.className = "xlsx-sheet-tabs";
  sheets.forEach((sh, idx) => {
    const tabBtn = document.createElement("button");
    tabBtn.type = "button";
    tabBtn.className = `xlsx-sheet-tab ${idx === state.viewer.activeSheetIndex ? "active" : ""}`;
    tabBtn.textContent = sh.name || `Hoja${idx + 1}`;
    tabBtn.addEventListener("click", () => {
      state.viewer.activeSheetIndex = idx;
      renderOfficeViewerBody();
    });
    tabsBar.appendChild(tabBtn);
  });

  const addSheetBtn = document.createElement("button");
  addSheetBtn.type = "button";
  addSheetBtn.className = "office-mini-btn";
  addSheetBtn.textContent = "+ Hoja";
  addSheetBtn.addEventListener("click", () => {
    const idx = sheets.length;
    sheets.push({
      id: `sheet_${idx}`,
      name: `Hoja${idx + 1}`,
      headers: ["Columna 1", "Columna 2"],
      rows: [["", ""]],
      formulas: null
    });
    state.viewer.activeSheetIndex = idx;
    renderOfficeViewerBody();
  });
  tabsBar.appendChild(addSheetBtn);
  wrap.appendChild(tabsBar);

  const activeSheet = sheets[state.viewer.activeSheetIndex];
  const headers = Array.isArray(activeSheet.headers) ? activeSheet.headers : (activeSheet.headers = []);
  const rows = Array.isArray(activeSheet.rows) ? activeSheet.rows : (activeSheet.rows = []);
  const colCount = Math.max(
    headers.length,
    rows.reduce((m, r) => Math.max(m, Array.isArray(r) ? r.length : 0), 0),
    1
  );
  while (headers.length < colCount) headers.push(`Col ${headers.length + 1}`);
  rows.forEach((r) => {
    while (r.length < colCount) r.push("");
  });

  const sheetToolbar = document.createElement("div");
  sheetToolbar.className = "xlsx-sheet-toolbar";
  const leftTools = document.createElement("div");
  leftTools.className = "xlsx-sheet-toolbar-left";
  const nameInput = document.createElement("input");
  nameInput.type = "text";
  nameInput.className = "text-input";
  nameInput.style.width = "180px";
  nameInput.value = activeSheet.name || "";
  nameInput.addEventListener("input", (e) => {
    activeSheet.name = e.target.value.slice(0, 31);
    const activeTab = tabsBar.querySelectorAll(".xlsx-sheet-tab")[state.viewer.activeSheetIndex];
    if (activeTab) activeTab.textContent = activeSheet.name || `Hoja${state.viewer.activeSheetIndex + 1}`;
  });
  leftTools.appendChild(nameInput);

  const addRowBtn = document.createElement("button");
  addRowBtn.type = "button";
  addRowBtn.className = "office-mini-btn";
  addRowBtn.textContent = "+ Fila";
  addRowBtn.addEventListener("click", () => {
    rows.push(new Array(colCount).fill(""));
    renderOfficeViewerBody();
  });
  leftTools.appendChild(addRowBtn);

  const addColBtn = document.createElement("button");
  addColBtn.type = "button";
  addColBtn.className = "office-mini-btn";
  addColBtn.textContent = "+ Columna";
  addColBtn.addEventListener("click", () => {
    headers.push(`Col ${headers.length + 1}`);
    rows.forEach((r) => r.push(""));
    renderOfficeViewerBody();
  });
  leftTools.appendChild(addColBtn);

  const rightTools = document.createElement("div");
  rightTools.className = "xlsx-sheet-toolbar-right";
  const addCtxBtn = document.createElement("button");
  addCtxBtn.type = "button";
  addCtxBtn.className = "btn-add-context";
  addCtxBtn.textContent = "Agregar al contexto";
  addCtxBtn.addEventListener("click", () => addOfficeTargetToContext(activeSheet.id));
  rightTools.appendChild(addCtxBtn);

  sheetToolbar.appendChild(leftTools);
  sheetToolbar.appendChild(rightTools);
  wrap.appendChild(sheetToolbar);

  const gridWrap = document.createElement("div");
  gridWrap.className = "xlsx-grid-wrapper";
  const table = document.createElement("table");
  table.className = "xlsx-grid-table";

  const thead = document.createElement("thead");
  const headTr = document.createElement("tr");
  const cornerTh = document.createElement("th");
  cornerTh.className = "xlsx-row-num";
  cornerTh.textContent = "#";
  headTr.appendChild(cornerTh);

  headers.forEach((h, cIdx) => {
    const th = document.createElement("th");
    const inp = document.createElement("input");
    inp.type = "text";
    inp.className = "xlsx-header-input";
    inp.value = String(h ?? "");
    inp.addEventListener("input", (e) => {
      headers[cIdx] = e.target.value;
    });
    th.appendChild(inp);
    headTr.appendChild(th);
  });
  thead.appendChild(headTr);
  table.appendChild(thead);

  const tbody = document.createElement("tbody");
  const rowOffset = headers.length > 0 ? 2 : 1;
  rows.forEach((rowArr, rIdx) => {
    const tr = document.createElement("tr");
    const numTd = document.createElement("td");
    numTd.className = "xlsx-row-num";
    numTd.textContent = String(rIdx + 1);
    tr.appendChild(numTd);

    for (let cIdx = 0; cIdx < colCount; cIdx++) {
      const td = document.createElement("td");
      const a1 = `${colIndexToExcelLetters(cIdx)}${rIdx + rowOffset}`;
      const formulaVal = activeSheet.formulas?.[a1];
      const rawVal = formulaVal !== undefined ? formulaVal : rowArr[cIdx];
      const inp = document.createElement("input");
      inp.type = "text";
      const strVal = rawVal === null || rawVal === undefined ? "" : String(rawVal);
      inp.className = `xlsx-cell-input ${strVal.startsWith("=") ? "is-formula" : ""}`;
      inp.value = strVal;
      inp.title = a1;
      inp.addEventListener("input", (e) => {
        const nextStr = e.target.value;
        const isFormula = nextStr.startsWith("=");
        inp.classList.toggle("is-formula", isFormula);
        if (isFormula) {
          rowArr[cIdx] = nextStr;
          if (!activeSheet.formulas || typeof activeSheet.formulas !== "object") {
            activeSheet.formulas = {};
          }
          activeSheet.formulas[a1] = nextStr;
        } else {
          if (activeSheet.formulas && a1 in activeSheet.formulas) {
            delete activeSheet.formulas[a1];
          }
          const trimmed = nextStr.trim();
          const num = Number(trimmed);
          rowArr[cIdx] = trimmed !== "" && Number.isFinite(num) ? num : nextStr;
        }
      });
      td.appendChild(inp);
      tr.appendChild(td);
    }
    tbody.appendChild(tr);
  });
  table.appendChild(tbody);
  gridWrap.appendChild(table);
  wrap.appendChild(gridWrap);
  container.appendChild(wrap);
}

/* ==========================================================================
   KOFU AI v1.6 — PANEL DE USO (RAM / TOKENS / ARCHIVO) Y OPCIONES DE DOC
   ========================================================================== */
(function initKofuV16Studio() {
  let usagePollTimer = null;

  function fmtBytesShort(bytes) {
    const n = Number(bytes) || 0;
    if (n >= 1048576) return `${(n / 1048576).toFixed(1)} MB`;
    if (n >= 1024) return `${Math.round(n / 1024)} KB`;
    return `${n} B`;
  }

  function pct(part, total) {
    if (!total || total <= 0) return 0;
    return Math.min(100, Math.max(0, (part / total) * 100));
  }

  async function refreshHeroAndDocOptions() {
    try {
      const modelChip = document.getElementById("hero-model-chip");
      if (modelChip && state?.params?.model) {
        modelChip.textContent = `Modelo: ${state.params.model}`;
      }
      const res = await fetch(`${API_BASE}/doc/options`);
      if (res.ok) {
        const data = await res.json();
        const styleSelect = document.getElementById("writing-style-select");
        if (styleSelect && Array.isArray(data.styles) && data.styles.length > 0) {
          const prev = styleSelect.value || "auto";
          const opts = ['<option value="auto">Auto (detectar)</option>'];
          for (const st of data.styles) {
            opts.push(`<option value="${escapeHtml(st.id)}">${escapeHtml(st.label)} (${escapeHtml((st.format || "").toUpperCase())})</option>`);
          }
          styleSelect.innerHTML = opts.join("");
          styleSelect.value = prev;
        }
      }
    } catch (_) {
      // Keep built-in fallback options when backend is offline.
    }
  }

  async function refreshUsageAndArchive() {
    try {
      const [usageRes, archRes] = await Promise.all([
        fetch(`${API_BASE}/usage`),
        fetch(`${API_BASE}/archive`)
      ]);
      if (usageRes.ok) {
        const u = await usageRes.json();
        const mem = u.memory || {};
        const tok = u.tokens || {};
        const sysTotal = Number(mem.system_total_mb) || 0;
        const sysUsed = Number(mem.system_used_mb) || 0;
        const procRss = Number(mem.process_rss_mb) || 0;
        const llamaRss = mem.llama_server_rss_mb != null ? Number(mem.llama_server_rss_mb) : null;

        const rssVal = document.getElementById("usage-rss-val");
        const rssBar = document.getElementById("usage-rss-bar");
        if (rssVal) rssVal.textContent = `${Math.round(procRss)} MB`;
        if (rssBar) rssBar.style.width = `${Math.max(2, pct(procRss, sysTotal))}%`;

        const llamaVal = document.getElementById("usage-llama-val");
        const llamaBar = document.getElementById("usage-llama-bar");
        if (llamaVal) llamaVal.textContent = llamaRss != null ? `${Math.round(llamaRss)} MB` : "No activo";
        if (llamaBar) llamaBar.style.width = llamaRss != null ? `${Math.max(2, pct(llamaRss, sysTotal))}%` : "0%";

        const sysVal = document.getElementById("usage-sys-val");
        const sysBar = document.getElementById("usage-sys-bar");
        if (sysVal) sysVal.textContent = `${Math.round(sysUsed)} / ${Math.round(sysTotal)} MB`;
        if (sysBar) sysBar.style.width = `${pct(sysUsed, sysTotal)}%`;

        const setText = (id, val) => {
          const el = document.getElementById(id);
          if (el) el.textContent = val;
        };
        setText("usage-tok-in", String(tok.prompt_tokens || 0));
        setText("usage-tok-out", String(tok.completion_tokens || 0));
        setText("usage-tok-total", String(tok.total_tokens || 0));
        setText("usage-tok-tps", `${Number(tok.last_tps || 0).toFixed(1)} tok/s`);
        setText("usage-rag-docs", String(u.rag_docs || 0));
        setText("usage-engine-name", u.active_engine || "none");
        if (u.output_dir) {
          setText("usage-output-dir", u.output_dir);
          setText("hero-output-chip", `Salida: ${u.output_dir}`);
        }
        const pillLabel = document.getElementById("usage-pill-label");
        if (pillLabel && procRss > 0) {
          const totalRam = Math.round(procRss + (llamaRss || 0));
          pillLabel.textContent = `${totalRam} MB`;
        }
      }
      if (archRes.ok) {
        const a = await archRes.json();
        const listEl = document.getElementById("usage-archive-list");
        if (listEl) {
          const files = Array.isArray(a.files) ? a.files : [];
          if (files.length === 0) {
            listEl.innerHTML = '<div class="usage-archive-empty">Aún no hay documentos generados en output/.</div>';
          } else {
            listEl.innerHTML = files.slice(0, 30).map((f) => (
              `<div class="usage-archive-row"><span class="usage-archive-name" title="${escapeHtml(f.name)}">${escapeHtml(f.name)}</span><span class="usage-archive-meta">${escapeHtml((f.format || "").toUpperCase())} · ${fmtBytesShort(f.size_bytes)}</span></div>`
            )).join("");
          }
        }
      }
    } catch (_) {
      // Ignore transient network errors when server is starting.
    }
  }

  function wireStudio() {
    const openBtn = document.getElementById("btn-open-usage");
    const closeBtn = document.getElementById("closeUsageModal");
    const modal = document.getElementById("usage-modal");

    const openModal = () => {
      if (!modal) return;
      modal.classList.remove("hidden");
      refreshUsageAndArchive();
      if (usagePollTimer) clearInterval(usagePollTimer);
      usagePollTimer = setInterval(refreshUsageAndArchive, 4000);
    };
    const closeModal = () => {
      if (!modal) return;
      modal.classList.add("hidden");
      if (usagePollTimer) {
        clearInterval(usagePollTimer);
        usagePollTimer = null;
      }
    };

    if (openBtn) openBtn.addEventListener("click", openModal);
    if (closeBtn) closeBtn.addEventListener("click", closeModal);
    if (modal) {
      modal.addEventListener("click", (ev) => {
        if (ev.target === modal) closeModal();
      });
    }
    document.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape" && modal && !modal.classList.contains("hidden")) {
        closeModal();
      }
    });

    const modelSelect = document.getElementById("model-select");
    if (modelSelect) {
      modelSelect.addEventListener("change", () => {
        const chip = document.getElementById("hero-model-chip");
        if (chip) chip.textContent = `Modelo: ${modelSelect.value}`;
      });
    }

    refreshHeroAndDocOptions();
    refreshUsageAndArchive();
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", wireStudio);
  } else {
    wireStudio();
  }
})();
