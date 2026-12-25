// Settings modal & instant live application wired to GET/PUT /api/settings.

import { api, notify } from "./api.js";
import { state, DEFAULT_SETTINGS, emit } from "./state.js";
import { openModal, closeModal } from "./palette.js";
import { clamp, splitArgs } from "./utils.js";

export function applySettingsToDom(settings = state.settings) {
  const theme = settings.theme === "light" ? "light" : "dark";
  document.documentElement.setAttribute("data-theme", theme);
  document.documentElement.style.colorScheme = theme;
  const wb = document.getElementById("workbench");
  if (wb) wb.setAttribute("data-theme", theme);

  const fontSize = clamp(Number(settings.fontSize) || 14, 8, 72);
  const lineHeight = Math.round(fontSize * 1.55);
  const tabSize = clamp(Number(settings.tabSize) || 4, 1, 16);

  const rootStyle = document.documentElement.style;
  rootStyle.setProperty("--editor-font-size", `${fontSize}px`);
  rootStyle.setProperty("--editor-line-height", `${lineHeight}px`);
  rootStyle.setProperty("--editor-tab-size", String(tabSize));

  const shell = document.getElementById("editor-shell");
  if (shell) shell.classList.toggle("word-wrap", Boolean(settings.wordWrap));
  const ta = document.getElementById("editor-textarea");
  if (ta) ta.setAttribute("wrap", settings.wordWrap ? "soft" : "off");

  const minimap = document.getElementById("editor-minimap");
  if (minimap) minimap.classList.toggle("hidden", settings.minimap === false);

  const indentEl = document.getElementById("status-indent");
  if (indentEl) indentEl.textContent = `Spaces: ${tabSize}`;

  emit("settings:applied", settings);
}

export async function loadSettings() {
  try {
    const remote = await api.get("/api/settings", { silent: true });
    if (remote && typeof remote === "object") {
      state.settings = { ...DEFAULT_SETTINGS, ...remote };
    }
  } catch {
    state.settings = { ...DEFAULT_SETTINGS };
  }
  applySettingsToDom(state.settings);
  return state.settings;
}

export async function updateSettings(patch, { silent = false } = {}) {
  const next = { ...state.settings, ...patch };
  state.settings = next;
  applySettingsToDom(next);
  try {
    const saved = await api.put("/api/settings", patch, { silent });
    if (saved && typeof saved === "object") {
      state.settings = { ...DEFAULT_SETTINGS, ...next, ...saved };
      applySettingsToDom(state.settings);
    }
  } catch {
    // Keep UI responsive; api.js already showed error toast when not silent
  }
  return state.settings;
}

export function toggleTheme() {
  const next = state.settings.theme === "light" ? "dark" : "light";
  return updateSettings({ theme: next }, { silent: true });
}

export function toggleMinimap() {
  return updateSettings({ minimap: !(state.settings.minimap !== false) }, { silent: true });
}

export function toggleWordWrap() {
  return updateSettings({ wordWrap: !state.settings.wordWrap }, { silent: true });
}

export function openSettingsModal() {
  const s = state.settings;
  const form = document.createElement("form");

  const body = document.createElement("div");
  body.className = "modal-body";
  body.innerHTML = `
    <div class="form-grid">
      <div class="form-field">
        <label for="set-theme">Theme</label>
        <select id="set-theme" name="theme">
          <option value="dark">Dark+</option>
          <option value="light">Light+</option>
        </select>
      </div>
      <div class="form-field">
        <label for="set-compiler">C++ Compiler</label>
        <input id="set-compiler" name="compiler" type="text" placeholder="auto">
      </div>
      <div class="form-field">
        <label for="set-font-size">Font Size</label>
        <input id="set-font-size" name="fontSize" type="number" min="8" max="72">
      </div>
      <div class="form-field">
        <label for="set-tab-size">Tab Size</label>
        <input id="set-tab-size" name="tabSize" type="number" min="1" max="16">
      </div>
      <div class="form-field">
        <label for="set-cpp-std">C++ Standard</label>
        <select id="set-cpp-std" name="cppStd">
          <option value="c++11">c++11</option>
          <option value="c++14">c++14</option>
          <option value="c++17">c++17</option>
          <option value="c++20">c++20</option>
          <option value="c++23">c++23</option>
        </select>
      </div>
      <div class="form-field">
        <label for="set-cpp-flags">Compiler Flags</label>
        <input id="set-cpp-flags" name="cppFlags" type="text" placeholder="-Wall -Wextra -g">
      </div>
      <div class="form-field full" style="flex-direction:row;gap:20px;flex-wrap:wrap;">
        <label class="form-check"><input id="set-word-wrap" type="checkbox"> <span>Word Wrap</span></label>
        <label class="form-check"><input id="set-minimap" type="checkbox"> <span>Minimap</span></label>
        <label class="form-check"><input id="set-auto-save" type="checkbox"> <span>Auto Save</span></label>
      </div>
    </div>
  `;

  body.querySelector("#set-theme").value = s.theme === "light" ? "light" : "dark";
  body.querySelector("#set-compiler").value = s.compiler || "auto";
  body.querySelector("#set-font-size").value = String(s.fontSize || 14);
  body.querySelector("#set-tab-size").value = String(s.tabSize || 4);
  const stdSel = body.querySelector("#set-cpp-std");
  if ([...stdSel.options].some((o) => o.value === s.cppStd)) stdSel.value = s.cppStd;
  body.querySelector("#set-cpp-flags").value = Array.isArray(s.cppFlags) ? s.cppFlags.join(" ") : "-Wall -Wextra -g";
  body.querySelector("#set-word-wrap").checked = Boolean(s.wordWrap);
  body.querySelector("#set-minimap").checked = s.minimap !== false;
  body.querySelector("#set-auto-save").checked = Boolean(s.autoSave);

  const footer = document.createElement("div");
  footer.className = "modal-footer";
  const cancelBtn = document.createElement("button");
  cancelBtn.type = "button";
  cancelBtn.className = "btn";
  cancelBtn.textContent = "Cancel";
  cancelBtn.addEventListener("click", () => closeModal(true));

  const saveBtn = document.createElement("button");
  saveBtn.type = "submit";
  saveBtn.className = "btn primary";
  saveBtn.textContent = "Save";
  footer.append(cancelBtn, saveBtn);

  form.append(body, footer);
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const patch = {
      theme: body.querySelector("#set-theme").value,
      compiler: body.querySelector("#set-compiler").value.trim() || "auto",
      fontSize: clamp(Number(body.querySelector("#set-font-size").value) || 14, 8, 72),
      tabSize: clamp(Number(body.querySelector("#set-tab-size").value) || 4, 1, 16),
      cppStd: body.querySelector("#set-cpp-std").value,
      cppFlags: splitArgs(body.querySelector("#set-cpp-flags").value),
      wordWrap: body.querySelector("#set-word-wrap").checked,
      minimap: body.querySelector("#set-minimap").checked,
      autoSave: body.querySelector("#set-auto-save").checked,
    };
    await updateSettings(patch);
    closeModal(true);
    notify("Settings saved", "success", 2400);
  });

  openModal({
    title: "Settings",
    ariaLabel: "Settings",
    bodyEl: form,
    initialFocus: body.querySelector("#set-font-size"),
  });
}
