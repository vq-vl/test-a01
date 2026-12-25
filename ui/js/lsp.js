// clangd LSP client helpers with graceful fallback when clangd is absent.

import { api } from "./api.js";
import { state, emit } from "./state.js";
import { debounce } from "./utils.js";
import { setLspDiagnostics } from "./problems.js";

export async function refreshLspStatus() {
  try {
    const status = await api.get("/api/lsp/status", { silent: true });
    state.lspStatus = status || { available: false, running: false };
  } catch {
    state.lspStatus = { available: false, running: false };
  }
  updateLspBadge();
  emit("lsp:status", state.lspStatus);
  return state.lspStatus;
}

export function updateLspBadge() {
  const el = document.getElementById("status-lsp");
  if (!el) return;
  const s = state.lspStatus || {};
  el.classList.remove("status-ok", "status-warn");
  if (s.available) {
    el.textContent = s.running ? "LSP: clangd" : "LSP: ready";
    el.title = `clangd available${s.version ? ` (${s.version})` : ""}`;
    el.classList.add("status-ok");
  } else {
    el.textContent = "LSP: fallback";
    el.title = "clangd not installed — using built-in C++ symbol fallback";
  }
}

export const requestDiagnosticsDebounced = debounce(async (path, content, lang) => {
  if (!path || (lang !== "cpp" && lang !== "c")) return;
  if (!state.lspStatus?.available) return;
  try {
    const res = await api.post(
      "/api/lsp/diagnostics",
      { path, content },
      { silent: true }
    );
    if (res && Array.isArray(res.diagnostics) && res.source === "clangd") {
      setLspDiagnostics(path, res.diagnostics);
    }
  } catch {
    // Graceful no-op when LSP unavailable or busy
  }
}, 450);

export async function requestCompletion(path, line, col, content) {
  try {
    return await api.post(
      "/api/lsp/completion",
      { path, line, col, content },
      { silent: true }
    );
  } catch {
    return { source: "symbols", items: [] };
  }
}

export async function requestHover(path, line, col, content) {
  try {
    return await api.post(
      "/api/lsp/hover",
      { path, line, col, content },
      { silent: true }
    );
  } catch {
    return { available: false, source: "none", contents: "" };
  }
}

export async function requestDefinition(path, line, col, content) {
  try {
    return await api.post(
      "/api/lsp/definition",
      { path, line, col, content },
      { silent: true }
    );
  } catch {
    return { available: false, locations: [] };
  }
}
