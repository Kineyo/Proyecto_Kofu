/**
 * Kofu AI v1.5 // Frontend Controller
 * Interfaz moderna con soporte completo para:
 * - Generación ofimática nativa Word (.docx) y PowerPoint (.pptx) con SSE + fallback JSON
 * - Ingesta documental real vía POST /files/upload
 * - Hub de Plantillas y Hub de Modelos Qwen 2.5
 * - Parser Markdown seguro por bloques, toasts y modales accesibles
 */

const API_BASE =
  window.location.origin && window.location.origin !== "null"
    ? window.location.origin
    : "http://127.0.0.1:8000";
const STORAGE_KEY = "kofu_local_workspace_v1";
const MAX_UPLOAD_BYTES = 25 * 1024 * 1024; // 25 MB
const MAX_TEXT_READ_BYTES = 2 * 1024 * 1024; // 2 MB

const DEFAULT_PARAMS = {
  engine: "kofu",
  model: "qwen2.5:7b",
  endpoint: "http://localhost:11434",
  systemPrompt:
    "Eres Kofu AI, un redactor académico y asistente ofimático profesional. Generas contenidos exhaustivos, estructurados y con excelente sintaxis en español.",
  mode: "local",
  apiKey: "",
  temperature: 0.7,
  topP: 0.9,
  topK: 40,
  repeatPenalty: 1.1,
  numCtx: 4096
};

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
  lastFocusedElement: null,
  confirmCallback: null
};

const dom = {};

