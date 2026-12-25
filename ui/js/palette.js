// Single-modal dialog manager, Command Palette (Ctrl+Shift+P), Quick Open (Ctrl+P),
// Doctor modal, Open Folder modal, Confirm & Prompt dialogs.

import { api, notify } from "./api.js";
import { state, emit } from "./state.js";
import { escapeHtml, fuzzyFilter, getBaseName, getDirName } from "./utils.js";

let currentModal = null; // { backdrop, dialog, onClose, restoreFocus }
const registeredCommands = [];

export function registerCommands(list) {
  registeredCommands.push(...list);
}

export function isModalOpen() {
  return currentModal !== null;
}

export function closeModal(restoreFocus = true) {
  if (!currentModal) return false;
  const { backdrop, onClose, prevFocus } = currentModal;
  currentModal = null;
  backdrop.remove();
  if (onClose) onClose();
  if (restoreFocus && prevFocus && typeof prevFocus.focus === "function" && document.contains(prevFocus)) {
    try {
      prevFocus.focus();
    } catch {
      // Ignore focus errors
    }
  }
  return true;
}

export function openModal({
  title,
  ariaLabel,
  bodyEl,
  footerEl = null,
  className = "",
  topAnchor = false,
  onClose = null,
  initialFocus = null,
  closeOnBackdrop = true,
}) {
  // Strictly enforce at most one visible dialog at a time.
  const prevFocus = currentModal ? currentModal.prevFocus : document.activeElement;
  if (currentModal) {
    const old = currentModal;
    currentModal = null;
    old.backdrop.remove();
    if (old.onClose) old.onClose();
  }

  const root = document.getElementById("modal-root");
  if (!root) return null;

  const backdrop = document.createElement("div");
  backdrop.className = topAnchor ? "modal-backdrop top-anchor" : "modal-backdrop";

  const dialog = document.createElement("div");
  dialog.className = `modal-dialog ${className}`.trim();
  dialog.setAttribute("role", "dialog");
  dialog.setAttribute("aria-modal", "true");
  dialog.setAttribute("aria-label", ariaLabel || title || "Dialog");

  if (title) {
    const header = document.createElement("div");
    header.className = "modal-header";
    const h = document.createElement("h2");
    h.className = "modal-title";
    h.textContent = title;
    const xBtn = document.createElement("button");
    xBtn.type = "button";
    xBtn.className = "icon-btn";
    xBtn.setAttribute("aria-label", "Close Dialog");
    xBtn.textContent = "×";
    xBtn.style.fontSize = "18px";
    xBtn.addEventListener("click", () => closeModal(true));
    header.append(h, xBtn);
    dialog.appendChild(header);
  }

  if (bodyEl) dialog.appendChild(bodyEl);
  if (footerEl) dialog.appendChild(footerEl);

  backdrop.appendChild(dialog);
  root.appendChild(backdrop);

  if (closeOnBackdrop) {
    backdrop.addEventListener("mousedown", (e) => {
      if (e.target === backdrop) closeModal(true);
    });
  }

  currentModal = { backdrop, dialog, onClose, prevFocus };

  requestAnimationFrame(() => {
    const target = initialFocus || dialog.querySelector("input, select, textarea, button");
    if (target && typeof target.focus === "function") target.focus();
  });

  return { dialog, close: () => closeModal(true) };
}

