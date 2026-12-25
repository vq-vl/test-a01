// Multi-tab manager: open, switch, dirty dot, confirm close, reopen (Ctrl+Shift+T), session restore.

import { api, notify } from "./api.js";
import { state, emit, getActiveTabObj, saveSessionToStorage, loadSessionFromStorage } from "./state.js";
import { detectLanguage, getBaseName, normalizeRelPath } from "./utils.js";
import { iconSvg, fileIconName } from "./icons.js";
import { showConfirmDialog } from "./palette.js";

function normalizeNewlines(text) {
  return String(text ?? "").replace(/\r\n/g, "\n").replace(/\r/g, "\n");
}

export function renderTabs() {
  const bar = document.getElementById("tab-bar");
  const crumbs = document.getElementById("breadcrumbs");
  const welcome = document.getElementById("welcome-view");
  const shell = document.getElementById("editor-shell");
  if (!bar) return;

  bar.innerHTML = "";

  if (state.tabs.length === 0) {
    welcome?.classList.remove("hidden");
    shell?.classList.add("hidden");
    crumbs?.classList.add("hidden");
    return;
  }

  welcome?.classList.add("hidden");
  shell?.classList.remove("hidden");
  crumbs?.classList.remove("hidden");

  for (const tab of state.tabs) {
    const active = tab.path === state.activeTab;
    const el = document.createElement("div");
    el.className = "editor-tab";
    el.setAttribute("role", "tab");
    el.setAttribute("tabindex", active ? "0" : "-1");
    el.setAttribute("aria-selected", active ? "true" : "false");
    el.setAttribute("data-path", tab.path);
    el.setAttribute("data-dirty", tab.dirty ? "true" : "false");
    el.setAttribute("aria-label", tab.dirty ? `${tab.name} (unsaved)` : tab.name);
    el.title = tab.path;

    const ic = document.createElement("span");
    ic.className = "icon";
    ic.style.width = "14px";
    ic.style.height = "14px";
    ic.innerHTML = iconSvg(fileIconName(tab.name));

    const title = document.createElement("span");
    title.className = "tab-title";
    title.textContent = tab.name;

    el.append(ic, title);

    if (tab.dirty) {
      const dot = document.createElement("span");
      dot.className = "tab-dirty-dot";
      dot.setAttribute("aria-hidden", "true");
      dot.textContent = "•";
      el.appendChild(dot);
    }

    const closeBtn = document.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "tab-close-btn";
    closeBtn.setAttribute("aria-label", `Close ${tab.name}`);
    closeBtn.title = `Close ${tab.name} (Ctrl+W)`;
    closeBtn.innerHTML = iconSvg("close");
    closeBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      closeTab(tab.path);
    });
    el.appendChild(closeBtn);

    el.addEventListener("click", () => {
      activateTab(tab.path);
    });
    el.addEventListener("auxclick", (e) => {
      if (e.button === 1) {
        e.preventDefault();
        closeTab(tab.path);
      }
    });

    bar.appendChild(el);
  }

  renderBreadcrumbs();
}

export function renderBreadcrumbs() {
  const crumbs = document.getElementById("breadcrumbs");
  if (!crumbs) return;
  const tab = getActiveTabObj();
  if (!tab) {
    crumbs.classList.add("hidden");
    return;
  }
  crumbs.classList.remove("hidden");
  crumbs.innerHTML = "";
  const parts = tab.path.split("/").filter(Boolean);
  parts.forEach((part, idx) => {
    if (idx > 0) {
      const sep = document.createElement("span");
      sep.className = "breadcrumb-sep";
      sep.textContent = "›";
      crumbs.appendChild(sep);
    }
    const span = document.createElement("span");
    span.className = idx === parts.length - 1 ? "breadcrumb-item current" : "breadcrumb-item";
    span.textContent = part;
    crumbs.appendChild(span);
  });
}

