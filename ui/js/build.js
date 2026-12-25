// C++ Build, Run, Stop, Run I/O streaming & New C++ Project Wizard.

import { api, notify } from "./api.js";
import { state, emit, getActiveTabObj } from "./state.js";
import { formatDuration, splitArgs } from "./utils.js";
import { setBuildDiagnostics } from "./problems.js";
import { openModal, closeModal } from "./palette.js";
import { saveTab } from "./tabs.js";

let eventsClientRef = null;
let showPanelFn = null;

export function configureBuild({ eventsClient, showPanel }) {
  eventsClientRef = eventsClient;
  showPanelFn = showPanel;
}

function appendLog(elId, text, cls = "log-line-out") {
  const el = document.getElementById(elId);
  if (!el || !text) return;
  const span = document.createElement("span");
  span.className = cls;
  span.textContent = text;
  el.appendChild(span);
  el.scrollTop = el.scrollHeight;
}

export function clearOutputLog() {
  const out = document.getElementById("output-log");
  if (out) out.innerHTML = "";
  const rio = document.getElementById("runio-output-log");
  if (rio) rio.innerHTML = "";
}

function updateRunUi() {
  const stopTop = document.getElementById("btn-stop-run");
  if (stopTop) stopTop.classList.toggle("hidden", !state.isRunning && !state.isBuilding);
  const rioStatus = document.getElementById("runio-status");
  if (rioStatus) {
    rioStatus.textContent = state.isBuilding ? "Building…" : state.isRunning ? "Running…" : "Idle";
  }
}

export function handleBuildRunEvent(msg) {
  if (!msg || !msg.type) return;
  switch (msg.type) {
    case "build_out":
      appendLog("output-log", msg.data || "", "log-line-out");
      break;
    case "build_err":
      appendLog("output-log", msg.data || "", "log-line-err");
      break;
    case "build_done": {
      state.isBuilding = false;
      updateRunUi();
      if (Array.isArray(msg.diagnostics)) {
        setBuildDiagnostics(msg.diagnostics);
      }
      const st = document.getElementById("build-status-text");
      if (st) st.textContent = msg.success ? "Build succeeded" : `Build failed (exit ${msg.exitCode})`;
      appendLog(
        "output-log",
        msg.success
          ? `\n[Build succeeded — exit ${msg.exitCode}]\n`
          : `\n[Build failed — exit ${msg.exitCode}]\n`,
        msg.success ? "log-line-ok" : "log-line-err"
      );
      break;
    }
    case "run_out":
      appendLog("output-log", msg.data || "", "log-line-out");
      appendLog("runio-output-log", msg.data || "", "log-line-out");
      break;
    case "run_err":
      appendLog("output-log", msg.data || "", "log-line-err");
      appendLog("runio-output-log", msg.data || "", "log-line-err");
      break;
    case "run_exit": {
      state.isRunning = false;
      state.activeRunJobId = null;
      updateRunUi();
      const meta = msg.timedOut ? "timed out" : `exit ${msg.exitCode}`;
      const dur = formatDuration(msg.durationMs);
      const st = document.getElementById("build-status-text");
      if (st) st.textContent = `Finished (${meta})`;
      const metaEl = document.getElementById("build-meta-text");
      if (metaEl) metaEl.textContent = dur;
      appendLog(
        "output-log",
        `\n[Process exited — ${meta} in ${dur}]\n`,
        msg.exitCode === 0 && !msg.timedOut ? "log-line-ok" : "log-line-err"
      );
      break;
    }
    default:
      break;
  }
}