function createPickerModal({ ariaLabel, placeholder, emptyText, getItems, onSelect, showSub = true }) {
  const wrap = document.createElement("div");
  const inputWrap = document.createElement("div");
  inputWrap.className = "palette-input-wrap";

  const input = document.createElement("input");
  input.type = "text";
  input.className = "palette-input";
  input.placeholder = placeholder;
  input.setAttribute("role", "combobox");
  input.setAttribute("aria-expanded", "true");
  input.setAttribute("aria-autocomplete", "list");
  input.setAttribute("aria-controls", "palette-listbox");
  input.setAttribute("aria-label", ariaLabel);
  input.autocomplete = "off";
  input.spellcheck = false;
  inputWrap.appendChild(input);

  const list = document.createElement("div");
  list.className = "palette-list";
  list.id = "palette-listbox";
  list.setAttribute("role", "listbox");
  list.setAttribute("aria-label", `${ariaLabel} Results`);

  wrap.append(inputWrap, list);

  let items = [];
  let filtered = [];
  let selectedIdx = 0;

  function renderList() {
    list.innerHTML = "";
    if (filtered.length === 0) {
      const empty = document.createElement("div");
      empty.className = "palette-empty";
      empty.textContent = emptyText;
      list.appendChild(empty);
      return;
    }
    filtered.forEach((item, idx) => {
      const opt = document.createElement("button");
      opt.type = "button";
      opt.className = "palette-option";
      opt.setAttribute("role", "option");
      opt.setAttribute("aria-selected", idx === selectedIdx ? "true" : "false");

      const main = document.createElement("div");
      main.className = "palette-option-main";
      const lbl = document.createElement("span");
      lbl.className = "palette-option-label";
      lbl.textContent = item.label;
      main.appendChild(lbl);

      if (showSub && item.sub) {
        const sub = document.createElement("span");
        sub.className = "palette-option-sub";
        sub.textContent = item.sub;
        main.appendChild(sub);
      }

      opt.appendChild(main);
      if (item.shortcut) {
        const kbd = document.createElement("kbd");
        kbd.textContent = item.shortcut;
        opt.appendChild(kbd);
      }

      opt.addEventListener("click", () => {
        closeModal(true);
        onSelect(item);
      });
      opt.addEventListener("mouseenter", () => {
        selectedIdx = idx;
        updateActive();
      });
      list.appendChild(opt);
    });
  }

  function updateActive() {
    const opts = list.querySelectorAll('[role="option"]');
    opts.forEach((el, i) => {
      const active = i === selectedIdx;
      el.setAttribute("aria-selected", active ? "true" : "false");
      if (active) el.scrollIntoView({ block: "nearest" });
    });
  }

  function refilter() {
    const q = input.value;
    filtered = fuzzyFilter(items, q, (it) => `${it.label} ${it.sub || ""}`);
    selectedIdx = 0;
    renderList();
  }

  input.addEventListener("input", refilter);
  input.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      if (filtered.length > 0) {
        selectedIdx = (selectedIdx + 1) % filtered.length;
        updateActive();
      }
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      if (filtered.length > 0) {
        selectedIdx = (selectedIdx - 1 + filtered.length) % filtered.length;
        updateActive();
      }
    } else if (e.key === "Enter") {
      e.preventDefault();
      if (filtered.length > 0) {
        const pick = filtered[selectedIdx];
        closeModal(true);
        onSelect(pick);
      }
    } else if (e.key === "Escape") {
      e.preventDefault();
      closeModal(true);
    }
  });

  openModal({
    ariaLabel,
    bodyEl: wrap,
    className: "palette-dialog",
    topAnchor: true,
    initialFocus: input,
  });

  Promise.resolve(getItems()).then((loaded) => {
    items = Array.isArray(loaded) ? loaded : [];
    refilter();
  });
}

export function openCommandPalette() {
  createPickerModal({
    ariaLabel: "Command Palette",
    placeholder: "Type a command…",
    emptyText: "No matching commands",
    getItems: () => registeredCommands,
    onSelect: (cmd) => {
      if (typeof cmd.run === "function") cmd.run();
    },
  });
}

function flattenTree(node, acc = []) {
  if (!node) return acc;
  if (node.type === "file" && node.path) {
    acc.push(node.path);
  }
  if (Array.isArray(node.children)) {
    for (const child of node.children) {
      if (child.name === ".git" || child.name === ".codenova") continue;
      flattenTree(child, acc);
    }
  }
  return acc;
}

