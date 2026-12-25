// CodeNova centralized reactive state store + localStorage session persistence.

const SESSION_KEY = "codenova.session.v1";

export const DEFAULT_SETTINGS = {
  theme: "dark",
  fontSize: 14,
  tabSize: 4,
  wordWrap: false,
  minimap: true,
  autoSave: false,
  compiler: "auto",
  cppStd: "c++20",
  cppFlags: ["-Wall", "-Wextra", "-g"],
  recentWorkspaces: [],
};

export const state = {
  settings: { ...DEFAULT_SETTINGS },
  workspace: "",
  workspaceName: "No Workspace",
  recentWorkspaces: [],
  hasConfig: false,

  // Tabs: array of { path, name, content, savedContent, mtime, language, dirty, undoStack, redoStack, cursorStart, cursorEnd, scrollTop, scrollLeft }
  tabs: [],
  activeTab: null,
  closedTabs: [],

  // Layout
  sidebarView: "explorer",
  sidebarVisible: true,
  sidebarWidth: 256,
  panelVisible: true,
  panelTab: "output",
  panelHeight: 230,

  // Editor live cursor
  cursorLine: 1,
  cursorCol: 1,

  // Diagnostics & problems
  buildDiagnostics: [],
  lspDiagnosticsByPath: new Map(),
  problemSeverityFilter: "all",

  // Build / Run state
  activeRunJobId: null,
  isBuilding: false,
  isRunning: false,
  lastBinaryPath: null,

  // Toolchain & LSP
  doctor: null,
  lspStatus: { available: false, running: false },

  // Debug state
  debug: {
    status: "idle",
    sessionId: null,
    frame: null,
    stack: [],
    locals: [],
    breakpoints: [], // [{ file, line, enabled }]
  },

  // Cached flat file list for quick open
  workspaceFiles: [],
};

const listeners = new Map();

export function on(event, handler) {
  if (!listeners.has(event)) listeners.set(event, new Set());
  listeners.get(event).add(handler);
  return () => listeners.get(event)?.delete(handler);
}

export function emit(event, payload) {
  const set = listeners.get(event);
  if (!set) return;
  for (const handler of set) {
    try {
      handler(payload);
    } catch (err) {
      console.error(`[codenova] listener error on ${event}:`, err);
    }
  }
}

export function getActiveTabObj() {
  if (!state.activeTab) return null;
  return state.tabs.find((t) => t.path === state.activeTab) || null;
}

export function getAllDiagnostics() {
  const combined = [];
  for (const d of state.buildDiagnostics) combined.push({ ...d, source: d.source || "build" });
  for (const [p, list] of state.lspDiagnosticsByPath.entries()) {
    for (const d of list) {
      combined.push({ ...d, file: d.file || p, source: d.source || "clangd" });
    }
  }
  return combined;
}

export function saveSessionToStorage() {
  try {
    const data = {
      workspace: state.workspace,
      openTabs: state.tabs.map((t) => t.path),
      activeTab: state.activeTab,
      sidebarWidth: state.sidebarWidth,
      panelHeight: state.panelHeight,
      panelTab: state.panelTab,
    };
    localStorage.setItem(SESSION_KEY, JSON.stringify(data));
  } catch {
    // Ignore storage quota or private mode failures
  }
}

export function loadSessionFromStorage() {
  try {
    const raw = localStorage.getItem(SESSION_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === "object" ? parsed : null;
  } catch {
    return null;
  }
}
