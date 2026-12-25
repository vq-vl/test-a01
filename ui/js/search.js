// Sidebar Workspace Search via GET /api/fs/search (XSS-safe previews, click-to-jump).

import { api } from "./api.js";
import { emit } from "./state.js";
import { debounce } from "./utils.js";

let caseSensitive = false;
let useRegex = false;
let searchSeq = 0;

function setPressed(btn, active) {
  if (!btn) return;
  btn.setAttribute("aria-pressed", active ? "true" : "false");
}

function renderResults(matches, query) {
  const container = document.getElementById("search-results");
  const summary = document.getElementById("search-summary");
  if (!container || !summary) return;

  container.innerHTML = "";
  if (!query) {
    summary.textContent = "Type to search";
    return;
  }
  if (!matches || matches.length === 0) {
    summary.textContent = "0 results";
    const empty = document.createElement("div");
    empty.className = "tree-empty";
    empty.textContent = "No results found.";
    container.appendChild(empty);
    return;
  }

  const byFile = new Map();
  for (const m of matches) {
    const key = m.path || "";
    if (!byFile.has(key)) byFile.set(key, []);
    byFile.get(key).push(m);
  }
  summary.textContent = `${matches.length} ${matches.length === 1 ? "result" : "results"} in ${byFile.size} ${byFile.size === 1 ? "file" : "files"}`;

  for (const [filePath, hits] of byFile.entries()) {
    const group = document.createElement("div");
    group.className = "search-file-group";

    const header = document.createElement("div");
    header.className = "search-file-header";
    const nameEl = document.createElement("span");
    nameEl.className = "search-file-name";
    nameEl.textContent = filePath;
    nameEl.title = filePath;
    const badge = document.createElement("span");
    badge.className = "search-badge";
    badge.textContent = String(hits.length);
    header.append(nameEl, badge);
    group.appendChild(header);

    for (const hit of hits) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "search-hit";
      btn.setAttribute("role", "listitem");

      const ln = document.createElement("span");
      ln.className = "search-hit-ln";
      ln.textContent = `${hit.line || 1}:${hit.col || 1}`;

      const prev = document.createElement("span");
      prev.className = "search-hit-preview";
      // Strict textContent avoids XSS from source previews.
      prev.textContent = String(hit.preview ?? "").trim();

      btn.append(ln, prev);
      btn.addEventListener("click", () => {
        emit("file:jump", {
          path: filePath,
          line: Number(hit.line) || 1,
          col: Number(hit.col) || 1,
        });
      });
      group.appendChild(btn);
    }

    container.appendChild(group);
  }
}

async function runSearch() {
  const input = document.getElementById("workspace-search-input");
  const errEl = document.getElementById("search-error");
  if (!input || !errEl) return;

  const q = input.value;
  errEl.textContent = "";
  if (!q) {
    renderResults([], "");
    return;
  }

  const seq = ++searchSeq;
  try {
    const params = new URLSearchParams({
      q,
      caseSensitive: caseSensitive ? "1" : "0",
      regex: useRegex ? "1" : "0",
      maxResults: "200",
    });
    const res = await api.get(`/api/fs/search?${params.toString()}`, { silent: true });
    if (seq !== searchSeq) return;
    renderResults(res.matches || [], q);
  } catch (err) {
    if (seq !== searchSeq) return;
    errEl.textContent = err.message || "Search failed";
    renderResults([], q);
  }
}

export function initSearch() {
  const input = document.getElementById("workspace-search-input");
  const caseBtn = document.getElementById("btn-search-case");
  const regexBtn = document.getElementById("btn-search-regex");
  const clearBtn = document.getElementById("btn-search-clear");

  const debouncedRun = debounce(runSearch, 200);

  input?.addEventListener("input", () => debouncedRun());
  input?.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      debouncedRun.cancel();
      runSearch();
    }
  });

  caseBtn?.addEventListener("click", () => {
    caseSensitive = !caseSensitive;
    setPressed(caseBtn, caseSensitive);
    runSearch();
  });
  regexBtn?.addEventListener("click", () => {
    useRegex = !useRegex;
    setPressed(regexBtn, useRegex);
    runSearch();
  });
  clearBtn?.addEventListener("click", () => {
    if (input) input.value = "";
    const errEl = document.getElementById("search-error");
    if (errEl) errEl.textContent = "";
    renderResults([], "");
    input?.focus();
  });
}

export function focusWorkspaceSearch() {
  const input = document.getElementById("workspace-search-input");
  if (input) {
    input.focus();
    input.select();
  }
}
