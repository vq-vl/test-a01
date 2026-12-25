// GDB/MI2 Debugger sidebar, gutter breakpoints & Bottom Panel Debug Console.

import { api, notify } from "./api.js";
import { state, emit, getActiveTabObj } from "./state.js";
import { escapeHtml, normalizeRelPath, splitArgs } from "./utils.js";

function appendDbgLog(text, cls = "log-line-out") {
  const log = document.getElementById("debug-console-log");
  if (!log || !text) return;
  const span = document.createElement("span");
  span.className = cls;
  span.textContent = text.endsWith("\n") ? text : text + "\n";
  log.appendChild(span);
  log.scrollTop = log.scrollHeight;
}

export function getBreakpointLinesForFile(filePath) {
  const target = normalizeRelPath(filePath);
  const set = new Set();
  for (const bp of state.debug.breakpoints) {
    if (normalizeRelPath(bp.file) === target && bp.enabled !== false) {
      set.add(Number(bp.line));
    }
  }
  return set;
}

export async function toggleBreakpoint(filePath, line) {
  const norm = normalizeRelPath(filePath);
  const ln = Number(line);
  if (!norm || !ln) return;

  const existingIdx = state.debug.breakpoints.findIndex(
    (b) => normalizeRelPath(b.file) === norm && Number(b.line) === ln
  );
  const enabled = existingIdx === -1;
  if (enabled) {
    state.debug.breakpoints.push({ file: norm, line: ln, enabled: true });
  } else {
    state.debug.breakpoints.splice(existingIdx, 1);
  }
  renderDebugState();
  emit("breakpoints:changed");

  // Inform backend if a session exists or API supports pre-registering breakpoints
  try {
    const res = await api.post(
      "/api/debug/breakpoint",
      { file: norm, line: ln, enabled },
      { silent: true }
    );
    if (res && Array.isArray(res.breakpoints)) {
      state.debug.breakpoints = res.breakpoints;
      renderDebugState();
      emit("breakpoints:changed");
    }
  } catch {
    // Offline or GDB unavailable — local breakpoint list remains usable
  }
}

export function renderDebugState() {
  const d = state.debug;
  const status = d.status || "idle";
  const isActive = status === "running" || status === "stopped";
  const isStopped = status === "stopped";

  const pill = document.getElementById("debug-status-pill");
  if (pill) {
    pill.textContent = status;
    pill.className = "status-pill";
    if (status === "stopped") pill.classList.add("warn");
    else if (status === "running") pill.classList.add("ok");
  }

  const conStatus = document.getElementById("debug-console-status");
  if (conStatus) conStatus.textContent = `GDB Debugger — ${status}`;

  const sbDbg = document.getElementById("status-debug");
  if (sbDbg) {
    sbDbg.classList.toggle("hidden", !isActive);
    sbDbg.textContent = `GDB: ${status}`;
  }

  const setDis = (id, disabled) => {
    const el = document.getElementById(id);
    if (el) el.disabled = disabled;
  };
  setDis("dbg-start", isActive);
  setDis("dbg-continue", !isStopped);
  setDis("dbg-next", !isStopped);
  setDis("dbg-step", !isStopped);
  setDis("dbg-finish", !isStopped);
  setDis("dbg-pause", status !== "running");
  setDis("dbg-stop", !isActive);

  // Breakpoints
  const bpList = document.getElementById("dbg-breakpoints-list");
  if (bpList) {
    if (!d.breakpoints.length) {
      bpList.innerHTML = `<div class="debug-row" style="color:var(--fg-dim);">Click gutter to add breakpoint</div>`;
    } else {
      bpList.innerHTML = "";
      for (const bp of d.breakpoints) {
        const row = document.createElement("div");
        row.className = "debug-row";
        row.style.cursor = "pointer";
        const loc = document.createElement("span");
        loc.textContent = `● ${bp.file}:${bp.line}`;
        loc.style.color = "var(--bp)";
        const rm = document.createElement("button");
        rm.type = "button";
        rm.className = "icon-btn";
        rm.textContent = "×";
        rm.title = "Remove breakpoint";
        rm.addEventListener("click", (e) => {
          e.stopPropagation();
          toggleBreakpoint(bp.file, bp.line);
        });
        row.addEventListener("click", () => {
          emit("file:jump", { path: bp.file, line: bp.line, col: 1 });
        });
        row.append(loc, rm);
        bpList.appendChild(row);
      }
    }
  }

  // Call Stack
  const stackList = document.getElementById("dbg-stack-list");
  if (stackList) {
    if (!d.stack || d.stack.length === 0) {
      stackList.innerHTML = `<div class="debug-row" style="color:var(--fg-dim);">—</div>`;
    } else {
      stackList.innerHTML = "";
      for (const f of d.stack) {
        const row = document.createElement("button");
        row.type = "button";
        row.className = "debug-row";
        row.style.width = "100%";
        row.style.textAlign = "left";
        const fn = f.func || f.function || f.name || "frame";
        const loc = f.file ? `${f.file}:${f.line || 1}` : "";
        row.innerHTML = `<span>${escapeHtml(fn)}</span><span style="color:var(--fg-muted);">${escapeHtml(loc)}</span>`;
        row.addEventListener("click", () => {
          if (f.file) emit("file:jump", { path: f.file, line: Number(f.line) || 1, col: 1 });
        });
        stackList.appendChild(row);
      }
    }
  }

  // Local Variables
  const localsList = document.getElementById("dbg-locals-list");
  if (localsList) {
    if (!d.locals || d.locals.length === 0) {
      localsList.innerHTML = `<div class="debug-row" style="color:var(--fg-dim);">—</div>`;
    } else {
      const table = document.createElement("table");
      table.className = "debug-table";
      table.innerHTML = `<thead><tr><th>Name</th><th>Value</th></tr></thead>`;
      const tbody = document.createElement("tbody");
      for (const v of d.locals) {
        const tr = document.createElement("tr");
        const tdName = document.createElement("td");
        tdName.textContent = v.name || "";
        const tdVal = document.createElement("td");
        tdVal.textContent = v.value !== undefined ? String(v.value) : "";
        tr.append(tdName, tdVal);
        tbody.appendChild(tr);
      }
      table.appendChild(tbody);
      localsList.innerHTML = "";
      localsList.appendChild(table);
    }
  }
}

