// CodeNova Workbench Bootstrap & Orchestrator (100% Offline ES6 Modules).

import { api, EventsClient, registerToastHandler, notify } from "./api.js";
import { state, on, emit, getActiveTabObj, loadSessionFromStorage, saveSessionToStorage } from "./state.js";
import { iconSvg, hydrateIcons } from "./icons.js";
import { getBaseName } from "./utils.js";
import { applyLayoutDimensions, initResizers } from "./resizer.js";
import { initProblems, setLspDiagnostics } from "./problems.js";
import { refreshLspStatus } from "./lsp.js";
import {
  registerCommands,
  openCommandPalette,
  openQuickOpen,
  openDoctorModal,
  openFolderDialog,
} from "./palette.js";
import { loadSettings, openSettingsModal, toggleTheme, toggleMinimap, toggleWordWrap } from "./settings.js";
import {
  renderTabs,
  saveTab,
  closeTab,
  reopenClosedTab,
  restoreSessionTabs,
  updateTabDirtyUi,
} from "./tabs.js";
import { initExplorer, refreshExplorer, startCreateEntry } from "./explorer.js";
import { initSearch, focusWorkspaceSearch } from "./search.js";
import {
  initTerminal,
  ensureTerminalReady,
  createTerminalSession,
  clearActiveTerminal,
} from "./terminal.js";
import {
  configureBuild,
  initBuildControls,
  runBuild,
  runProgram,
  buildAndRun,
  stopActiveProcess,
  handleBuildRunEvent,
  openNewProjectWizard,
} from "./build.js";
import {
  initDebug,
  startDebugSession,
  sendDebugControl,
  handleDebugEvent,
} from "./debug.js";
import {
  initEditor,
  openFindWidget,
  openGoToLineDialog,
  openSymbolOutlineDialog,
  formatActiveDocument,
  triggerGoToDefinition,
} from "./editor.js";
import { initShortcuts, openShortcutsModal } from "./shortcuts.js";

function showToast(message, type = "info", timeoutMs = 4200) {
  const container = document.getElementById("toast-container");
  if (!container) return;
  const el = document.createElement("div");
  el.className = `toast ${type}`;
  el.setAttribute("role", "alert");

  const msg = document.createElement("span");
  msg.className = "toast-msg";
  msg.textContent = String(message ?? "");

  const close = document.createElement("button");
  close.type = "button";
  close.className = "icon-btn";
  close.textContent = "×";
  close.style.width = "18px";
  close.style.height = "18px";
  close.addEventListener("click", () => el.remove());

  el.append(msg, close);
  container.appendChild(el);
  if (timeoutMs > 0) {
    setTimeout(() => el.remove(), timeoutMs);
  }
}

export function setSidebarView(view) {
  state.sidebarView = view;
  if (!state.sidebarVisible) {
    state.sidebarVisible = true;
    applyLayoutDimensions();
  }
  document.querySelectorAll(".activity-btn[data-view]").forEach((btn) => {
    btn.classList.toggle("active", btn.getAttribute("data-view") === view);
  });
  ["explorer", "search", "debug"].forEach((name) => {
    document.getElementById(`view-${name}`)?.classList.toggle("hidden", name !== view);
  });
  if (view === "search") {
    requestAnimationFrame(focusWorkspaceSearch);
  }
}

export function toggleSidebar() {
  state.sidebarVisible = !state.sidebarVisible;
  applyLayoutDimensions();
}

export function showBottomPanel(tabName = state.panelTab) {
  state.panelVisible = true;
  state.panelTab = tabName;
  applyLayoutDimensions();
  document.querySelectorAll(".panel-tab[data-panel]").forEach((btn) => {
    const active = btn.getAttribute("data-panel") === tabName;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-selected", active ? "true" : "false");
  });
  ["terminal", "output", "problems", "runio", "debug"].forEach((name) => {
    document.getElementById(`pane-${name}`)?.classList.toggle("hidden", name !== tabName);
  });
  if (tabName === "terminal") {
    ensureTerminalReady();
  }
  saveSessionToStorage();
}

export function toggleBottomPanel() {
  state.panelVisible = !state.panelVisible;
  applyLayoutDimensions();
}

