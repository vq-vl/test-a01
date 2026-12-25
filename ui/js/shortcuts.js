// Centralized global keyboard shortcuts handler & Shortcuts Cheat Sheet modal.

import { escapeHtml } from "./utils.js";
import { openModal, closeModal, isModalOpen, openCommandPalette, openQuickOpen } from "./palette.js";
import { closeEditorPopups } from "./editor.js";

export const SHORTCUT_LIST = [
  { keys: "Ctrl+Shift+P", label: "Open Command Palette" },
  { keys: "Ctrl+P", label: "Quick Open File" },
  { keys: "Ctrl+S", label: "Save Active File" },
  { keys: "Ctrl+W", label: "Close Active Tab" },
  { keys: "Ctrl+Shift+T", label: "Reopen Closed Tab" },
  { keys: "Ctrl+B", label: "Toggle Sidebar" },
  { keys: "Ctrl+J", label: "Toggle Bottom Panel" },
  { keys: "Ctrl+`", label: "Toggle / Focus Terminal" },
  { keys: "Ctrl+F", label: "Find in File" },
  { keys: "Ctrl+H", label: "Replace in File" },
  { keys: "Ctrl+G", label: "Go to Line" },
  { keys: "Ctrl+Shift+O", label: "Go to Symbol Outline" },
  { keys: "Ctrl+Space", label: "Trigger Code Completion" },
  { keys: "Ctrl+/", label: "Toggle Line Comment" },
  { keys: "Alt+Up / Alt+Down", label: "Move Line Up / Down" },
  { keys: "Shift+Alt+Down", label: "Duplicate Line" },
  { keys: "Shift+Alt+F", label: "Format Document (clang-format)" },
  { keys: "Ctrl+Shift+B", label: "Build C++ Project" },
  { keys: "F5", label: "Build & Run" },
  { keys: "Ctrl+F5", label: "Run Without Rebuilding" },
  { keys: "Shift+F5", label: "Stop Running Process" },
  { keys: "F12", label: "Go to Definition (clangd)" },
  { keys: "Ctrl+,", label: "Open Settings" },
  { keys: "Escape", label: "Close Modal / Popup" },
];

export function openShortcutsModal() {
  const body = document.createElement("div");
  body.className = "modal-body";
  const rows = SHORTCUT_LIST.map(
    (s) => `<tr><td>${escapeHtml(s.label)}</td><td><kbd>${escapeHtml(s.keys)}</kbd></td></tr>`
  ).join("");
  body.innerHTML = `
    <table class="info-table">
      <thead><tr><th>Action</th><th>Shortcut</th></tr></thead>
      <tbody>${rows}</tbody>
    </table>
  `;
  const footer = document.createElement("div");
  footer.className = "modal-footer";
  const closeBtn = document.createElement("button");
  closeBtn.type = "button";
  closeBtn.className = "btn primary";
  closeBtn.textContent = "Close";
  closeBtn.addEventListener("click", () => closeModal(true));
  footer.appendChild(closeBtn);

  openModal({
    title: "Keyboard Shortcuts",
    ariaLabel: "Keyboard Shortcuts",
    bodyEl: body,
    footerEl: footer,
  });
}

function isPlainTextInput(target) {
  if (!target || target.id === "editor-textarea") return false;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || target.isContentEditable;
}

export function initShortcuts(actions) {
  window.addEventListener("keydown", (e) => {
    if (e.isComposing || e.keyCode === 229) return;
    const ctrl = e.ctrlKey || e.metaKey;
    const key = e.key.toLowerCase();

    // Always allow Escape to dismiss top overlay
    if (e.key === "Escape") {
      if (isModalOpen()) {
        e.preventDefault();
        closeModal(true);
        return;
      }
      if (closeEditorPopups()) {
        e.preventDefault();
        return;
      }
      return;
    }

    // Command Palette & Quick Open always work (replaces existing modal cleanly)
    if (ctrl && e.shiftKey && key === "p") {
      e.preventDefault();
      openCommandPalette();
      return;
    }
    if (ctrl && !e.shiftKey && !e.altKey && key === "p") {
      e.preventDefault();
      openQuickOpen();
      return;
    }

    // Allow Ctrl+F / Ctrl+H even when focus is inside the Find widget so switching Find->Replace works cleanly.
    const inFindWidget = Boolean(e.target && e.target.closest && e.target.closest("#find-widget"));
    if (!isModalOpen() && (!isPlainTextInput(e.target) || inFindWidget)) {
      if (ctrl && !e.shiftKey && !e.altKey && key === "f") {
        e.preventDefault();
        actions.find();
        return;
      }
      if (ctrl && !e.shiftKey && !e.altKey && key === "h") {
        e.preventDefault();
        actions.replace();
        return;
      }
    }

    // Build / Run / Stop function & chord shortcuts work even from Run I/O inputs (when no modal is open).
    if (!isModalOpen()) {
      if (ctrl && e.shiftKey && key === "b") {
        e.preventDefault();
        actions.build();
        return;
      }
      if (e.key === "F5" && !ctrl && !e.shiftKey) {
        e.preventDefault();
        actions.buildAndRun();
        return;
      }
      if (e.key === "F5" && ctrl && !e.shiftKey) {
        e.preventDefault();
        actions.runOnly();
        return;
      }
      if (e.key === "F5" && e.shiftKey && !ctrl) {
        e.preventDefault();
        actions.stop();
        return;
      }
    }

    // Do not hijack keys while typing inside modal inputs, search boxes, or regular inputs.
    if (isModalOpen() || isPlainTextInput(e.target)) {
      return;
    }

    if (ctrl && !e.shiftKey && !e.altKey && key === "s") {
      e.preventDefault();
      actions.save();
    } else if (ctrl && !e.shiftKey && !e.altKey && key === "w") {
      e.preventDefault();
      actions.closeTab();
    } else if (ctrl && e.shiftKey && key === "t") {
      e.preventDefault();
      actions.reopenTab();
    } else if (ctrl && !e.shiftKey && !e.altKey && key === "b") {
      e.preventDefault();
      actions.toggleSidebar();
    } else if (ctrl && !e.shiftKey && !e.altKey && key === "j") {
      e.preventDefault();
      actions.togglePanel();
    } else if (ctrl && !e.shiftKey && !e.altKey && e.key === "`") {
      e.preventDefault();
      actions.focusTerminal();
    } else if (ctrl && !e.shiftKey && !e.altKey && key === "g") {
      e.preventDefault();
      actions.goToLine();
    } else if (ctrl && e.shiftKey && key === "o") {
      e.preventDefault();
      actions.symbolOutline();
    } else if (e.altKey && e.shiftKey && !ctrl && key === "f") {
      e.preventDefault();
      actions.format();
    } else if (ctrl && !e.shiftKey && !e.altKey && e.key === ",") {
      e.preventDefault();
      actions.openSettings();
    }
  });
}