export async function runBuild({ switchToOutput = true } = {}) {
  const active = getActiveTabObj();
  if (active && active.dirty) {
    await saveTab(active, { silent: true });
  }
  if (switchToOutput && showPanelFn) showPanelFn("output");

  state.isBuilding = true;
  updateRunUi();
  const st = document.getElementById("build-status-text");
  const metaEl = document.getElementById("build-meta-text");
  if (st) st.textContent = "Building…";
  if (metaEl) metaEl.textContent = "";
  appendLog("output-log", `\n>>> Building C++ project…\n`, "log-line-cmd");

  try {
    const body = active ? { activeFile: active.path } : {};
    const res = await api.post("/api/cpp/build", body);
    state.isBuilding = false;
    updateRunUi();

    if (res.command) {
      const cmdStr = Array.isArray(res.command) ? res.command.join(" ") : String(res.command);
      appendLog("output-log", `$ ${cmdStr}\n`, "log-line-meta");
    }
    if (res.stdout) appendLog("output-log", res.stdout, "log-line-out");
    if (res.stderr) appendLog("output-log", res.stderr, "log-line-err");

    setBuildDiagnostics(res.diagnostics || []);
    const dur = formatDuration(res.durationMs);
    if (metaEl) metaEl.textContent = dur;

    if (res.success) {
      state.lastBinaryPath = res.binaryPath || state.lastBinaryPath;
      if (st) st.textContent = `Build succeeded`;
      appendLog("output-log", `\nBuild succeeded (exit 0) in ${dur} -> ${res.binaryPath || "binary"}\n`, "log-line-ok");
    } else {
      if (st) st.textContent = `Build failed (exit ${res.exitCode})`;
      appendLog("output-log", `\nBuild failed (exit ${res.exitCode}) in ${dur}\n`, "log-line-err");
    }
    return res;
  } catch (err) {
    state.isBuilding = false;
    updateRunUi();
    if (st) st.textContent = "Build error";
    appendLog("output-log", `\nBuild request failed: ${err.message}\n`, "log-line-err");
    return null;
  }
}

export async function runProgram({ binaryPath = null } = {}) {
  if (showPanelFn) showPanelFn("output");
  const argsInput = document.getElementById("run-args-input");
  const stdinInput = document.getElementById("run-stdin-input");
  const args = splitArgs(argsInput ? argsInput.value : "");
  const stdin = stdinInput ? stdinInput.value : "";

  const rioOut = document.getElementById("runio-output-log");
  if (rioOut) rioOut.innerHTML = "";

  state.isRunning = true;
  updateRunUi();
  const st = document.getElementById("build-status-text");
  if (st) st.textContent = "Running…";
  appendLog("output-log", `\n>>> Running${args.length ? " " + args.join(" ") : ""}…\n`, "log-line-cmd");

  try {
    const payload = { args, stdin };
    if (binaryPath || state.lastBinaryPath) payload.binaryPath = binaryPath || state.lastBinaryPath;
    const res = await api.post("/api/cpp/run", payload);
    state.activeRunJobId = res.jobId || null;
    if (typeof res.exitCode === "number") {
      state.isRunning = false;
      state.activeRunJobId = null;
      updateRunUi();
      if (res.stdout) {
        appendLog("output-log", res.stdout, "log-line-out");
        appendLog("runio-output-log", res.stdout, "log-line-out");
      }
      if (res.stderr) {
        appendLog("output-log", res.stderr, "log-line-err");
        appendLog("runio-output-log", res.stderr, "log-line-err");
      }
      const dur = formatDuration(res.durationMs);
      if (st) st.textContent = `Finished (exit ${res.exitCode})`;
      const metaEl = document.getElementById("build-meta-text");
      if (metaEl) metaEl.textContent = dur;
    }
    return res;
  } catch (err) {
    state.isRunning = false;
    state.activeRunJobId = null;
    updateRunUi();
    if (st) st.textContent = "Run error";
    appendLog("output-log", `\nRun failed: ${err.message}\n`, "log-line-err");
    return null;
  }
}

export async function buildAndRun() {
  const res = await runBuild({ switchToOutput: true });
  if (res && res.success) {
    await runProgram({ binaryPath: res.binaryPath });
  }
}

export async function stopActiveProcess() {
  try {
    const payload = state.activeRunJobId ? { jobId: state.activeRunJobId } : {};
    await api.post("/api/cpp/stop", payload, { silent: true });
    state.isRunning = false;
    state.isBuilding = false;
    state.activeRunJobId = null;
    updateRunUi();
    appendLog("output-log", `\n[Stopped]\n`, "log-line-meta");
  } catch {
    // Ignore if already stopped
  }
}