export async function openFileTab(relPath, { jumpLine = null, jumpCol = 1, silent = false } = {}) {
  const norm = normalizeRelPath(relPath);
  if (!norm) return null;

  const existing = state.tabs.find((t) => t.path === norm);
  if (existing) {
    activateTab(existing.path, { jumpLine, jumpCol });
    return existing;
  }

  try {
    const res = await api.get(`/api/fs/read?path=${encodeURIComponent(norm)}`, { silent });
    const content = normalizeNewlines(res.content ?? "");
    const tab = {
      path: normalizeRelPath(res.path || norm),
      name: getBaseName(res.path || norm),
      content,
      savedContent: content,
      mtime: res.mtime ?? null,
      language: detectLanguage(res.path || norm, res.language),
      dirty: false,
      savePromise: null,
      _saveNotify: false,
      undoStack: [],
      redoStack: [],
      cursorStart: 0,
      cursorEnd: 0,
      scrollTop: 0,
      scrollLeft: 0,
    };
    state.tabs.push(tab);
    state.activeTab = tab.path;
    renderTabs();
    saveSessionToStorage();
    emit("tab:activated", { tab, jumpLine, jumpCol });
    return tab;
  } catch {
    return null;
  }
}

export function activateTab(path, { jumpLine = null, jumpCol = 1 } = {}) {
  const norm = normalizeRelPath(path);
  const tab = state.tabs.find((t) => t.path === norm);
  if (!tab) return;
  emit("tab:before-switch");
  state.activeTab = tab.path;
  renderTabs();
  saveSessionToStorage();
  emit("tab:activated", { tab, jumpLine, jumpCol });
}

export function updateTabDirtyUi(tab) {
  const el = document.querySelector(`.editor-tab[data-path="${CSS.escape(tab.path)}"]`);
  if (!el) return;
  el.setAttribute("data-dirty", tab.dirty ? "true" : "false");
  el.setAttribute("aria-label", tab.dirty ? `${tab.name} (unsaved)` : tab.name);
  let dot = el.querySelector(".tab-dirty-dot");
  if (tab.dirty && !dot) {
    dot = document.createElement("span");
    dot.className = "tab-dirty-dot";
    dot.setAttribute("aria-hidden", "true");
    dot.textContent = "•";
    const closeBtn = el.querySelector(".tab-close-btn");
    el.insertBefore(dot, closeBtn);
  } else if (!tab.dirty && dot) {
    dot.remove();
  }
}

export async function saveTab(tab = getActiveTabObj(), { silent = false } = {}) {
  if (!tab) return false;
  if (tab.savePromise) {
    if (!silent) tab._saveNotify = true;
    return tab.savePromise;
  }

  tab._saveNotify = !silent;
  let savedAtLeastOnce = false;

  const runSave = async () => {
    try {
      for (let pass = 0; pass < 2; pass++) {
        const contentSnapshot = tab.content;
        const payload = { path: tab.path, content: contentSnapshot };
        if (tab.mtime !== null && tab.mtime !== undefined) {
          payload.expectedMtime = tab.mtime;
        }
        try {
          const res = await api.put("/api/fs/write", payload, { silent: true });
          tab.savedContent = contentSnapshot;
          tab.mtime = res.mtime ?? tab.mtime;
          tab.dirty = tab.content !== tab.savedContent;
          updateTabDirtyUi(tab);
          savedAtLeastOnce = true;
          if (tab.content === contentSnapshot) {
            return true;
          }
        } catch (err) {
          if (err.status === 409) {
            const choice = await showConfirmDialog({
              title: "File Changed on Disk",
              message: `${tab.name} was modified outside CodeNova. Reload from disk or overwrite with your changes?`,
              confirmLabel: "Overwrite",
              cancelLabel: "Cancel",
              extraButton: { label: "Reload", value: "reload" },
            });
            if (choice === "reload") {
              await reloadTabFromDisk(tab);
              return false;
            }
            if (choice === true) {
              const overwriteSnapshot = tab.content;
              const res = await api.put(
                "/api/fs/write",
                { path: tab.path, content: overwriteSnapshot },
                { silent: true }
              );
              tab.savedContent = overwriteSnapshot;
              tab.mtime = res.mtime ?? tab.mtime;
              tab.dirty = tab.content !== tab.savedContent;
              updateTabDirtyUi(tab);
              savedAtLeastOnce = true;
              if (tab.content === overwriteSnapshot) {
                return true;
              }
              continue;
            }
            return false;
          }
          if (tab._saveNotify) {
            notify(err.message || "Failed to save file", "error");
          }
          return false;
        }
      }
      return true;
    } catch (err) {
      if (tab._saveNotify) {
        notify(err.message || "Failed to save file", "error");
      }
      return false;
    } finally {
      tab.savePromise = null;
      tab._saveNotify = false;
    }
  };

  tab.savePromise = runSave();
  const ok = await tab.savePromise;
  if (savedAtLeastOnce) {
    emit("tab:saved", { tab });
  }
  return ok;
}