function renderRecentWorkspaces() {
  const wrap = document.getElementById("welcome-recent-wrap");
  const list = document.getElementById("welcome-recent-list");
  if (!wrap || !list) return;
  const recent = Array.isArray(state.recentWorkspaces) ? state.recentWorkspaces : [];
  if (recent.length === 0) {
    wrap.classList.add("hidden");
    return;
  }
  wrap.classList.remove("hidden");
  list.innerHTML = "";
  for (const p of recent.slice(0, 6)) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "recent-item";
    const name = document.createElement("span");
    name.className = "recent-name";
    name.textContent = getBaseName(p) || p;
    const pathEl = document.createElement("span");
    pathEl.className = "recent-path";
    pathEl.textContent = p;
    btn.append(name, pathEl);
    btn.addEventListener("click", async () => {
      try {
        await api.post("/api/workspace/open", { path: p });
        emit("workspace:changed");
      } catch {
        // Error toast handled
      }
    });
    list.appendChild(btn);
  }
}

async function refreshWorkspaceInfo() {
  try {
    const info = await api.get("/api/workspace", { silent: true });
    state.workspace = info.workspace || "";
    state.workspaceName = info.name || getBaseName(state.workspace) || "No Workspace";
    state.recentWorkspaces = Array.isArray(info.recent) ? info.recent : [];
    state.hasConfig = Boolean(info.hasConfig);
  } catch {
    state.workspace = "";
    state.workspaceName = "No Workspace";
  }

  const wsBadge = document.getElementById("workspace-name");
  if (wsBadge) {
    wsBadge.textContent = state.workspaceName;
    wsBadge.title = state.workspace || "No Workspace";
  }
  document.title = state.workspace ? `${state.workspaceName} — CodeNova` : "CodeNova — C++ IDE";
  renderRecentWorkspaces();
  await refreshExplorer();
}

async function refreshDoctorBadge() {
  const el = document.getElementById("status-doctor");
  if (!el) return;
  try {
    const doc = await api.get("/api/doctor", { silent: true });
    state.doctor = doc;
    el.classList.remove("status-ok", "status-warn", "status-err");
    if (doc.status === "ok" && Array.isArray(doc.compilers) && doc.compilers.length > 0) {
      el.textContent = doc.compilers[0].name;
      el.title = `${doc.compilers[0].name} ${doc.compilers[0].version || ""} — click for Doctor report`;
      el.classList.add("status-ok");
    } else {
      el.textContent = "No Compiler";
      el.title = "No C++ compiler found — click for Toolchain Doctor";
      el.classList.add("status-warn");
    }
  } catch {
    el.textContent = "Toolchain";
  }
}

