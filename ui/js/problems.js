// Problems tab, severity filtering, Status Bar error/warning counts & click-to-jump.

import { state, getAllDiagnostics, emit } from "./state.js";
import { escapeHtml, normalizeRelPath, getBaseName } from "./utils.js";
import { iconSvg } from "./icons.js";

function normalizeSeverity(sev) {
  const s = String(sev || "error").toLowerCase();
  if (s.includes("warn")) return "warning";
  if (s.includes("note") || s.includes("info") || s.includes("hint")) return "note";
  return "error";
}

function normalizeDiagnosticFile(rawFile) {
  const raw = String(rawFile || "");
  if (!raw) return "";
  const norm = raw.replace(/\\/g, "/");
  if (state.workspace) {
    const wsNorm = state.workspace.replace(/\\/g, "/").replace(/\/+$/, "");
    if (norm.toLowerCase().startsWith(wsNorm.toLowerCase() + "/")) {
      return norm.slice(wsNorm.length + 1);
    }
  }
  return normalizeRelPath(norm);
}

export function setBuildDiagnostics(list) {
  state.buildDiagnostics = Array.isArray(list)
    ? list.map((d) => ({
        file: normalizeDiagnosticFile(d.file),
        rawFile: d.file || "",
        line: Number(d.line) || 1,
        col: Number(d.col) || 1,
        endCol: d.endCol ? Number(d.endCol) : null,
        severity: normalizeSeverity(d.severity),
        message: String(d.message || ""),
        code: d.code || "",
        source: "build",
      }))
    : [];
  renderProblems();
  emit("diagnostics:changed");
}

export function setLspDiagnostics(filePath, list) {
  const key = normalizeDiagnosticFile(filePath);
  if (!Array.isArray(list) || list.length === 0) {
    state.lspDiagnosticsByPath.delete(key);
  } else {
    state.lspDiagnosticsByPath.set(
      key,
      list.map((d) => ({
        file: normalizeDiagnosticFile(d.file || key),
        line: Number(d.line) || 1,
        col: Number(d.col) || 1,
        severity: normalizeSeverity(d.severity),
        message: String(d.message || ""),
        source: "clangd",
      }))
    );
  }
  renderProblems();
  emit("diagnostics:changed");
}

export function clearAllProblems() {
  state.buildDiagnostics = [];
  state.lspDiagnosticsByPath.clear();
  renderProblems();
  emit("diagnostics:changed");
}

export function getDiagnosticsForFile(filePath) {
  const target = normalizeRelPath(filePath);
  const base = getBaseName(target);
  return getAllDiagnostics().filter((d) => {
    const df = normalizeRelPath(d.file);
    return df === target || (df && !df.includes("/") && df === base);
  });
}

export function renderProblems() {
  const all = getAllDiagnostics();
  const errs = all.filter((d) => normalizeSeverity(d.severity) === "error");
  const warns = all.filter((d) => normalizeSeverity(d.severity) === "warning");
  const notes = all.filter((d) => normalizeSeverity(d.severity) === "note");

  const setTxt = (id, val) => {
    const el = document.getElementById(id);
    if (el) el.textContent = String(val);
  };
  setTxt("prob-count-all", all.length);
  setTxt("prob-count-err", errs.length);
  setTxt("prob-count-warn", warns.length);
  setTxt("prob-count-note", notes.length);

  const badge = document.getElementById("problems-badge");
  if (badge) {
    badge.textContent = String(errs.length + warns.length || all.length);
    badge.classList.toggle("hidden", all.length === 0);
    badge.classList.toggle("has-err", errs.length > 0);
  }

  const sErr = document.getElementById("status-err-count");
  const sWarn = document.getElementById("status-warn-count");
  if (sErr) sErr.textContent = `${errs.length} ${errs.length === 1 ? "error" : "errors"}`;
  if (sWarn) sWarn.textContent = `${warns.length} ${warns.length === 1 ? "warning" : "warnings"}`;

  const listEl = document.getElementById("problems-list");
  if (!listEl) return;

  const filter = state.problemSeverityFilter;
  const visible =
    filter === "all" ? all : all.filter((d) => normalizeSeverity(d.severity) === filter);

  if (visible.length === 0) {
    listEl.innerHTML = `<div class="pane-empty">${all.length === 0 ? "No problems detected." : "No matching problems for this filter."}</div>`;
    return;
  }

  listEl.innerHTML = "";
  for (const d of visible) {
    const sev = normalizeSeverity(d.severity);
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "problem-item";
    btn.setAttribute("role", "listitem");

    const icName = sev === "error" ? "error" : sev === "warning" ? "warning" : "info";
    const fileLabel = d.file || "(unknown)";
    btn.innerHTML = `
      <span class="icon problem-icon ${sev}">${iconSvg(icName)}</span>
      <span class="problem-msg">${escapeHtml(d.message)}</span>
      <span class="problem-loc">${escapeHtml(fileLabel)}:${d.line}:${d.col}</span>
    `;
    btn.addEventListener("click", () => {
      if (d.file) {
        emit("file:jump", { path: d.file, line: d.line || 1, col: d.col || 1 });
      }
    });
    listEl.appendChild(btn);
  }
}

export function initProblems() {
  document.querySelectorAll("[data-severity]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.problemSeverityFilter = btn.getAttribute("data-severity") || "all";
      document.querySelectorAll("[data-severity]").forEach((b) => {
        b.classList.toggle("active", b === btn);
      });
      renderProblems();
    });
  });

  document.getElementById("btn-problems-clear")?.addEventListener("click", () => {
    clearAllProblems();
  });

  renderProblems();
}