export function openQuickOpen() {
  createPickerModal({
    ariaLabel: "Quick Open",
    placeholder: "Type a file name to open…",
    emptyText: "No matching files",
    getItems: async () => {
      try {
        const tree = await api.get("/api/fs/tree?path=.&depth=6", { silent: true });
        const paths = flattenTree(tree, []);
        state.workspaceFiles = paths;
        return paths.map((p) => ({
          label: getBaseName(p),
          sub: getDirName(p) || ".",
          path: p,
        }));
      } catch {
        return [];
      }
    },
    onSelect: (item) => {
      if (item.path) emit("file:open", { path: item.path });
    },
  });
}

export function showConfirmDialog({
  title = "Confirm",
  message,
  confirmLabel = "Confirm",
  cancelLabel = "Cancel",
  danger = false,
  extraButton = null,
}) {
  return new Promise((resolve) => {
    let settled = false;
    const done = (val) => {
      if (settled) return;
      settled = true;
      closeModal(true);
      resolve(val);
    };

    const body = document.createElement("div");
    body.className = "modal-body";
    const p = document.createElement("p");
    p.style.margin = "0";
    p.style.lineHeight = "1.5";
    p.textContent = message;
    body.appendChild(p);

    const footer = document.createElement("div");
    footer.className = "modal-footer";

    const cancelBtn = document.createElement("button");
    cancelBtn.type = "button";
    cancelBtn.className = "btn";
    cancelBtn.textContent = cancelLabel;
    cancelBtn.addEventListener("click", () => done(false));
    footer.appendChild(cancelBtn);

    if (extraButton) {
      const ex = document.createElement("button");
      ex.type = "button";
      ex.className = `btn ${extraButton.className || ""}`.trim();
      ex.textContent = extraButton.label;
      ex.addEventListener("click", () => done(extraButton.value));
      footer.appendChild(ex);
    }

    const okBtn = document.createElement("button");
    okBtn.type = "button";
    okBtn.className = danger ? "btn danger" : "btn primary";
    okBtn.textContent = confirmLabel;
    okBtn.addEventListener("click", () => done(true));
    footer.appendChild(okBtn);

    openModal({
      title,
      ariaLabel: title,
      bodyEl: body,
      footerEl: footer,
      initialFocus: okBtn,
      onClose: () => {
        if (!settled) {
          settled = true;
          resolve(false);
        }
      },
    });
  });
}

export function showPromptDialog({
  title,
  label,
  defaultValue = "",
  placeholder = "",
  confirmLabel = "OK",
}) {
  return new Promise((resolve) => {
    let settled = false;
    const done = (val) => {
      if (settled) return;
      settled = true;
      closeModal(true);
      resolve(val);
    };

    const form = document.createElement("form");
    const body = document.createElement("div");
    body.className = "modal-body";
    const field = document.createElement("div");
    field.className = "form-field";
    const lbl = document.createElement("label");
    lbl.textContent = label;
    lbl.htmlFor = "prompt-modal-input";
    const input = document.createElement("input");
    input.type = "text";
    input.id = "prompt-modal-input";
    input.value = defaultValue;
    input.placeholder = placeholder;
    field.append(lbl, input);
    body.appendChild(field);

    const footer = document.createElement("div");
    footer.className = "modal-footer";
    const cancelBtn = document.createElement("button");
    cancelBtn.type = "button";
    cancelBtn.className = "btn";
    cancelBtn.textContent = "Cancel";
    cancelBtn.addEventListener("click", () => done(null));
    const okBtn = document.createElement("button");
    okBtn.type = "submit";
    okBtn.className = "btn primary";
    okBtn.textContent = confirmLabel;
    footer.append(cancelBtn, okBtn);

    form.append(body, footer);
    form.addEventListener("submit", (e) => {
      e.preventDefault();
      done(input.value);
    });

    openModal({
      title,
      ariaLabel: title,
      bodyEl: form,
      initialFocus: input,
      onClose: () => {
        if (!settled) {
          settled = true;
          resolve(null);
        }
      },
    });
    requestAnimationFrame(() => input.select());
  });
}