export async function reloadTabFromDisk(tab) {
  if (!tab) return;
  try {
    const res = await api.get(`/api/fs/read?path=${encodeURIComponent(tab.path)}`);
    const content = normalizeNewlines(res.content ?? "");
    tab.content = content;
    tab.savedContent = content;
    tab.mtime = res.mtime ?? tab.mtime;
    tab.dirty = false;
    tab.undoStack = [];
    tab.redoStack = [];
    updateTabDirtyUi(tab);
    if (state.activeTab === tab.path) {
      emit("tab:activated", { tab });
    }
  } catch {
    // Toast already handled
  }
}

export async function closeTab(path = state.activeTab, { force = false } = {}) {
  const norm = normalizeRelPath(path);
  const idx = state.tabs.findIndex((t) => t.path === norm);
  if (idx === -1) return false;
  const tab = state.tabs[idx];

  if (tab.dirty && !force) {
    const choice = await showConfirmDialog({
      title: "Unsaved Changes",
      message: `Do you want to save the changes you made to ${tab.name}?`,
      confirmLabel: "Save",
      cancelLabel: "Cancel",
      extraButton: { label: "Discard", value: "discard", className: "danger" },
    });
    if (choice === false) return false;
    if (choice === true) {
      const ok = await saveTab(tab);
      if (!ok) return false;
    }
  }

  state.closedTabs.push({ path: tab.path });
  if (state.closedTabs.length > 25) state.closedTabs.shift();

  state.tabs.splice(idx, 1);
  if (state.activeTab === tab.path) {
    const next = state.tabs[Math.min(idx, state.tabs.length - 1)] || null;
    state.activeTab = next ? next.path : null;
  }
  renderTabs();
  saveSessionToStorage();
  const activeObj = getActiveTabObj();
  emit("tab:activated", { tab: activeObj });
  return true;
}

export async function reopenClosedTab() {
  const last = state.closedTabs.pop();
  if (!last) return;
  await openFileTab(last.path);
}

export function renameOpenTab(oldPath, newPath) {
  const oldNorm = normalizeRelPath(oldPath);
  const newNorm = normalizeRelPath(newPath);
  for (const tab of state.tabs) {
    if (tab.path === oldNorm) {
      tab.path = newNorm;
      tab.name = getBaseName(newNorm);
      tab.language = detectLanguage(newNorm);
      if (state.activeTab === oldNorm) state.activeTab = newNorm;
    } else if (tab.path.startsWith(oldNorm + "/")) {
      const updated = newNorm + tab.path.slice(oldNorm.length);
      if (state.activeTab === tab.path) state.activeTab = updated;
      tab.path = updated;
      tab.name = getBaseName(updated);
    }
  }
  renderTabs();
  saveSessionToStorage();
}

export function closeTabsByPrefix(targetPath) {
  const norm = normalizeRelPath(targetPath);
  const beforeLen = state.tabs.length;
  state.tabs = state.tabs.filter((t) => t.path !== norm && !t.path.startsWith(norm + "/"));
  if (state.tabs.length !== beforeLen) {
    if (!state.tabs.some((t) => t.path === state.activeTab)) {
      state.activeTab = state.tabs[0]?.path || null;
    }
    renderTabs();
    saveSessionToStorage();
    emit("tab:activated", { tab: getActiveTabObj() });
  }
}

export async function restoreSessionTabs() {
  const saved = loadSessionFromStorage();
  if (!saved || !state.workspace || saved.workspace !== state.workspace) {
    renderTabs();
    return;
  }
  const paths = Array.isArray(saved.openTabs) ? saved.openTabs : [];
  for (const p of paths) {
    await openFileTab(p, { silent: true });
  }
  if (saved.activeTab && state.tabs.some((t) => t.path === normalizeRelPath(saved.activeTab))) {
    activateTab(saved.activeTab);
  }
  renderTabs();
}
