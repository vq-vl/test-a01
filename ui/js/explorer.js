// File Explorer sidebar: lazy tree (dirs first), XSS-safe, inline create/rename,
// context menu, delete confirm dialog, refresh & open folder.

import { api, notify } from "./api.js";
import { state, emit } from "./state.js";
import { getBaseName, getDirName, joinRelPath, normalizeRelPath } from "./utils.js";
import { iconSvg, fileIconName } from "./icons.js";
import { showConfirmDialog, showPromptDialog, openFolderDialog } from "./palette.js";
import { renameOpenTab, closeTabsByPrefix, openFileTab } from "./tabs.js";

const expandedDirs = new Set();
const childrenCache = new Map(); // relPath -> sorted nodes[]
let selectedPath = "";
let selectedType = "dir";
let inlineDraft = null; // { parentPath, type: 'file'|'dir' }
let contextMenuEl = null;

function sortEntries(list) {
  return (Array.isArray(list) ? list.slice() : []).sort((a, b) => {
    if (a.type !== b.type) return a.type === "dir" ? -1 : 1;
    return String(a.name || "").localeCompare(String(b.name || ""), undefined, { sensitivity: "base" });
  });
}

function shouldIgnore(entry) {
  if (!entry || !entry.name) return true;
  if (entry.name === ".git") return true;
  return false;
}

export async function refreshExplorer(dirPath = null) {
  const wsLabel = document.getElementById("explorer-ws-label");
  if (wsLabel) wsLabel.textContent = state.workspaceName || "WORKSPACE";

  if (!state.workspace) {
    childrenCache.clear();
    renderTree();
    return;
  }

  try {
    if (dirPath) {
      const node = await api.get(`/api/fs/tree?path=${encodeURIComponent(dirPath)}&depth=1`, { silent: true });
      childrenCache.set(dirPath, sortEntries((node.children || []).filter((c) => !shouldIgnore(c))));
    } else {
      const root = await api.get("/api/fs/tree?path=.&depth=1", { silent: true });
      childrenCache.set("", sortEntries((root.children || []).filter((c) => !shouldIgnore(c))));
      // Refresh currently expanded directories
      for (const exp of Array.from(expandedDirs)) {
        try {
          const sub = await api.get(`/api/fs/tree?path=${encodeURIComponent(exp)}&depth=1`, { silent: true });
          childrenCache.set(exp, sortEntries((sub.children || []).filter((c) => !shouldIgnore(c))));
        } catch {
          expandedDirs.delete(exp);
          childrenCache.delete(exp);
        }
      }
    }
  } catch {
    // Keep last known tree if temporary error
  }
  renderTree();
}

function createInlineRow(parentPath, depth, type) {
  const row = document.createElement("div");
  row.className = "tree-row";
  row.style.paddingLeft = `${10 + depth * 14}px`;

  const spacer = document.createElement("span");
  spacer.className = "tree-chevron";
  const ic = document.createElement("span");
  ic.className = "icon";
  ic.style.width = "14px";
  ic.style.height = "14px";
  ic.innerHTML = iconSvg(type === "dir" ? "folder" : "file");

  const input = document.createElement("input");
  input.type = "text";
  input.className = "tree-inline-input";
  input.setAttribute("aria-label", type === "dir" ? "New folder name" : "New file name");
  input.placeholder = type === "dir" ? "folder-name" : "file.cpp";

  let finished = false;
  const finish = async (commit) => {
    if (finished) return;
    finished = true;
    const rawName = input.value.trim();
    inlineDraft = null;
    if (!commit || !rawName) {
      renderTree();
      return;
    }
    const target = joinRelPath(parentPath, rawName);
    try {
      await api.post("/api/fs/create", { path: target, type, content: "" });
      if (type === "dir") expandedDirs.add(target);
      await refreshExplorer();
      if (type === "file") {
        await openFileTab(target);
      }
    } catch {
      renderTree();
    }
  };

  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      e.stopPropagation();
      finish(true);
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      finish(false);
    }
  });
  input.addEventListener("blur", () => finish(true));

  row.append(spacer, ic, input);
  requestAnimationFrame(() => input.focus());
  return row;
}