export async function openDoctorModal() {
  const body = document.createElement("div");
  body.className = "modal-body";
  body.innerHTML = `<div class="pane-empty">Checking C++ toolchain…</div>`;

  const footer = document.createElement("div");
  footer.className = "modal-footer";
  const closeBtn = document.createElement("button");
  closeBtn.type = "button";
  closeBtn.className = "btn primary";
  closeBtn.textContent = "Close";
  closeBtn.addEventListener("click", () => closeModal(true));
  footer.appendChild(closeBtn);

  openModal({
    title: "Toolchain Doctor",
    ariaLabel: "Toolchain Doctor",
    bodyEl: body,
    footerEl: footer,
    className: "wide",
  });

  try {
    const doc = await api.get("/api/doctor");
    state.doctor = doc;
    const statusBadge =
      doc.status === "ok"
        ? `<span class="status-pill ok">Ready</span>`
        : `<span class="status-pill missing">Missing Compiler</span>`;

    const compilerRows = (doc.compilers || [])
      .map(
        (c) => `<tr>
          <td><strong>${escapeHtml(c.name)}</strong></td>
          <td>${escapeHtml(c.version || "")}</td>
          <td style="font-family:var(--font-mono);font-size:11.5px;">${escapeHtml(c.path || "")}</td>
          <td><span class="status-pill ${c.smokeTestOk ? "ok" : "missing"}">${c.smokeTestOk ? "OK" : "Failed"}</span></td>
        </tr>`
      )
      .join("");

    const toolsObj = doc.tools || {};
    const toolRows = Object.keys(toolsObj)
      .map((key) => {
        const t = toolsObj[key];
        const available = typeof t === "boolean" ? t : Boolean(t && t.available);
        const ver = t && typeof t === "object" ? t.version || "" : "";
        const path = t && typeof t === "object" ? t.path || "" : "";
        return `<tr>
          <td>${escapeHtml(key)}</td>
          <td><span class="status-pill ${available ? "ok" : "warn"}">${available ? "Installed" : "Missing"}</span></td>
          <td>${escapeHtml(ver)}</td>
          <td style="font-family:var(--font-mono);font-size:11.5px;">${escapeHtml(path)}</td>
        </tr>`;
      })
      .join("");

    const browsers = Array.isArray(doc.browsers) ? doc.browsers : [];
    const browserHtml = browsers.length
      ? browsers.map((b) => escapeHtml(typeof b === "string" ? b : `${b.name || ""} (${b.path || ""})`)).join(", ")
      : "None detected";

    body.innerHTML = `
      <div style="display:flex;align-items:center;justify-content:space-between;">
        <span>Overall C++ Toolchain Status</span>${statusBadge}
      </div>
      <div>
        <div class="debug-section-title" style="padding-left:0;">Compilers</div>
        <table class="info-table">
          <thead><tr><th>Compiler</th><th>Version</th><th>Path</th><th>Smoke Test</th></tr></thead>
          <tbody>${compilerRows || `<tr><td colspan="4" class="form-hint">No C/C++ compiler detected.</td></tr>`}</tbody>
        </table>
      </div>
      <div>
        <div class="debug-section-title" style="padding-left:0;">Tools</div>
        <table class="info-table">
          <thead><tr><th>Tool</th><th>Status</th><th>Version</th><th>Path</th></tr></thead>
          <tbody>${toolRows}</tbody>
        </table>
      </div>
      <div class="form-hint">Detected browsers: ${browserHtml}</div>
    `;
  } catch (err) {
    body.innerHTML = `<div class="find-error">Failed to run Toolchain Doctor: ${escapeHtml(err.message)}</div>`;
  }
}

export async function openFolderDialog() {
  const path = await showPromptDialog({
    title: "Open Folder",
    label: "Workspace Directory Path",
    defaultValue: state.workspace || "",
    placeholder: "e.g. C:\\Users\\You\\projects\\hello or /home/user/hello",
    confirmLabel: "Open",
  });
  if (!path || !path.trim()) return;
  try {
    await api.post("/api/workspace/open", { path: path.trim() });
    emit("workspace:changed");
    notify(`Opened workspace: ${path.trim()}`, "success");
  } catch {
    // Error toast already displayed by api.js
  }
}