function registerAllCommands() {
  registerCommands([
    { label: "Build C++ Project", sub: "Compile active file or workspace", shortcut: "Ctrl+Shift+B", run: () => runBuild() },
    { label: "Build & Run", sub: "Compile and execute program", shortcut: "F5", run: () => buildAndRun() },
    { label: "Run Program", sub: "Run last compiled binary", shortcut: "Ctrl+F5", run: () => runProgram() },
    { label: "Stop Process", sub: "Terminate running build/program", shortcut: "Shift+F5", run: () => stopActiveProcess() },
    { label: "Start Debug (GDB)", sub: "Start GDB/MI2 debugging session", run: () => { setSidebarView("debug"); showBottomPanel("debug"); startDebugSession(); } },
    { label: "Stop Debug", sub: "Stop active debugger session", run: () => sendDebugControl("stop") },
    { label: "Format Document", sub: "Format code using clang-format", shortcut: "Shift+Alt+F", run: () => formatActiveDocument() },
    { label: "Toolchain Doctor", sub: "Inspect C++ compilers, GDB, clangd & tools", run: () => openDoctorModal() },
    { label: "Toggle Theme (Dark+ / Light+)", sub: "Switch workbench color theme", run: () => toggleTheme() },
    { label: "Toggle Sidebar", sub: "Collapse or expand the left sidebar", shortcut: "Ctrl+B", run: () => toggleSidebar() },
    { label: "Toggle Panel", sub: "Collapse or expand the bottom panel", shortcut: "Ctrl+J", run: () => toggleBottomPanel() },
    { label: "Toggle Minimap", sub: "Show or hide editor minimap", run: () => toggleMinimap() },
    { label: "Toggle Word Wrap", sub: "Toggle line wrapping in editor", run: () => toggleWordWrap() },
    { label: "New File", sub: "Create a file in the Explorer", run: () => { setSidebarView("explorer"); startCreateEntry("file", ""); } },
    { label: "New Folder", sub: "Create a folder in the Explorer", run: () => { setSidebarView("explorer"); startCreateEntry("dir", ""); } },
    { label: "New C++ Project", sub: "Create hello, multifile, or algo project", run: () => openNewProjectWizard() },
    { label: "Open Folder", sub: "Open a directory as workspace", run: () => openFolderDialog() },
    { label: "Refresh Explorer", sub: "Reload workspace directory tree", run: () => refreshExplorer() },
    { label: "Search Workspace", sub: "Search across files in workspace", run: () => setSidebarView("search") },
    { label: "Settings", sub: "Configure theme, font, tabs & C++ compiler", shortcut: "Ctrl+,", run: () => openSettingsModal() },
    { label: "Keyboard Shortcuts", sub: "View shortcut cheat sheet", run: () => openShortcutsModal() },
    { label: "Find in File", sub: "Search inside active editor", shortcut: "Ctrl+F", run: () => openFindWidget(false) },
    { label: "Replace in File", sub: "Find and replace inside active editor", shortcut: "Ctrl+H", run: () => openFindWidget(true) },
    { label: "Go to Line", sub: "Jump cursor to line number", shortcut: "Ctrl+G", run: () => openGoToLineDialog() },
    { label: "Go to Symbol Outline", sub: "Jump to function, class or struct", shortcut: "Ctrl+Shift+O", run: () => openSymbolOutlineDialog() },
    { label: "Go to Definition", sub: "Jump to symbol definition via clangd", shortcut: "F12", run: () => triggerGoToDefinition() },
    { label: "Save File", sub: "Save active editor tab", shortcut: "Ctrl+S", run: () => saveTab(getActiveTabObj()) },
    { label: "Save All", sub: "Save all dirty tabs", run: () => state.tabs.filter((t) => t.dirty).forEach((t) => saveTab(t)) },
    { label: "Close Tab", sub: "Close active tab", shortcut: "Ctrl+W", run: () => closeTab() },
    { label: "Reopen Closed Tab", sub: "Restore recently closed tab", shortcut: "Ctrl+Shift+T", run: () => reopenClosedTab() },
    { label: "New Terminal", sub: "Spawn a new PTY shell session", run: () => { showBottomPanel("terminal"); createTerminalSession({ focus: true }); } },
    { label: "Clear Terminal", sub: "Clear active terminal scrollback", run: () => clearActiveTerminal() },
    { label: "Show Terminal", sub: "Switch bottom panel to Terminal", shortcut: "Ctrl+`", run: () => showBottomPanel("terminal") },
    { label: "Show Output", sub: "Switch bottom panel to Output", run: () => showBottomPanel("output") },
    { label: "Show Problems", sub: "Switch bottom panel to Problems", run: () => showBottomPanel("problems") },
    { label: "Show Run I/O", sub: "Switch bottom panel to Run I/O", run: () => showBottomPanel("runio") },
    { label: "Show Debug Console", sub: "Switch bottom panel to Debug", run: () => showBottomPanel("debug") },
  ]);
}