document.addEventListener("DOMContentLoaded", async () => {
  cacheDomElements();
  loadStateFromStorage();
  applyTheme(state.theme);
  syncInspectorInputs();
  bindEvents();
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

  await Promise.all([
    checkLocalEngineHealth(true, false),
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
  dom.closeModelsModal = document.getElementById("closeModelsModal");

  dom.confirmModalBackdrop = document.getElementById("confirmModalBackdrop");
  dom.confirmModalTitle = document.getElementById("confirmModalTitle");
  dom.confirmModalMessage = document.getElementById("confirmModalMessage");
  dom.closeConfirmModal = document.getElementById("closeConfirmModal");
  dom.confirmModalCancel = document.getElementById("confirmModalCancel");
  dom.confirmModalOk = document.getElementById("confirmModalOk");

  dom.toastContainer = document.getElementById("toast-container");
}

function loadStateFromStorage() {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return;
    const parsed = JSON.parse(raw);
    if (parsed.theme === "light" || parsed.theme === "dark") {
      state.theme = parsed.theme;
    }
    if (parsed.params && typeof parsed.params === "object") {
      state.params = { ...DEFAULT_PARAMS, ...parsed.params };
    }
    if (Array.isArray(parsed.conversations)) {
      state.conversations = parsed.conversations.filter(isValidConversation);
    }
    if (typeof parsed.activeChatId === "string") {
      state.activeChatId = parsed.activeChatId;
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
    showToast("Almacenamiento local lleno. Se recomienda exportar y limpiar sesiones antiguas.", "warning");
  }
}

const SUN_ICON_PATH =
  "M12 7a5 5 0 1 0 0 10 5 5 0 0 0 0-10zm0-5h2v3h-2V2zm0 17h2v3h-2v-3zM2 11h3v2H2v-2zm17 0h3v2h-3v-2zM4.22 5.64l1.41-1.41 2.12 2.12-1.41 1.41-2.12-2.12zm12.02 12.02l1.41-1.41 2.12 2.12-1.41 1.41-2.12-2.12zm1.41-12.02l2.12-2.12 1.41 1.41-2.12 2.12-1.41-1.41zM5.64 17.66l2.12-2.12 1.41 1.41-2.12 2.12-1.41-1.41z";
const MOON_ICON_PATH =
  "M12 3a9 9 0 1 0 9 9c0-.46-.04-.92-.1-1.36a5.389 5.389 0 0 1-4.4 2.26 5.403 5.403 0 0 1-3.14-9.8c-.44-.06-.9-.1-1.36-.1z";

function applyTheme(theme) {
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

  saveStateToStorage();
}

function getOllamaEndpoint() {
  const raw = (state.params.endpoint || DEFAULT_PARAMS.endpoint).trim().replace(/\/+$/, "");
  if (!/^https?:\/\//i.test(raw)) {
    return `http://${raw}`;
  }
  return raw;
}

function syncInspectorInputs() {
  if (dom.engineSelect) dom.engineSelect.value = state.params.engine || "kofu";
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
  if (dom.inputEndpoint) dom.inputEndpoint.value = state.params.endpoint;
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
  const exists = Array.from(dom.modelSelect.options).some((o) => o.value === modelName);
  if (!exists) {
    const opt = document.createElement("option");
    opt.value = modelName;
    opt.textContent = modelName;
    dom.modelSelect.appendChild(opt);
  }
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
    dom.inspectorPanel.classList.toggle("collapsed");
  });

  dom.btnCloseInspector.addEventListener("click", () => {
    dom.inspectorPanel.classList.add("collapsed");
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
    state.params.engine = e.target.value;
    saveStateToStorage();
    checkLocalEngineHealth(true, false);
  });

  dom.modelSelect.addEventListener("change", (e) => {
    state.params.model = e.target.value;
    saveStateToStorage();
  });

  dom.btnRefreshModels.addEventListener("click", () => {
    checkLocalEngineHealth(true, true);
    showToast("Sincronizando modelos locales...", "info");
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
    dom.inspectorPanel.classList.add("collapsed");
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
    dom.templateWrapper.classList.toggle("hidden", !docType);
    updateTemplateDropdown();
  });

  // Sugerencias de la pantalla de bienvenida
  document.querySelectorAll(".suggestion-card").forEach((card) => {
    card.addEventListener("click", () => {
      const promptText = card.getAttribute("data-prompt");
      const docType = card.getAttribute("data-type") || "";
      const template = card.getAttribute("data-template") || "";

      dom.docTypeSelect.value = docType;
      dom.templateWrapper.classList.toggle("hidden", !docType);
      updateTemplateDropdown();

      if (template && dom.templateSelect) {
        const keywords = template.toLowerCase().split(/\s+/).filter((w) => w.length > 2);
        Array.from(dom.templateSelect.options).forEach((opt) => {
          const val = opt.value.toLowerCase();
          if (val && (val.includes(template.toLowerCase()) || keywords.some((k) => val.includes(k)))) {
            opt.selected = true;
          }
        });
      }

      dom.promptInput.value = promptText;
      autoResizeTextarea();
      updateSendButtonState();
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
        try {
          await fetch(`${API_BASE}/system/shutdown`, { method: "POST" });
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

  initCopyButtons();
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
  const safeUrl = isSafeUrl(downloadInfo.url) ? downloadInfo.url : null;
  const safeFilename = escapeHtml(downloadInfo.filename);
  const subtitle = isWord ? "Documento Word (.docx)" : "Presentación PowerPoint (.pptx)";

  const actionHtml = safeUrl
    ? `<a href="${escapeHtml(safeUrl)}" download="${safeFilename}" class="download-action-btn">Descargar</a>`
    : `<span class="download-action-btn expired" title="Enlace temporal expirado">Expirado</span>`;

  return `
    <div class="download-card">
      <div class="download-card-content">
        <div class="download-icon" aria-hidden="true">${isWord ? "📄" : "📊"}</div>
        <div class="download-meta">
          <span class="download-title">${safeFilename}</span>
          <span class="download-subtitle">${subtitle}</span>
        </div>
      </div>
      ${actionHtml}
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
        <div class="assistant-avatar ${isStreaming ? "assistant-Avatar-pulse" : ""}" aria-hidden="true">✦</div>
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
      try {
        await navigator.clipboard.writeText(content);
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
      showToast(`"${file.name}" excede el límite de 25 MB.`, "error");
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
        body: formData
      });

      if (!resp.ok) {
        const err = await resp.json().catch(() => ({}));
        throw new Error(err.detail || `Error HTTP ${resp.status}`);
      }

      const data = await resp.json();
      attachmentEntry.uploading = false;
      attachmentEntry.content = data.text_content || "";
      attachmentEntry.storedPath = data.stored_path || "";
      showToast(`Archivo "${file.name}" procesado.`, "success");
    } catch (err) {
      const idx = state.attachments.indexOf(attachmentEntry);
      if (idx !== -1) state.attachments.splice(idx, 1);
      showToast(`No se pudo procesar "${file.name}": ${err.message}`, "error");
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
    chip.className = "attachment-chip";
    const statusLabel = item.uploading ? " (procesando...)" : "";
    chip.innerHTML = `
      <span>📎 ${escapeHtml(item.name)}${escapeHtml(statusLabel)}</span>
      <button type="button" class="attachment-remove" title="Quitar" aria-label="Quitar ${escapeHtml(item.name)}">✕</button>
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
   ENVÍO, INFERENCIA Y GENERACIÓN OFIMÁTICA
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

  let attachedText = "";
  if (state.attachments.length > 0) {
    attachedText = state.attachments
      .map((a) => `[Archivo: ${a.name}]\n${a.content}`)
      .join("\n\n");
    state.attachments = [];
    renderAttachmentChips();
  }

  let composedPrompt = rawText;
  if (attachedText) {
    composedPrompt = `${rawText}\n\n${attachedText}`.trim();
  }

  if (chat.messages.length === 0) {
    const prefix = docType === "word" ? "Doc: " : docType === "powerpoint" ? "PPT: " : "";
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

  if (docType === "word" || docType === "powerpoint") {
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

async function handleOfficeGeneration(docType, topic, template, sourceContent, chat) {
  const isWord = docType === "word";
  const baseEndpoint = isWord ? "/office/word" : "/office/powerpoint";
  const cleanTopic = topic || (isWord ? "Documento_Kofu" : "Presentacion_Kofu");
  const safeName = cleanTopic.substring(0, 28).replace(/[^a-zA-Z0-9_-]/g, "_");
  const filename = isWord ? `Kofu_${safeName}.docx` : `Kofu_${safeName}.pptx`;

  const assistantMsg = {
    role: "assistant",
    content: `Generando ${isWord ? "Documento Word (.docx)" : "Presentación PowerPoint (.pptx)"} con Kofu...\n*Modelo:* \`${state.params.model}\` ${template ? `• *Plantilla:* \`${template}\`` : ""}`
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
    const labelEl = progressEl.querySelector(".office-progress-label");
    const pctEl = progressEl.querySelector(".office-progress-pct");
    const fillEl = progressEl.querySelector(".office-progress-fill");
    if (labelEl && label) labelEl.textContent = label;
    if (pctEl) pctEl.textContent = `${pct}%`;
    if (fillEl) fillEl.style.width = `${Math.max(0, Math.min(100, pct))}%`;
  };

  state.abortController = new AbortController();
  const signal = state.abortController.signal;

  const body = {
    topic: cleanTopic,
    filename,
    template: template || undefined,
    style: isWord ? "professional" : undefined,
    theme: isWord ? undefined : "professional",
    modo: state.params.mode || "local",
    model: state.params.model,
    api_key: state.params.mode === "online" ? state.params.apiKey : undefined,
    source_content: sourceContent || undefined,
    ...buildInferenceOptionsPayload()
  };

  try {
    let resultData = null;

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
        const err = await streamResp.json().catch(() => ({}));
        throw new Error(err.detail || "Fallo en la generación ofimática.");
      }

      setProgress(35, "Generando estructura y contenido...");
      const jsonResp = await fetch(`${API_BASE}${baseEndpoint}`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(body),
        signal
      });

      if (!jsonResp.ok) {
        const err = await jsonResp.json().catch(() => ({}));
        throw new Error(err.detail || "Fallo en la generación ofimática.");
      }
      resultData = await jsonResp.json();
    }

    setProgress(100, "Documento listo");
    progressEl.remove();

    const finalFilename = resultData.filename || filename;
    const downloadUrl =
      resultData.download_url ||
      `${API_BASE}/files/download/${encodeURIComponent(finalFilename)}`;
    const backupSaved = Boolean(resultData.backup_saved);

    assistantMsg.content =
      `✅ **${isWord ? "Documento Word (.docx)" : "Presentación PowerPoint (.pptx)"} generado con éxito.**\n\n` +
      `- **Tema:** ${cleanTopic}\n` +
      (template ? `- **Plantilla aplicada:** \`${template.replace(/\.[^.]+$/, "")}\`\n` : "") +
      (backupSaved ? `- **Copia de seguridad:** Guardada en la carpeta \`/archivos\`\n` : "");

    assistantMsg.downloadInfo = { url: downloadUrl, filename: finalFilename, isWord };
    markdownContainer.innerHTML = renderMarkdown(assistantMsg.content);
    markdownContainer.insertAdjacentHTML("afterend", buildDownloadCardHtml(assistantMsg.downloadInfo));
  } catch (err) {
    progressEl.remove();
    if (err.name === "AbortError") {
      assistantMsg.content += "\n\n*[Generación cancelada por el usuario]*";
    } else {
      assistantMsg.content = `❌ **Error al generar el documento:** ${err.message}\n\nVerificar que Ollama esté iniciado o elegir otro modelo en el selector superior.`;
    }
    markdownContainer.innerHTML = renderMarkdown(assistantMsg.content);
  } finally {
    state.abortController = null;
    avatarEl.classList.remove("assistant-Avatar-pulse");
    setGeneratingState(false);
    saveStateToStorage();
    scrollToBottom();
  }
}

async function consumeOfficeSseStream(resp, onProgress) {
  const reader = resp.body.getReader();
  const decoder = new TextDecoder("utf-8");
  let buffer = "";
  let finalResult = null;

  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });

    const events = buffer.split("\n\n");
    buffer = events.pop() || "";

    for (const evt of events) {
      const dataLines = evt
        .split("\n")
        .filter((l) => l.startsWith("data:"))
        .map((l) => l.slice(5).trim());
      if (dataLines.length === 0) continue;

      const rawJson = dataLines.join("\n");
      try {
        const parsed = JSON.parse(rawJson);
        if (parsed.type === "error" || parsed.error) {
          throw new Error(parsed.detail || parsed.error || "Error en la generación ofimática.");
        }
        if (parsed.type === "progress" || typeof parsed.percent === "number" || typeof parsed.progress === "number") {
          onProgress(parsed.percent ?? parsed.progress ?? 50, parsed.message || "Procesando...");
        }
        if (parsed.type === "done" && parsed.result) {
          finalResult = parsed.result;
        } else if (parsed.done || parsed.download_url || parsed.filename) {
          finalResult = parsed;
        }
      } catch (e) {
        if (e.message && !e.message.includes("JSON")) throw e;
      }
    }
  }

  if (!finalResult) {
    throw new Error("El flujo SSE finalizó sin datos del documento.");
  }
  return finalResult;
}

async function handleChatGeneration(prompt, chat) {
  const assistantMsg = { role: "assistant", content: "" };
  chat.messages.push(assistantMsg);
  const assistantRow = appendMessageToDom("assistant", "Pensando...", chat.messages.length - 1, true);
  const markdownContainer = assistantRow.querySelector(".markdown-body");
  const avatarEl = assistantRow.querySelector(".assistant-avatar");

  const startTime = performance.now();
  let generatedTokens = 0;

  state.abortController = new AbortController();
  const signal = state.abortController.signal;

  try {
    if (state.params.engine === "simulator") {
      await streamOfflineSimulator(
        prompt,
        (chunk) => {
          assistantMsg.content += chunk;
          generatedTokens++;
          updateLiveStreamUI(markdownContainer, assistantMsg.content, startTime, generatedTokens);
        },
        signal
      );
    } else if (state.params.engine === "ollama") {
      await streamOllamaDirect(
        prompt,
        (chunk) => {
          assistantMsg.content += chunk;
          generatedTokens++;
          updateLiveStreamUI(markdownContainer, assistantMsg.content, startTime, generatedTokens);
        },
        signal
      );
      dom.metricTokens.textContent = `${Math.ceil(assistantMsg.content.length / 4)} tokens`;
    } else {
      const resp = await fetch(`${API_BASE}/chat`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        signal,
        body: JSON.stringify({
          message: prompt,
          model: state.params.model,
          modo: state.params.mode || "local",
          api_key: state.params.mode === "online" ? state.params.apiKey : undefined,
          show_thinking: false,
          ...buildInferenceOptionsPayload()
        })
      });

      if (!resp.ok) {
        const err = await resp.json().catch(() => ({}));
        throw new Error(err.detail || "Error al comunicarse con el motor local.");
      }

      const data = await resp.json();
      assistantMsg.content = data.response || "";
      markdownContainer.innerHTML = renderMarkdown(assistantMsg.content);
      const elapsedSec = Math.max((performance.now() - startTime) / 1000, 0.1);
      const tokEst = Math.ceil(assistantMsg.content.length / 4);
      dom.metricTps.textContent = `${(tokEst / elapsedSec).toFixed(1)} tok/s`;
      dom.metricTokens.textContent = `${tokEst} tokens`;
    }
  } catch (err) {
    if (err.name === "AbortError") {
      assistantMsg.content += "\n\n*[Generación detenida por el usuario]*";
    } else {
      assistantMsg.content += `\n\n> ⚠️ **Aviso de conexión:** ${err.message || "No se pudo completar la inferencia."} Verificar el modelo \`${state.params.model}\` o elegir otro en **Modelos & Hub**.`;
    }
    markdownContainer.innerHTML = renderMarkdown(assistantMsg.content);
  } finally {
    state.abortController = null;
    avatarEl.classList.remove("assistant-Avatar-pulse");
    bindCodeBlockCopyButtons(assistantRow);
    setGeneratingState(false);
    saveStateToStorage();
    scrollToBottom();
  }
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
    throw new Error(`Ollama respondió con estado ${resp.status}`);
  }

  const reader = resp.body.getReader();
  const decoder = new TextDecoder("utf-8");
  let buffer = "";

  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });
    const lines = buffer.split("\n");
    buffer = lines.pop() || "";

    for (const line of lines) {
      if (!line.trim()) continue;
      try {
        const obj = JSON.parse(line);
        const text = obj.message?.content || "";
        if (text) onChunk(text);
      } catch (_) {}
    }
  }
}