function appendNodes(container, parentPath, depth) {
  if (inlineDraft && inlineDraft.parentPath === parentPath) {
    container.appendChild(createInlineRow(parentPath, depth, inlineDraft.type));
  }
  const items = childrenCache.get(parentPath) || [];
  for (const item of items) {
    const relPath = normalizeRelPath(item.path || joinRelPath(parentPath, item.name));
    const isDir = item.type === "dir";
    const isExp = isDir && expandedDirs.has(relPath);
    const isActive = relPath === state.activeTab || relPath === selectedPath;

    const row = document.createElement("div");
    row.className = isActive ? "tree-row active" : "tree-row";
    row.style.paddingLeft = `${10 + depth * 14}px`;
    row.setAttribute("role", "treeitem");
    row.setAttribute("aria-level", String(depth + 1));
    row.setAttribute("data-path", relPath);
    row.setAttribute("data-type", item.type);
    if (isDir) row.setAttribute("aria-expanded", isExp ? "true" : "false");

    const chevron = document.createElement("span");
    chevron.className = "tree-chevron";
    chevron.innerHTML = isDir ? iconSvg(isExp ? "chevronDown" : "chevronRight") : "";

    const ic = document.createElement("span");
    ic.className = "icon";
    ic.style.width = "14px";
    ic.style.height = "14px";
    ic.innerHTML = iconSvg(isDir ? (isExp ? "folderOpen" : "folder") : fileIconName(item.name));

    const label = document.createElement("span");
    label.className = "tree-label";
    // Strictly use textContent to guarantee filenames cannot inject HTML/JS.
    label.textContent = item.name;
    row.title = relPath;

    row.append(chevron, ic, label);

    row.addEventListener("click", async () => {
      selectedPath = relPath;
      selectedType = item.type;
      if (isDir) {
        if (expandedDirs.has(relPath)) {
          expandedDirs.delete(relPath);
          renderTree();
        } else {
          expandedDirs.add(relPath);
          if (!childrenCache.has(relPath)) {
            await refreshExplorer(relPath);
          } else {
            renderTree();
          }
        }
      } else {
        await openFileTab(relPath);
        renderTree();
      }
    });

    row.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      e.stopPropagation();
      selectedPath = relPath;
      selectedType = item.type;
      showContextMenu(e.clientX, e.clientY, relPath, item.type);
    });

    container.appendChild(row);
    if (isDir && isExp) {
      appendNodes(container, relPath, depth + 1);
    }
  }
}

export function renderTree() {
  const tree = document.getElementById("explorer-tree");
  if (!tree) return;
  tree.innerHTML = "";

  if (!state.workspace) {
    const empty = document.createElement("div");
    empty.className = "tree-empty";
    empty.textContent = "No folder opened. Click Open Folder or New C++ Project to get started.";
    tree.appendChild(empty);
    return;
  }

  const rootItems = childrenCache.get("") || [];
  if (rootItems.length === 0 && !inlineDraft) {
    const empty = document.createElement("div");
    empty.className = "tree-empty";
    empty.textContent = "Workspace is empty.";
    tree.appendChild(empty);
    return;
  }

  appendNodes(tree, "", 0);
}

export function startCreateEntry(type, targetParent = null) {
  let parent = targetParent;
  if (parent === null) {
    if (selectedPath && selectedType === "dir") parent = selectedPath;
    else if (selectedPath) parent = getDirName(selectedPath);
    else parent = "";
  }
  if (parent) expandedDirs.add(parent);
  inlineDraft = { parentPath: parent, type };
  renderTree();
}

export async function promptRenameEntry(relPath) {
  const norm = normalizeRelPath(relPath);
  const oldName = getBaseName(norm);
  const newName = await showPromptDialog({
    title: "Rename",
    label: `New name for "${oldName}"`,
    defaultValue: oldName,
    confirmLabel: "Rename",
  });
  if (!newName || !newName.trim() || newName.trim() === oldName) return;
  const parent = getDirName(norm);
  const to = joinRelPath(parent, newName.trim());
  try {
    await api.post("/api/fs/rename", { from: norm, to });
    renameOpenTab(norm, to);
    if (selectedPath === norm) selectedPath = to;
    await refreshExplorer();
  } catch {
    // Error toast handled
  }
}