export function sendLiveStdin() {
  const stdinInput = document.getElementById("run-stdin-input");
  const data = stdinInput ? stdinInput.value : "";
  if (!state.activeRunJobId || !eventsClientRef) {
    notify("No running program awaiting stdin", "warning", 2400);
    return;
  }
  const ok = eventsClientRef.send({
    type: "run_stdin",
    jobId: state.activeRunJobId,
    data: data.endsWith("\n") ? data : data + "\n",
  });
  if (ok) appendLog("output-log", `[stdin] ${data}\n`, "log-line-meta");
}

export function openNewProjectWizard() {
  let selectedTemplate = "hello";
  const form = document.createElement("form");
  const body = document.createElement("div");
  body.className = "modal-body";
  body.innerHTML = `
    <div class="form-field">
      <label for="newproj-name">Project Name</label>
      <input id="newproj-name" type="text" placeholder="my_cpp_app" value="my_cpp_app" required>
    </div>
    <div class="form-field">
      <label for="newproj-parent">Parent Directory</label>
      <input id="newproj-parent" type="text" placeholder="Parent folder path">
      <span class="form-hint">A new subfolder with your project name will be created here.</span>
    </div>
    <div class="form-field">
      <label>Project Template</label>
      <div class="template-grid">
        <button type="button" class="template-card selected" data-template="hello">
          <strong>hello</strong>
          <span>Single-file C++20 Hello World starter with codenova.json.</span>
        </button>
        <button type="button" class="template-card" data-template="multifile">
          <strong>multifile</strong>
          <span>Header/source layout (include/ + src/) + CMakeLists.txt.</span>
        </button>
        <button type="button" class="template-card" data-template="algo">
          <strong>algo</strong>
          <span>C++20 Dijkstra/BFS algorithms starter with fast I/O &amp; sample input.</span>
        </button>
      </div>
    </div>
  `;

  const parentEl = body.querySelector("#newproj-parent");
  parentEl.value = state.workspace || ".";

  body.querySelectorAll(".template-card").forEach((card) => {
    card.addEventListener("click", () => {
      selectedTemplate = card.getAttribute("data-template") || "hello";
      body.querySelectorAll(".template-card").forEach((c) => {
        c.classList.toggle("selected", c === card);
      });
    });
  });

  const footer = document.createElement("div");
  footer.className = "modal-footer";
  const cancelBtn = document.createElement("button");
  cancelBtn.type = "button";
  cancelBtn.className = "btn";
  cancelBtn.textContent = "Cancel";
  cancelBtn.addEventListener("click", () => closeModal(true));

  const createBtn = document.createElement("button");
  createBtn.type = "submit";
  createBtn.className = "btn primary";
  createBtn.textContent = "Create Project";
  footer.append(cancelBtn, createBtn);

  form.append(body, footer);
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const name = body.querySelector("#newproj-name").value.trim();
    const parentDir = parentEl.value.trim();
    if (!name || !parentDir) return;
    try {
      const res = await api.post("/api/workspace/new-cpp", {
        parentDir,
        name,
        template: selectedTemplate,
      });
      closeModal(true);
      notify(`Created C++ project: ${name}`, "success");
      if (res && res.workspace) {
        await api.post("/api/workspace/open", { path: res.workspace }, { silent: true });
        emit("workspace:changed");
      }
    } catch {
      // Toast shown by api.js
    }
  });

  openModal({
    title: "New C++ Project",
    ariaLabel: "New C++ Project",
    bodyEl: form,
    className: "wide",
    initialFocus: body.querySelector("#newproj-name"),
  });
}

export function initBuildControls() {
  document.getElementById("btn-build")?.addEventListener("click", () => runBuild());
  document.getElementById("btn-build-run")?.addEventListener("click", () => buildAndRun());
  document.getElementById("btn-stop-run")?.addEventListener("click", () => stopActiveProcess());
  document.getElementById("btn-output-clear")?.addEventListener("click", () => clearOutputLog());
  document.getElementById("runio-btn-build")?.addEventListener("click", () => runBuild());
  document.getElementById("runio-btn-run")?.addEventListener("click", () => runProgram());
  document.getElementById("runio-btn-buildrun")?.addEventListener("click", () => buildAndRun());
  document.getElementById("runio-btn-stop")?.addEventListener("click", () => stopActiveProcess());
  document.getElementById("runio-btn-send-stdin")?.addEventListener("click", () => sendLiveStdin());
}