function updateLiveStreamUI(container, fullText, startTime, tokenCount) {
  container.innerHTML = renderMarkdown(fullText);
  const elapsedSec = Math.max((performance.now() - startTime) / 1000, 0.1);
  const tps = (tokenCount / elapsedSec).toFixed(1);
  dom.metricTps.textContent = `${tps} tok/s`;
  scrollToBottom();
}

async function streamOfflineSimulator(userPrompt, onChunk, signal) {
  const sampleResponse = [
    "### Kofu AI // Modo Offline Activo\n\n",
    "Instrucción procesada localmente con el motor simulado.\n\n",
    "```bash\n",
    "# Comandos rápidos para ejecutar modelos Qwen recomendados:\n",
    "ollama run qwen2.5:7b       # Recomendado principal\n",
    "ollama run qwen2.5-coder:7b # Especializado en código y ofimática\n",
    "```\n\n",
    "- **Estado:** 100% Offline y seguro.\n",
    "- **Generador Ofimático:** Elegir *Documento Word* o *Presentación* en la barra inferior para compilar archivos nativos OpenXML."
  ].join("");

  const tokens = sampleResponse.match(/.{1,4}/gs) || [];
  for (const tok of tokens) {
    if (signal.aborted) {
      const abortErr = new Error("AbortError");
      abortErr.name = "AbortError";
      throw abortErr;
    }
    await new Promise((r) => setTimeout(r, 16));
    onChunk(tok);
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
   SINCRONIZACIÓN CON BACKEND (Modelos, Salud y Plantillas)
   ========================================================================== */
function findPreferredModel(models) {
  if (!models || models.length === 0) return "qwen2.5:7b";
  const qwen =
    models.find((m) => m.toLowerCase().includes("qwen2.5:7b")) ||
    models.find((m) => m.toLowerCase().includes("qwen2.5-coder:7b")) ||
    models.find((m) => m.toLowerCase().includes("qwen2.5-coder")) ||
    models.find((m) => m.toLowerCase().includes("qwen2.5:14b")) ||
    models.find((m) => m.toLowerCase().includes("qwen2.5:3b")) ||
    models.find((m) => m.toLowerCase().includes("qwen2.5")) ||
    models.find((m) => m.toLowerCase().includes("qwen"));
  return qwen || models[0];
}

const SHEBXYD_MODELS = [
  { value: "hf.co/shebxyd/kofu-gemma4-edge", label: "shebxyd/kofu-gemma4-edge (Kofu Gemma 4)" },
  { value: "hf.co/shebxyd/kofu-v2-edge", label: "shebxyd/kofu-v2-edge (Kofu v2 Edge)" },
  { value: "hf.co/shebxyd/kofu-2b-edge", label: "shebxyd/kofu-2b-edge (Kofu 2B Edge)" },
  { value: "hf.co/shebxyd/aura-1b-edge", label: "shebxyd/aura-1b-edge (Aura 1B ES)" },
  { value: "hf.co/shebxyd/Kaze-4.7B-A530M-MIT", label: "shebxyd/Kaze-4.7B-A530M-MIT (Kaze MoE)" },
  { value: "hf.co/shebxyd/Kaze-Phi4-MoE-MIT", label: "shebxyd/Kaze-Phi4-MoE-MIT (Kaze Phi-4 MoE)" },
  { value: "hf.co/shebxyd/Qwen3.5-2B-Pentest-Local-GGUF", label: "shebxyd/Qwen3.5-2B-Pentest-Local-GGUF" }
];

function populateModelDropdown(models) {
  if (!Array.isArray(models) || models.length === 0) return;
  dom.modelSelect.innerHTML = "";

  const localGroup = document.createElement("optgroup");
  localGroup.label = "Modelos Locales (Ollama)";
  models.forEach((m) => {
    const opt = document.createElement("option");
    opt.value = m;
    const lower = m.toLowerCase();
    if (lower.includes("shebxyd") || lower.includes("kofu") || lower.includes("aura") || lower.includes("kaze")) {
      opt.textContent = `✦ ${m} (shebxyd)`;
    } else if (lower.includes("qwen")) {
      opt.textContent = `⭐ ${m} (Recomendado)`;
    } else {
      opt.textContent = m;
    }
    localGroup.appendChild(opt);
  });
  dom.modelSelect.appendChild(localGroup);

  const missingShebxyd = SHEBXYD_MODELS.filter(
    (sm) => !models.some((m) => m.toLowerCase() === sm.value.toLowerCase())
  );
  if (missingShebxyd.length > 0) {
    const hfGroup = document.createElement("optgroup");
    hfGroup.label = "Modelos Enfocados";
    missingShebxyd.forEach((sm) => {
      const opt = document.createElement("option");
      opt.value = sm.value;
      opt.textContent = sm.label;
      hfGroup.appendChild(opt);
    });
    dom.modelSelect.appendChild(hfGroup);
  }

  if (!state.params.model) {
    state.params.model = findPreferredModel(models);
  }
  ensureModelOptionExists(state.params.model);
  dom.modelSelect.value = state.params.model;
  saveStateToStorage();
}

async function checkLocalEngineHealth(populateModels = false, forceRefresh = false) {
  try {
    const res = await fetch(`${API_BASE}/health`, { signal: AbortSignal.timeout(2500) });
    if (res.ok) {
      const data = await res.json();
      dom.statusDot.className = "status-dot online";
      dom.statusText.textContent = `Kofu v${data.version || "1.5"} Online`;

      let models = Array.isArray(data.ollama_modelos_instalados)
        ? data.ollama_modelos_instalados
        : [];

      if (forceRefresh) {
        const mRes = await fetch(`${API_BASE}/ollama/models`).catch(() => null);
        if (mRes && mRes.ok) {
          const mData = await mRes.json();
          models = mData.models || models;
        }
      }

      state.availableModels = models;
      if (populateModels && models.length > 0) {
        populateModelDropdown(models);
      }
      return;
    }
  } catch (_) {}

  // Fallback directo a Ollama usando el endpoint configurado
  try {
    const endpoint = getOllamaEndpoint();
    const res = await fetch(`${endpoint}/api/tags`, { signal: AbortSignal.timeout(1500) });
    if (res.ok) {
      const data = await res.json();
      dom.statusDot.className = "status-dot online";
      dom.statusText.textContent = "Ollama Directo";
      if (populateModels && Array.isArray(data.models) && data.models.length > 0) {
        const names = data.models.map((m) => m.name);
        state.availableModels = names;
        populateModelDropdown(names);
      }
      return;
    }
  } catch (_) {}

  dom.statusDot.className = "status-dot";
  dom.statusText.textContent = "Servidor no detectado";
}

async function loadTemplates() {
  try {
    const res = await fetch(`${API_BASE}/templates`);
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
   HUBS: PLANTILLAS, MODELOS QWEN Y MODALES ACCESIBLES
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
    const res = await fetch(`${API_BASE}/templates/packages`);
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
    card.innerHTML = `
      <div class="pack-card-header">
        <span class="pack-card-icon" aria-hidden="true">${escapeHtml(p.icon || "📦")}</span>
        <span class="pack-card-badge">${escapeHtml(p.templates_count || 6)} Plantillas</span>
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
  openModal(dom.modelsModalBackdrop, dom.closeModelsModal);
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

function initCopyButtons() {
  document.querySelectorAll(".copy-cmd-btn").forEach((btn) => {
    btn.dataset.originalLabel = btn.textContent || "📋";
    btn.setAttribute("aria-label", `Copiar comando ${btn.getAttribute("data-copy") || ""}`);
    btn.addEventListener("click", async (e) => {
      e.stopPropagation();
      const textToCopy = btn.getAttribute("data-copy");
      if (!textToCopy) return;

      try {
        await navigator.clipboard.writeText(textToCopy);
        btn.textContent = "✓ Copiado";
        btn.classList.add("copied");
        setTimeout(() => {
          btn.textContent = btn.dataset.originalLabel || "📋";
          btn.classList.remove("copied");
        }, 2000);
      } catch (_) {
        btn.textContent = "Error";
        setTimeout(() => {
          btn.textContent = btn.dataset.originalLabel || "📋";
        }, 2000);
      }
    });
  });

  document.querySelectorAll(".btn-use-model").forEach((btn) => {
    btn.addEventListener("click", () => {
      const modelName = btn.getAttribute("data-model");
      if (!modelName) return;
      state.params.model = modelName;
      ensureModelOptionExists(modelName);
      if (dom.modelSelect) dom.modelSelect.value = modelName;
      saveStateToStorage();
      closeModelsHub();
      showToast(`Modelo activo: ${modelName}`, "success");
    });
  });
}

/* ==========================================================================
   PARSER MARKDOWN SEGURO POR BLOQUES
   ========================================================================== */
function renderInlineMarkdown(escapedText) {
  let out = escapedText;
  // Inline code first
  out = out.replace(/`([^`\n]+)`/g, '<code class="inline-code">$1</code>');
  // Bold
  out = out.replace(/\*\*([^*\n]+?)\*\*/g, "<strong>$1</strong>");
  // Italic
  out = out.replace(/(^|[^*])\*([^*\n]+?)\*(?!\*)/g, "$1<em>$2</em>");
  // Safe links [label](url)
  out = out.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (_, label, rawUrl) => {
    const decodedUrl = rawUrl.replace(/&amp;/g, "&");
    if (!isSafeUrl(decodedUrl)) return label;
    return `<a href="${escapeHtml(decodedUrl)}" target="_blank" rel="noopener noreferrer">${label}</a>`;
  });
  return out;
}

function renderMarkdown(rawText) {
  if (!rawText) return "";

  const lines = String(rawText).replace(/\r\n/g, "\n").split("\n");
  const htmlBlocks = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];

    // Fenced code block
    const fenceMatch = line.match(/^```([\w+-]*)\s*$/);
    if (fenceMatch) {
      const lang = fenceMatch[1] || "code";
      const codeLines = [];
      i++;
      while (i < lines.length && !/^```\s*$/.test(lines[i])) {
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
    if (
      line.includes("|") &&
      i + 1 < lines.length &&
      /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)+\|?\s*$/.test(lines[i + 1])
    ) {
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
      !/^```/.test(lines[i]) &&
      !/^(#{1,4})\s+/.test(lines[i]) &&
      !/^>\s?/.test(lines[i]) &&
      !/^\s*[-*]\s+/.test(lines[i]) &&
      !/^\s*\d+\.\s+/.test(lines[i]) &&
      !/^\s*(?:---|\*\*\*|___)\s*$/.test(lines[i])
    ) {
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
        await navigator.clipboard.writeText(codeEl.textContent);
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
          isWord: Boolean(m.downloadInfo.isWord),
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

  downloadBlob(mdLines.join("\n"), `${chat.title.replace(/\s+/g, "_")}.md`, "text/markdown");
}

function exportFullDatabaseJson() {
  const exportPayload = {
    theme: state.theme,
    params: state.params,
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