async function bootstrap() {
  registerToastHandler(showToast);
  hydrateIcons(document);
  const brandLogo = document.getElementById("brand-logo");
  if (brandLogo) brandLogo.innerHTML = iconSvg("logo");
  const welcomeLogo = document.getElementById("welcome-logo");
  if (welcomeLogo) welcomeLogo.innerHTML = iconSvg("logo");

  // Restore layout dimensions before first paint completes
  const savedSession = loadSessionFromStorage();
  if (savedSession) {
    if (Number.isFinite(savedSession.sidebarWidth)) state.sidebarWidth = savedSession.sidebarWidth;
    if (Number.isFinite(savedSession.panelHeight)) state.panelHeight = savedSession.panelHeight;
  }
  applyLayoutDimensions();
  initResizers();

  // Events WebSocket
  const eventsClient = new EventsClient((msg) => {
    if (!msg || !msg.type) return;
    if (
      msg.type === "build_out" ||
      msg.type === "build_err" ||
      msg.type === "build_done" ||
      msg.type === "run_out" ||
      msg.type === "run_err" ||
      msg.type === "run_exit"
    ) {
      handleBuildRunEvent(msg);
    } else if (msg.type === "lsp_diagnostics" && msg.path) {
      setLspDiagnostics(msg.path, msg.diagnostics || []);
    } else if (msg.type === "debug_event") {
      handleDebugEvent(msg);
    }
  });

  configureBuild({ eventsClient, showPanel: showBottomPanel });

  initProblems();
  initExplorer({ onNewProject: openNewProjectWizard });
  initSearch();
  initTerminal();
  initBuildControls();
  initDebug();
  initEditor();
  registerAllCommands();

  on("tab:dirty-changed", (tab) => updateTabDirtyUi(tab));
  on("file:open", async ({ path }) => {
    if (path) emit("file:jump", { path, line: 1, col: 1 });
  });
  on("workspace:changed", async () => {
    state.tabs = [];
    state.activeTab = null;
    renderTabs();
    await refreshWorkspaceInfo();
    await refreshLspStatus();
  });

  // Titlebar & Welcome buttons
  document.getElementById("btn-quick-open-bar")?.addEventListener("click", openQuickOpen);
  document.getElementById("btn-palette-top")?.addEventListener("click", openCommandPalette);
  document.getElementById("btn-doctor-top")?.addEventListener("click", openDoctorModal);
  document.getElementById("btn-toggle-sidebar")?.addEventListener("click", toggleSidebar);
  document.getElementById("btn-toggle-panel")?.addEventListener("click", toggleBottomPanel);
  document.getElementById("btn-close-panel")?.addEventListener("click", () => {
    state.panelVisible = false;
    applyLayoutDimensions();
  });

  document.getElementById("welcome-open-folder")?.addEventListener("click", openFolderDialog);
  document.getElementById("welcome-new-project")?.addEventListener("click", openNewProjectWizard);
  document.getElementById("welcome-doctor")?.addEventListener("click", openDoctorModal);
  document.getElementById("welcome-settings")?.addEventListener("click", openSettingsModal);
  document.getElementById("welcome-shortcuts")?.addEventListener("click", openShortcutsModal);

  // Activity bar
  document.querySelectorAll(".activity-btn[data-view]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const view = btn.getAttribute("data-view");
      if (state.sidebarVisible && state.sidebarView === view) {
        toggleSidebar();
      } else {
        setSidebarView(view);
      }
    });
  });
  document.getElementById("btn-activity-settings")?.addEventListener("click", openSettingsModal);
  document.getElementById("btn-activity-shortcuts")?.addEventListener("click", openShortcutsModal);

  // Bottom Panel Tabs
  document.querySelectorAll(".panel-tab[data-panel]").forEach((btn) => {
    btn.addEventListener("click", () => {
      showBottomPanel(btn.getAttribute("data-panel"));
    });
  });

  // Status Bar quick actions
  document.getElementById("status-problems")?.addEventListener("click", () => showBottomPanel("problems"));
  document.getElementById("status-doctor")?.addEventListener("click", openDoctorModal);
  document.getElementById("status-lsp")?.addEventListener("click", refreshLspStatus);
  document.getElementById("status-indent")?.addEventListener("click", openSettingsModal);
  document.getElementById("status-debug")?.addEventListener("click", () => {
    setSidebarView("debug");
    showBottomPanel("debug");
  });

  // Keyboard shortcuts
  initShortcuts({
    save: () => saveTab(getActiveTabObj()),
    closeTab: () => closeTab(),
    reopenTab: () => reopenClosedTab(),
    toggleSidebar,
    togglePanel: toggleBottomPanel,
    focusTerminal: () => showBottomPanel("terminal"),
    build: () => runBuild(),
    find: () => openFindWidget(false),
    replace: () => openFindWidget(true),
    goToLine: () => openGoToLineDialog(),
    format: () => formatActiveDocument(),
    symbolOutline: () => openSymbolOutlineDialog(),
    buildAndRun: () => buildAndRun(),
    runOnly: () => runProgram(),
    stop: () => stopActiveProcess(),
    openSettings: openSettingsModal,
  });

  // Expose lightweight read-only diagnostic handle for inspection
  window.codenova = {
    get state() {
      return {
        workspace: state.workspace,
        activeTab: state.activeTab,
        theme: state.settings.theme,
        cursor: { line: state.cursorLine, col: state.cursorCol },
      };
    },
    openCommandPalette,
    openQuickOpen,
    openSettingsModal,
    openDoctorModal,
    openShortcutsModal,
    openNewProjectWizard,
    toggleTheme,
    toggleSidebar,
    toggleBottomPanel,
    showBottomPanel,
  };

  // Initial backend hydration
  await loadSettings();
  await refreshWorkspaceInfo();
  await restoreSessionTabs();
  eventsClient.connect();
  refreshDoctorBadge();
  refreshLspStatus();

  // Keep server aware of live window even when WS reconnects are quiet
  setInterval(() => {
    if (!eventsClient.send({ type: "ping" })) {
      fetch("/api/health", { credentials: "same-origin" }).catch(() => {});
    }
  }, 20000);
}

bootstrap().catch((err) => {
  console.error("[codenova] bootstrap failed:", err);
  notify(`Initialization error: ${err.message}`, "error");
});