export async function refreshDebugState() {
  try {
    const s = await api.get("/api/debug/state", { silent: true });
    if (s && typeof s === "object") {
      state.debug.status = s.status || "idle";
      state.debug.frame = s.frame || null;
      state.debug.stack = Array.isArray(s.stack) ? s.stack : [];
      state.debug.locals = Array.isArray(s.locals) ? s.locals : [];
      if (Array.isArray(s.breakpoints)) state.debug.breakpoints = s.breakpoints;
      renderDebugState();
      emit("breakpoints:changed");
    }
  } catch {
    // Ignore when idle or unavailable
  }
}

export async function startDebugSession() {
  const active = getActiveTabObj();
  const argsInput = document.getElementById("run-args-input");
  const stdinInput = document.getElementById("run-stdin-input");
  const payload = {
    sourceFile: active ? active.path : undefined,
    binaryPath: state.lastBinaryPath || undefined,
    breakpoints: state.debug.breakpoints.map((b) => ({ file: b.file, line: b.line })),
    args: splitArgs(argsInput ? argsInput.value : ""),
    stdin: stdinInput ? stdinInput.value : "",
  };
  try {
    const res = await api.post("/api/debug/start", payload);
    state.debug.sessionId = res.sessionId || null;
    state.debug.status = res.status || "running";
    appendDbgLog(`[debug] Session started (${state.debug.status})`, "log-line-ok");
    renderDebugState();
    await refreshDebugState();
  } catch (err) {
    appendDbgLog(`[debug error] ${err.message}`, "log-line-err");
  }
}

export async function sendDebugControl(action) {
  try {
    const res = await api.post("/api/debug/control", { action });
    if (res && res.status) state.debug.status = res.status;
    if (action === "stop") {
      state.debug.status = "idle";
      state.debug.stack = [];
      state.debug.locals = [];
      state.debug.frame = null;
      appendDbgLog("[debug] Session stopped", "log-line-meta");
    }
    renderDebugState();
    if (action !== "stop") await refreshDebugState();
  } catch (err) {
    notify(err.message || `Debug ${action} failed`, "error");
  }
}

export function handleDebugEvent(msg) {
  if (!msg) return;
  if (msg.event === "output" && msg.data) {
    appendDbgLog(String(msg.data), "log-line-out");
  } else if (msg.event === "stopped") {
    state.debug.status = "stopped";
    appendDbgLog(`[debug] Stopped${msg.reason ? ` (${msg.reason})` : ""}`, "log-line-cmd");
    refreshDebugState();
    if (msg.frame && msg.frame.file) {
      emit("file:jump", { path: msg.frame.file, line: Number(msg.frame.line) || 1, col: 1 });
    }
  } else if (msg.event === "running") {
    state.debug.status = "running";
    renderDebugState();
  } else if (msg.event === "exited") {
    state.debug.status = "idle";
    state.debug.stack = [];
    state.debug.locals = [];
    appendDbgLog("[debug] Target exited", "log-line-meta");
    renderDebugState();
  } else {
    refreshDebugState();
  }
}

export function initDebug() {
  document.getElementById("dbg-start")?.addEventListener("click", () => startDebugSession());
  document.getElementById("dbg-continue")?.addEventListener("click", () => sendDebugControl("continue"));
  document.getElementById("dbg-next")?.addEventListener("click", () => sendDebugControl("next"));
  document.getElementById("dbg-step")?.addEventListener("click", () => sendDebugControl("step"));
  document.getElementById("dbg-finish")?.addEventListener("click", () => sendDebugControl("finish"));
  document.getElementById("dbg-pause")?.addEventListener("click", () => sendDebugControl("pause"));
  document.getElementById("dbg-stop")?.addEventListener("click", () => sendDebugControl("stop"));
  document.getElementById("btn-dbg-console-clear")?.addEventListener("click", () => {
    const log = document.getElementById("debug-console-log");
    if (log) log.innerHTML = "";
  });

  document.getElementById("debug-eval-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const inp = document.getElementById("debug-eval-input");
    if (!inp) return;
    const expr = inp.value.trim();
    if (!expr) return;
    appendDbgLog(`> ${expr}`, "log-line-cmd");
    try {
      const res = await api.post("/api/debug/eval", { expr }, { silent: true });
      if (res.error) appendDbgLog(res.error, "log-line-err");
      else appendDbgLog(`${res.type ? `(${res.type}) ` : ""}${res.value ?? ""}`, "log-line-out");
    } catch (err) {
      appendDbgLog(err.message || "Eval failed", "log-line-err");
    }
    inp.value = "";
  });

  renderDebugState();
}