export async function promptDeleteEntry(relPath) {
  const norm = normalizeRelPath(relPath);
  if (!norm) return;
  const name = getBaseName(norm);
  const ok = await showConfirmDialog({
    title: "Confirm Delete",
    message: `Are you sure you want to delete "${name}"? This cannot be undone.`,
    confirmLabel: "Delete",
    cancelLabel: "Cancel",
    danger: true,
  });
  if (!ok) return;
  try {
    await api.del(`/api/fs/delete?path=${encodeURIComponent(norm)}`);
    closeTabsByPrefix(norm);
    expandedDirs.delete(norm);
    childrenCache.delete(norm);
    if (selectedPath === norm) selectedPath = "";
    await refreshExplorer();
    notify(`Deleted ${name}`, "info", 2400);
  } catch {
    // Error toast handled
  }
}

function hideContextMenu() {
  if (contextMenuEl) {
    contextMenuEl.classList.add("hidden");
    contextMenuEl.innerHTML = "";
  }
}

function showContextMenu(x, y, relPath, type) {
  if (!contextMenuEl) return;
  hideContextMenu();

  const items = [];
  if (type === "file") {
    items.push({ label: "Open", action: () => openFileTab(relPath) });
    items.push({ sep: true });
  }
  const parentForNew = type === "dir" ? relPath : getDirName(relPath);
  items.push({ label: "New File", action: () => startCreateEntry("file", parentForNew) });
  items.push({ label: "New Folder", action: () => startCreateEntry("dir", parentForNew) });
  items.push({ sep: true });
  items.push({ label: "Rename", action: () => promptRenameEntry(relPath) });
  items.push({ label: "Delete", danger: true, action: () => promptDeleteEntry(relPath) });

  for (const it of items) {
    if (it.sep) {
      const sep = document.createElement("div");
      sep.className = "context-menu-sep";
      contextMenuEl.appendChild(sep);
      continue;
    }
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = it.danger ? "context-menu-item danger" : "context-menu-item";
    btn.setAttribute("role", "menuitem");
    btn.textContent = it.label;
    btn.addEventListener("click", () => {
      hideContextMenu();
      it.action();
    });
    contextMenuEl.appendChild(btn);
  }

  contextMenuEl.classList.remove("hidden");
  const rect = contextMenuEl.getBoundingClientRect();
  const left = Math.min(x, window.innerWidth - rect.width - 8);
  const top = Math.min(y, window.innerHeight - rect.height - 8);
  contextMenuEl.style.left = `${Math.max(4, left)}px`;
  contextMenuEl.style.top = `${Math.max(4, top)}px`;
}

export function initExplorer({ onNewProject }) {
  contextMenuEl = document.getElementById("context-menu");

  document.addEventListener("click", () => hideContextMenu());
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") hideContextMenu();
  });

  document.getElementById("btn-new-file")?.addEventListener("click", () => startCreateEntry("file", ""));
  document.getElementById("btn-new-folder")?.addEventListener("click", () => startCreateEntry("dir", ""));
  document.getElementById("btn-open-folder")?.addEventListener("click", () => openFolderDialog());
  document.getElementById("btn-refresh-tree")?.addEventListener("click", () => refreshExplorer());
  document.getElementById("btn-new-project")?.addEventListener("click", () => {
    if (onNewProject) onNewProject();
  });

  const tree = document.getElementById("explorer-tree");
  tree?.addEventListener("keydown", (e) => {
    if (e.target !== tree && !tree.contains(e.target)) return;
    if (e.target.tagName === "INPUT") return;
    if (e.key === "Delete" && selectedPath) {
      e.preventDefault();
      promptDeleteEntry(selectedPath);
    } else if (e.key === "F2" && selectedPath) {
      e.preventDefault();
      promptRenameEntry(selectedPath);
    }
  });
}
