// Multi-tab pixel-locked overlay code editor with IME safety, undo/redo,
// smart indent, auto-pairs, line ops, find/replace, go-to-line, format,
// symbol outline, completion popup, hover tooltip, go-to-definition,
// diagnostic squigglies, breakpoint gutter & minimap canvas.

import { api, notify } from "./api.js";
import { state, on, emit, getActiveTabObj } from "./state.js";
import {
  clamp,
  debounce,
  escapeHtml,
  isCommentHashLang,
  languageDisplayName,
  lineColFromOffset,
  offsetFromLineCol,
} from "./utils.js";
import { highlightCode } from "./highlight_other.js";
import { getDiagnosticsForFile } from "./problems.js";
import { getBreakpointLinesForFile, toggleBreakpoint } from "./debug.js";
import { requestDiagnosticsDebounced, requestCompletion, requestHover, requestDefinition } from "./lsp.js";
import { openFileTab, saveTab } from "./tabs.js";
import { openModal, closeModal, showPromptDialog } from "./palette.js";

const AUTO_PAIRS = { "(": ")", "[": "]", "{": "}", '"': '"', "'": "'" };
const CLOSERS = new Set([")", "]", "}", '"', "'"]);

let taEl = null;
let preEl = null;
let codeEl = null;
let gutterInnerEl = null;
let activeLineEl = null;
let minimapCanvas = null;
let minimapViewport = null;
let completionEl = null;
let hoverEl = null;

let isComposing = false;
let lastGutterSig = "";
let lastUndoTime = 0;

// Find & Replace state
const findState = {
  open: false,
  replaceOpen: false,
  query: "",
  caseSensitive: false,
  regex: false,
  matches: [], // [{ start, end }]
  activeIdx: -1,
  error: "",
};

// Completion popup state
let compItems = [];
let compIdx = 0;
let compReplaceStart = 0;

function syncScroll() {
  if (!taEl || !preEl) return;
  preEl.scrollTop = taEl.scrollTop;
  preEl.scrollLeft = taEl.scrollLeft;
  if (gutterInnerEl) {
    gutterInnerEl.style.transform = `translateY(${-taEl.scrollTop}px)`;
  }
  updateActiveLinePosition();
  updateMinimapViewport();
  const tab = getActiveTabObj();
  if (tab) {
    tab.scrollTop = taEl.scrollTop;
    tab.scrollLeft = taEl.scrollLeft;
  }
}

function updateActiveLinePosition() {
  if (!activeLineEl || !taEl) return;
  const lineH = parseFloat(getComputedStyle(taEl).lineHeight) || 22;
  const padTop = parseFloat(getComputedStyle(taEl).paddingTop) || 10;
  const y = padTop + (state.cursorLine - 1) * lineH - taEl.scrollTop;
  activeLineEl.style.top = `${y}px`;
  activeLineEl.style.height = `${lineH}px`;
}

function updateCursorStatus() {
  if (!taEl) return;
  const text = taEl.value;
  const pos = taEl.selectionStart || 0;
  const { line, col } = lineColFromOffset(text, pos);
  state.cursorLine = line;
  state.cursorCol = col;
  const tab = getActiveTabObj();
  if (tab) {
    tab.cursorStart = pos;
    tab.cursorEnd = taEl.selectionEnd || pos;
  }
  const el = document.getElementById("status-cursor");
  if (el) el.textContent = `Ln ${line}, Col ${col}`;
  updateActiveLinePosition();
  updateGutterActiveLine(line);
}

function updateGutterActiveLine(line) {
  if (!gutterInnerEl) return;
  const prev = gutterInnerEl.querySelector(".gutter-line.active");
  if (prev) prev.classList.remove("active");
  const cur = gutterInnerEl.querySelector(`.gutter-line[data-line="${line}"]`);
  if (cur) cur.classList.add("active");
}

function countLines(text) {
  let n = 1;
  for (let i = 0; i < text.length; i++) {
    if (text.charCodeAt(i) === 10) n++;
  }
  return n;
}

function renderGutter() {
  if (!gutterInnerEl || !taEl) return;
  const tab = getActiveTabObj();
  const lines = countLines(taEl.value);
  const bpSet = tab ? getBreakpointLinesForFile(tab.path) : new Set();
  const diagMap = new Map();
  if (tab) {
    const rank = { error: 3, warning: 2, note: 1 };
    for (const d of getDiagnosticsForFile(tab.path)) {
      const ln = Number(d.line) || 1;
      const prev = diagMap.get(ln);
      if (!prev || (rank[d.severity] || 0) > (rank[prev.severity] || 0)) {
        diagMap.set(ln, d);
      }
    }
  }

  const sig = `${tab?.path || ""}|${lines}|${[...bpSet].sort().join(",")}|${[...diagMap.entries()].map(([k, v]) => `${k}:${v.severity}`).join(",")}`;
  if (sig === lastGutterSig) {
    updateGutterActiveLine(state.cursorLine);
    return;
  }
  lastGutterSig = sig;

  const parts = new Array(lines);
  for (let i = 1; i <= lines; i++) {
    const hasBp = bpSet.has(i);
    const diag = diagMap.get(i);
    const cls = `gutter-line${hasBp ? " has-bp" : ""}${i === state.cursorLine ? " active" : ""}`;
    const diagHtml = diag
      ? `<span class="gutter-diag-dot ${escapeHtml(diag.severity)}" title="${escapeHtml(diag.message)}"></span>`
      : "";
    parts[i - 1] = `<div class="${cls}" data-line="${i}"><span class="gutter-bp-dot" title="Toggle Breakpoint"></span>${diagHtml}<span class="line-number" data-line="${i}">${i}</span></div>`;
  }
  gutterInnerEl.innerHTML = parts.join("");
}

// Wrap character offset ranges safely inside existing highlighted text nodes
// without mutating visible text characters or injecting raw HTML.
function wrapRangesInCode(root, ranges) {
  if (!ranges || ranges.length === 0) return;
  const sorted = ranges
    .filter((r) => r.end > r.start)
    .sort((a, b) => a.start - b.start || b.end - a.end)
    .slice(0, 300);
  if (sorted.length === 0) return;

  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const textNodes = [];
  let offset = 0;
  let node;
  while ((node = walker.nextNode())) {
    const len = node.nodeValue.length;
    textNodes.push({ node, start: offset, end: offset + len });
    offset += len;
  }

  for (const tn of textNodes) {
    if (!tn.node.parentNode || tn.end <= tn.start) continue;
    const hits = [];
    for (const r of sorted) {
      if (r.end <= tn.start || r.start >= tn.end) continue;
      hits.push({
        start: Math.max(0, r.start - tn.start),
        end: Math.min(tn.node.nodeValue.length, r.end - tn.start),
        className: r.className,
      });
    }
    if (hits.length === 0) continue;

    hits.sort((a, b) => a.start - b.start || b.end - a.end);
    const val = tn.node.nodeValue;
    const frag = document.createDocumentFragment();
    let cursor = 0;
    for (const h of hits) {
      if (h.start < cursor) continue;
      if (h.start > cursor) frag.appendChild(document.createTextNode(val.slice(cursor, h.start)));
      const mark = document.createElement("span");
      mark.className = h.className;
      mark.textContent = val.slice(h.start, h.end);
      frag.appendChild(mark);
      cursor = h.end;
    }
    if (cursor < val.length) frag.appendChild(document.createTextNode(val.slice(cursor)));
    tn.node.parentNode.replaceChild(frag, tn.node);
  }
}

function findMatchingBracketOffsets(text, pos) {
  const pairs = { "(": ")", "[": "]", "{": "}" };
  const rev = { ")": "(", "]": "[", "}": "{" };
  const checkAt = (idx) => {
    if (idx < 0 || idx >= text.length) return null;
    const ch = text[idx];
    if (pairs[ch]) {
      const close = pairs[ch];
      let depth = 0;
      for (let i = idx; i < Math.min(text.length, idx + 4000); i++) {
        if (text[i] === ch) depth++;
        else if (text[i] === close) {
          depth--;
          if (depth === 0) return [idx, i];
        }
      }
    } else if (rev[ch]) {
      const open = rev[ch];
      let depth = 0;
      for (let i = idx; i >= Math.max(0, idx - 4000); i--) {
        if (text[i] === ch) depth++;
        else if (text[i] === open) {
          depth--;
          if (depth === 0) return [i, idx];
        }
      }
    }
    return null;
  };
  return checkAt(pos - 1) || checkAt(pos);
}

function buildDiagnosticRanges(tab, text) {
  if (!tab) return [];
  const diags = getDiagnosticsForFile(tab.path);
  if (diags.length === 0) return [];
  const lines = text.split("\n");
  const lineOffsets = [0];
  for (let i = 0; i < lines.length; i++) {
    lineOffsets.push(lineOffsets[i] + lines[i].length + 1);
  }
  const ranges = [];
  for (const d of diags) {
    const lnIdx = clamp((Number(d.line) || 1) - 1, 0, Math.max(0, lines.length - 1));
    const lineLen = lines[lnIdx]?.length || 0;
    const startCol = clamp((Number(d.col) || 1) - 1, 0, Math.max(0, lineLen));
    const start = lineOffsets[lnIdx] + startCol;
    let end = d.endCol ? lineOffsets[lnIdx] + clamp(d.endCol - 1, startCol + 1, lineLen) : start + 4;
    end = clamp(end, start, lineOffsets[lnIdx] + Math.max(lineLen, 1));
    if (end > start) {
      const sev = d.severity === "warning" ? "warning" : d.severity === "note" ? "note" : "error";
      ranges.push({ start, end, className: `diag-squiggly-${sev}` });
    }
  }
  return ranges;
}

function renderHighlight() {
  if (!taEl || !codeEl) return;
  const tab = getActiveTabObj();
  const text = taEl.value;
  const lang = tab ? tab.language : "plaintext";

  // Append trailing newline so <pre> never collapses a trailing empty line relative to <textarea>.
  const highlighted = highlightCode(text, lang) + (text.endsWith("\n") ? "\n" : "");
  codeEl.innerHTML = highlighted;

  // Apply non-metric-shifting overlays for smaller/normal files (< 150 KB)
  if (text.length < 150000) {
    const ranges = [];
    if (findState.open && findState.matches.length > 0) {
      findState.matches.forEach((m, idx) => {
        ranges.push({
          start: m.start,
          end: m.end,
          className: idx === findState.activeIdx ? "find-match active" : "find-match",
        });
      });
    }
    const diagRanges = buildDiagnosticRanges(tab, text);
    ranges.push(...diagRanges);
    const pair = findMatchingBracketOffsets(text, taEl.selectionStart || 0);
    if (pair) {
      ranges.push({ start: pair[0], end: pair[0] + 1, className: "bracket-match" });
      ranges.push({ start: pair[1], end: pair[1] + 1, className: "bracket-match" });
    }
    wrapRangesInCode(codeEl, ranges);
  }

  renderGutter();
  scheduleMinimapRender();
}

let minimapTimer = null;
function scheduleMinimapRender() {
  if (minimapTimer !== null) return;
  minimapTimer = requestAnimationFrame(() => {
    minimapTimer = null;
    renderMinimap();
  });
}

function renderMinimap() {
  if (!minimapCanvas || !taEl) return;
  if (state.settings.minimap === false) return;
  const parent = minimapCanvas.parentElement;
  if (!parent || parent.classList.contains("hidden")) return;

  const w = Math.max(40, parent.clientWidth);
  const h = Math.max(40, parent.clientHeight);
  const dpr = window.devicePixelRatio || 1;
  if (minimapCanvas.width !== Math.round(w * dpr) || minimapCanvas.height !== Math.round(h * dpr)) {
    minimapCanvas.width = Math.round(w * dpr);
    minimapCanvas.height = Math.round(h * dpr);
  }
  const ctx = minimapCanvas.getContext("2d");
  if (!ctx) return;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);

  const lines = taEl.value.split("\n");
  const isLight = state.settings.theme === "light";
  const lineStep = Math.max(2, Math.min(3.2, h / Math.max(lines.length, 40)));
  const maxLines = Math.min(lines.length, Math.floor(h / lineStep));

  for (let i = 0; i < maxLines; i++) {
    const srcIdx = lines.length > maxLines ? Math.floor((i / maxLines) * lines.length) : i;
    const raw = lines[srcIdx];
    const trimmed = raw.trimStart();
    if (!trimmed) continue;
    const indent = Math.min(20, raw.length - trimmed.length);
    const barLen = Math.min(w - 8 - indent * 0.9, Math.max(4, trimmed.length * 0.95));
    const y = i * lineStep + 2;
    if (trimmed.startsWith("//") || trimmed.startsWith("#")) {
      ctx.fillStyle = isLight ? "rgba(100,116,139,0.45)" : "rgba(108,118,137,0.55)";
    } else if (/^(int|void|auto|class|struct|return|if|for|while|constexpr|template|namespace)\b/.test(trimmed)) {
      ctx.fillStyle = isLight ? "rgba(124,58,237,0.48)" : "rgba(198,120,221,0.55)";
    } else {
      ctx.fillStyle = isLight ? "rgba(30,41,59,0.34)" : "rgba(215,218,224,0.38)";
    }
    ctx.fillRect(4 + indent * 0.9, y, barLen, Math.max(1.5, lineStep - 1));
  }

  updateMinimapViewport();
}

function updateMinimapViewport() {
  if (!minimapViewport || !taEl) return;
  const sh = Math.max(1, taEl.scrollHeight);
  const ch = Math.max(1, taEl.clientHeight);
  const mh = minimapViewport.parentElement?.clientHeight || 1;
  const ratio = Math.min(1, ch / sh);
  const vpH = Math.max(18, mh * ratio);
  const maxScroll = Math.max(1, sh - ch);
  const top = (taEl.scrollTop / maxScroll) * Math.max(0, mh - vpH);
  minimapViewport.style.height = `${vpH}px`;
  minimapViewport.style.top = `${top}px`;
}

function pushUndoSnapshot(tab, force = false) {
  if (!tab || !taEl) return;
  const now = performance.now();
  const top = tab.undoStack[tab.undoStack.length - 1];
  if (top && top.content === tab.content) return;
  if (!force && top && now - lastUndoTime < 350) return;
  tab.undoStack.push({
    content: tab.content,
    start: tab.cursorStart ?? (taEl.selectionStart || 0),
    end: tab.cursorEnd ?? (taEl.selectionEnd || 0),
  });
  if (tab.undoStack.length > 200) tab.undoStack.shift();
  tab.redoStack = [];
  lastUndoTime = now;
}

const debouncedAutoSave = debounce(() => {
  const tab = getActiveTabObj();
  if (state.settings.autoSave && tab && tab.dirty) {
    saveTab(tab, { silent: true });
  }
}, 900);

function applyContentChange(tab, newValue, selStart, selEnd, { recordUndo = true } = {}) {
  if (!tab || !taEl) return;
  if (recordUndo) pushUndoSnapshot(tab, true);
  taEl.value = newValue;
  tab.content = newValue;
  tab.dirty = tab.content !== tab.savedContent;
  taEl.setSelectionRange(selStart, selEnd);
  emit("tab:dirty-changed", tab);
  if (findState.open) recomputeFindMatches(false);
  renderHighlight();
  updateCursorStatus();
  syncScroll();
  requestDiagnosticsDebounced(tab.path, tab.content, tab.language);
  debouncedAutoSave();
}

export function performUndo() {
  const tab = getActiveTabObj();
  if (!tab || !taEl || tab.undoStack.length === 0) return;
  const prev = tab.undoStack.pop();
  tab.redoStack.push({
    content: tab.content,
    start: taEl.selectionStart || 0,
    end: taEl.selectionEnd || 0,
  });
  taEl.value = prev.content;
  tab.content = prev.content;
  tab.dirty = tab.content !== tab.savedContent;
  taEl.setSelectionRange(prev.start, prev.end);
  emit("tab:dirty-changed", tab);
  renderHighlight();
  updateCursorStatus();
  syncScroll();
}

export function performRedo() {
  const tab = getActiveTabObj();
  if (!tab || !taEl || tab.redoStack.length === 0) return;
  const next = tab.redoStack.pop();
  tab.undoStack.push({
    content: tab.content,
    start: taEl.selectionStart || 0,
    end: taEl.selectionEnd || 0,
  });
  taEl.value = next.content;
  tab.content = next.content;
  tab.dirty = tab.content !== tab.savedContent;
  taEl.setSelectionRange(next.start, next.end);
  emit("tab:dirty-changed", tab);
  renderHighlight();
  updateCursorStatus();
  syncScroll();
}

function getIndentUnit() {
  const size = clamp(Number(state.settings.tabSize) || 4, 1, 16);
  return " ".repeat(size);
}

function toggleLineComment() {
  const tab = getActiveTabObj();
  if (!tab || !taEl) return;
  const text = taEl.value;
  const start = taEl.selectionStart || 0;
  const end = taEl.selectionEnd || 0;
  const prefix = isCommentHashLang(tab.language) ? "#" : "//";

  const lineStart = text.lastIndexOf("\n", start - 1) + 1;
  let lineEnd = text.indexOf("\n", end);
  if (lineEnd === -1) lineEnd = text.length;

  const block = text.slice(lineStart, lineEnd);
  const lines = block.split("\n");
  const nonEmpty = lines.filter((l) => l.trim().length > 0);
  const allCommented = nonEmpty.length > 0 && nonEmpty.every((l) => l.trimStart().startsWith(prefix));

  const updated = lines.map((line) => {
    if (allCommented) {
      const idx = line.indexOf(prefix);
      if (idx === -1) return line;
      const after = line[idx + prefix.length] === " " ? idx + prefix.length + 1 : idx + prefix.length;
      return line.slice(0, idx) + line.slice(after);
    }
    return line.length === 0 ? `${prefix}` : `${prefix} ${line}`;
  });
  const replaced = updated.join("\n");
  const nextVal = text.slice(0, lineStart) + replaced + text.slice(lineEnd);
  applyContentChange(tab, nextVal, lineStart, lineStart + replaced.length);
}

function moveSelectedLines(dir) {
  const tab = getActiveTabObj();
  if (!tab || !taEl) return;
  const text = taEl.value;
  const lines = text.split("\n");
  const sPos = lineColFromOffset(text, taEl.selectionStart || 0);
  const ePos = lineColFromOffset(text, taEl.selectionEnd || 0);
  const firstIdx = sPos.line - 1;
  const lastIdx = ePos.line - 1;

  if (dir < 0 && firstIdx === 0) return;
  if (dir > 0 && lastIdx >= lines.length - 1) return;

  if (dir < 0) {
    const moved = lines.splice(firstIdx - 1, 1)[0];
    lines.splice(lastIdx, 0, moved);
    const nextText = lines.join("\n");
    const newStart = offsetFromLineCol(nextText, sPos.line - 1, sPos.col);
    const newEnd = offsetFromLineCol(nextText, ePos.line - 1, ePos.col);
    applyContentChange(tab, nextText, newStart, newEnd);
  } else {
    const moved = lines.splice(lastIdx + 1, 1)[0];
    lines.splice(firstIdx, 0, moved);
    const nextText = lines.join("\n");
    const newStart = offsetFromLineCol(nextText, sPos.line + 1, sPos.col);
    const newEnd = offsetFromLineCol(nextText, ePos.line + 1, ePos.col);
    applyContentChange(tab, nextText, newStart, newEnd);
  }
}

function duplicateSelectedLines() {
  const tab = getActiveTabObj();
  if (!tab || !taEl) return;
  const text = taEl.value;
  const sPos = lineColFromOffset(text, taEl.selectionStart || 0);
  const ePos = lineColFromOffset(text, taEl.selectionEnd || 0);
  const lines = text.split("\n");
  const slice = lines.slice(sPos.line - 1, ePos.line);
  lines.splice(ePos.line, 0, ...slice);
  const nextText = lines.join("\n");
  const offsetDelta = slice.length;
  applyContentChange(
    tab,
    nextText,
    offsetFromLineCol(nextText, sPos.line + offsetDelta, sPos.col),
    offsetFromLineCol(nextText, ePos.line + offsetDelta, ePos.col)
  );
}

export function jumpToLineCol(line, col = 1) {
  if (!taEl) return;
  const text = taEl.value;
  const totalLines = countLines(text);
  const clampedLine = clamp(Math.floor(Number(line) || 1), 1, totalLines);
  const clampedCol = Math.max(1, Math.floor(Number(col) || 1));
  const off = offsetFromLineCol(text, clampedLine, clampedCol);
  taEl.focus();
  taEl.setSelectionRange(off, off);

  const lineH = parseFloat(getComputedStyle(taEl).lineHeight) || 22;
  const targetTop = Math.max(0, (clampedLine - 1) * lineH - taEl.clientHeight / 2 + lineH);
  taEl.scrollTop = targetTop;
  syncScroll();
  updateCursorStatus();
}

export async function openGoToLineDialog() {
  const tab = getActiveTabObj();
  if (!tab || !taEl) return;
  const rawCount = countLines(taEl.value);
  const total = taEl.value.endsWith("\n") && rawCount > 1 ? rawCount - 1 : rawCount;
  const raw = await showPromptDialog({
    title: "Go to Line",
    label: `Line number (1–${total})`,
    defaultValue: String(Math.min(state.cursorLine, total)),
    placeholder: "e.g. 42",
    confirmLabel: "Go",
  });
  if (raw === null) return;
  const trimmed = raw.trim();
  const parsed = Number(trimmed);
  if (!trimmed || !Number.isFinite(parsed)) {
    // Keep current valid line within [1..total]
    jumpToLineCol(clamp(state.cursorLine, 1, total), state.cursorCol);
    return;
  }
  const target = clamp(Math.trunc(parsed), 1, total);
  jumpToLineCol(target, 1);
}

export async function formatActiveDocument() {
  const tab = getActiveTabObj();
  if (!tab || !taEl) return;
  try {
    const res = await api.post("/api/cpp/format", { path: tab.path, content: tab.content });
    if (res && typeof res.formatted === "string" && res.formatted !== tab.content) {
      const pos = Math.min(taEl.selectionStart || 0, res.formatted.length);
      applyContentChange(tab, res.formatted, pos, pos);
      notify("Document formatted", "success", 2000);
    } else if (res && res.available === false) {
      notify(res.message || "clang-format is not available", "warning", 3000);
    }
  } catch {
    // Error toast handled
  }
}

export async function openSymbolOutlineDialog() {
  const tab = getActiveTabObj();
  if (!tab) return;
  const body = document.createElement("div");
  body.className = "modal-body";
  body.innerHTML = `<div class="pane-empty">Loading symbols…</div>`;

  openModal({
    title: `Go to Symbol — ${tab.name}`,
    ariaLabel: "Go to Symbol",
    bodyEl: body,
    topAnchor: true,
  });

  try {
    const res = await api.get(`/api/cpp/symbols?path=${encodeURIComponent(tab.path)}`);
    const symbols = Array.isArray(res.symbols) ? res.symbols : [];
    body.innerHTML = "";
    if (symbols.length === 0) {
      body.innerHTML = `<div class="pane-empty">No symbols found in ${escapeHtml(tab.name)}.</div>`;
      return;
    }
    const list = document.createElement("div");
    list.className = "palette-list";
    list.setAttribute("role", "listbox");
    list.setAttribute("aria-label", "Symbols");
    for (const sym of symbols) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "palette-option";
      btn.setAttribute("role", "option");
      const scope = sym.scope ? `${sym.scope}::` : "";
      btn.innerHTML = `
        <div class="palette-option-main">
          <span class="palette-option-label">${escapeHtml(scope + sym.name)}</span>
          <span class="palette-option-sub">${escapeHtml(sym.kind || "symbol")}</span>
        </div>
        <kbd>Ln ${Number(sym.line) || 1}</kbd>
      `;
      btn.addEventListener("click", () => {
        closeModal(true);
        jumpToLineCol(Number(sym.line) || 1, Number(sym.col) || 1);
      });
      list.appendChild(btn);
    }
    body.appendChild(list);
  } catch (err) {
    body.innerHTML = `<div class="find-error">${escapeHtml(err.message || "Failed to load symbols")}</div>`;
  }
}

// Find & Replace
export function openFindWidget(withReplace = false) {
  const widget = document.getElementById("find-widget");
  const replaceRow = document.getElementById("replace-row");
  const input = document.getElementById("find-input");
  const replaceInput = document.getElementById("replace-input");
  if (!widget || !input) return;
  const wasOpen = findState.open;
  findState.open = true;
  findState.replaceOpen = withReplace;
  widget.classList.remove("hidden");
  replaceRow?.classList.toggle("hidden", !withReplace);

  if (!wasOpen && taEl && taEl.selectionEnd > taEl.selectionStart) {
    const sel = taEl.value.slice(taEl.selectionStart, taEl.selectionEnd);
    if (!sel.includes("\n")) input.value = sel;
  }
  findState.query = input.value;
  recomputeFindMatches(!wasOpen);
  if (wasOpen && withReplace && replaceInput) {
    replaceInput.focus();
    replaceInput.select();
  } else {
    input.focus();
    input.select();
  }
}

export function closeFindWidget() {
  const widget = document.getElementById("find-widget");
  if (widget) widget.classList.add("hidden");
  findState.open = false;
  findState.matches = [];
  findState.activeIdx = -1;
  renderHighlight();
  taEl?.focus();
}

function buildFindRegex(query, caseSensitive, regex) {
  if (!query) return { re: null, error: "" };
  const flags = caseSensitive ? "g" : "gi";
  try {
    const source = regex ? query : query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    return { re: new RegExp(source, flags), error: "" };
  } catch (err) {
    return { re: null, error: err.message || "Invalid regex" };
  }
}

function recomputeFindMatches(jump = false) {
  const errEl = document.getElementById("find-error");
  const countEl = document.getElementById("find-count");
  findState.matches = [];
  findState.error = "";

  if (!taEl || !findState.query) {
    if (errEl) errEl.classList.add("hidden");
    if (countEl) countEl.textContent = "0/0";
    renderHighlight();
    return;
  }

  const { re, error } = buildFindRegex(findState.query, findState.caseSensitive, findState.regex);
  if (error) {
    findState.error = error;
    if (errEl) {
      errEl.textContent = error;
      errEl.classList.remove("hidden");
    }
    if (countEl) countEl.textContent = "0/0";
    renderHighlight();
    return;
  }
  if (errEl) errEl.classList.add("hidden");

  const text = taEl.value;
  let m;
  let guard = 0;
  while ((m = re.exec(text)) !== null && guard++ < 5000) {
    if (m[0].length === 0) {
      re.lastIndex++;
      continue;
    }
    findState.matches.push({ start: m.index, end: m.index + m[0].length });
  }

  if (findState.matches.length === 0) {
    findState.activeIdx = -1;
    if (countEl) countEl.textContent = "0/0";
  } else {
    findState.activeIdx = clamp(findState.activeIdx, 0, findState.matches.length - 1);
    if (jump) selectFindMatch(findState.activeIdx);
    if (countEl) countEl.textContent = `${findState.activeIdx + 1}/${findState.matches.length}`;
  }
  renderHighlight();
}

function selectFindMatch(idx) {
  if (!taEl || findState.matches.length === 0) return;
  const wrapped = ((idx % findState.matches.length) + findState.matches.length) % findState.matches.length;
  findState.activeIdx = wrapped;
  const m = findState.matches[wrapped];
  taEl.setSelectionRange(m.start, m.end);
  const { line } = lineColFromOffset(taEl.value, m.start);
  const lineH = parseFloat(getComputedStyle(taEl).lineHeight) || 22;
  taEl.scrollTop = Math.max(0, (line - 1) * lineH - taEl.clientHeight / 3);
  syncScroll();
  updateCursorStatus();
  const countEl = document.getElementById("find-count");
  if (countEl) countEl.textContent = `${wrapped + 1}/${findState.matches.length}`;
  renderHighlight();
}

function replaceCurrentMatch() {
  const tab = getActiveTabObj();
  const replEl = document.getElementById("replace-input");
  if (!tab || !taEl || !replEl || findState.activeIdx < 0) return;
  const m = findState.matches[findState.activeIdx];
  if (!m) return;
  const replacement = replEl.value;
  const next = taEl.value.slice(0, m.start) + replacement + taEl.value.slice(m.end);
  applyContentChange(tab, next, m.start, m.start + replacement.length);
  recomputeFindMatches(true);
}

function replaceAllMatches() {
  const tab = getActiveTabObj();
  const replEl = document.getElementById("replace-input");
  if (!tab || !taEl || !replEl || !findState.query) return;
  const { re, error } = buildFindRegex(findState.query, findState.caseSensitive, findState.regex);
  if (error || !re) return;
  const replacement = replEl.value;
  const next = taEl.value.replace(re, replacement);
  if (next !== taEl.value) {
    applyContentChange(tab, next, 0, 0);
    recomputeFindMatches(false);
  }
}

// Completion popup & Hover tooltip & F12 Definition
export function hideCompletionPopup() {
  if (completionEl) completionEl.classList.add("hidden");
  compItems = [];
}

export function hideHoverTooltip() {
  if (hoverEl) hoverEl.classList.add("hidden");
}

function positionPopupAtCursor(el) {
  if (!el || !taEl) return;
  const lineH = parseFloat(getComputedStyle(taEl).lineHeight) || 22;
  const charW = (parseFloat(getComputedStyle(taEl).fontSize) || 14) * 0.6;
  const top = clamp((state.cursorLine) * lineH + 12 - taEl.scrollTop, 10, Math.max(10, taEl.clientHeight - 120));
  const left = clamp((state.cursorCol - 1) * charW + 14 - taEl.scrollLeft, 10, Math.max(10, taEl.clientWidth - 260));
  el.style.top = `${top}px`;
  el.style.left = `${left}px`;
}

function renderCompletionList() {
  if (!completionEl) return;
  if (compItems.length === 0) {
    hideCompletionPopup();
    return;
  }
  completionEl.innerHTML = "";
  compItems.forEach((it, idx) => {
    const row = document.createElement("button");
    row.type = "button";
    row.className = "completion-item";
    row.setAttribute("role", "option");
    row.setAttribute("aria-selected", idx === compIdx ? "true" : "false");
    row.innerHTML = `
      <span>${escapeHtml(it.label || "")}</span>
      <span style="display:flex;align-items:center;gap:6px;">
        ${it.detail ? `<span class="completion-detail">${escapeHtml(it.detail)}</span>` : ""}
        <span class="completion-kind">${escapeHtml(it.kind || "item")}</span>
      </span>
    `;
    row.addEventListener("mousedown", (e) => {
      e.preventDefault();
      acceptCompletion(idx);
    });
    completionEl.appendChild(row);
  });
  positionPopupAtCursor(completionEl);
  completionEl.classList.remove("hidden");
}

function acceptCompletion(idx = compIdx) {
  const tab = getActiveTabObj();
  const item = compItems[idx];
  if (!tab || !taEl || !item) return;
  const insert = item.insertText || item.label || "";
  const pos = taEl.selectionStart || 0;
  const next = taEl.value.slice(0, compReplaceStart) + insert + taEl.value.slice(pos);
  const newPos = compReplaceStart + insert.length;
  hideCompletionPopup();
  applyContentChange(tab, next, newPos, newPos);
}

export async function triggerCompletion() {
  const tab = getActiveTabObj();
  if (!tab || !taEl) return;
  const pos = taEl.selectionStart || 0;
  const before = taEl.value.slice(0, pos);
  const wordMatch = before.match(/[A-Za-z_]\w*$/);
  compReplaceStart = wordMatch ? pos - wordMatch[0].length : pos;
  const { line, col } = lineColFromOffset(taEl.value, pos);
  const res = await requestCompletion(tab.path, line, col, taEl.value);
  const items = Array.isArray(res?.items) ? res.items : [];
  if (items.length === 0) {
    hideCompletionPopup();
    return;
  }
  compItems = items.slice(0, 40);
  compIdx = 0;
  renderCompletionList();
}

export async function triggerGoToDefinition() {
  const tab = getActiveTabObj();
  if (!tab || !taEl) return;
  const pos = taEl.selectionStart || 0;
  const { line, col } = lineColFromOffset(taEl.value, pos);
  const res = await requestDefinition(tab.path, line, col, taEl.value);
  const locs = Array.isArray(res?.locations) ? res.locations : [];
  if (!res?.available || locs.length === 0) {
    notify("No definition found", "info", 2200);
    return;
  }
  const first = locs[0];
  emit("file:jump", {
    path: first.path || tab.path,
    line: Number(first.line) || 1,
    col: Number(first.col) || 1,
  });
}

async function handleEditorHover(e) {
  const tab = getActiveTabObj();
  if (!tab || !taEl || !state.lspStatus?.available) return;
  if (tab.language !== "cpp" && tab.language !== "c") return;
  const rect = taEl.getBoundingClientRect();
  const lineH = parseFloat(getComputedStyle(taEl).lineHeight) || 22;
  const fontSz = parseFloat(getComputedStyle(taEl).fontSize) || 14;
  const charW = fontSz * 0.6;
  const padTop = parseFloat(getComputedStyle(taEl).paddingTop) || 10;
  const padLeft = parseFloat(getComputedStyle(taEl).paddingLeft) || 12;

  const relY = e.clientY - rect.top + taEl.scrollTop - padTop;
  const relX = e.clientX - rect.left + taEl.scrollLeft - padLeft;
  if (relY < 0 || relX < 0) return;
  const line = Math.floor(relY / lineH) + 1;
  const col = Math.floor(relX / charW) + 1;
  const res = await requestHover(tab.path, line, col, taEl.value);
  if (res && res.available && res.contents && hoverEl) {
    hoverEl.textContent = String(res.contents);
    hoverEl.style.left = `${clamp(e.clientX - rect.left + 8, 8, Math.max(8, rect.width - 320))}px`;
    hoverEl.style.top = `${clamp(e.clientY - rect.top + 18, 8, Math.max(8, rect.height - 120))}px`;
    hoverEl.classList.remove("hidden");
  } else {
    hideHoverTooltip();
  }
}

export function isEditorPopupOpen() {
  return (
    (completionEl && !completionEl.classList.contains("hidden")) ||
    (hoverEl && !hoverEl.classList.contains("hidden")) ||
    findState.open
  );
}

export function closeEditorPopups() {
  if (completionEl && !completionEl.classList.contains("hidden")) {
    hideCompletionPopup();
    return true;
  }
  if (hoverEl && !hoverEl.classList.contains("hidden")) {
    hideHoverTooltip();
    return true;
  }
  if (findState.open) {
    closeFindWidget();
    return true;
  }
  return false;
}

function loadActiveTabIntoEditor({ tab, jumpLine = null, jumpCol = 1 }) {
  const langBadge = document.getElementById("status-lang");
  if (!taEl || !tab) {
    if (langBadge) langBadge.textContent = "Plain Text";
    return;
  }
  taEl.value = tab.content;
  lastGutterSig = "";
  if (langBadge) langBadge.textContent = languageDisplayName(tab.language);
  renderHighlight();

  if (jumpLine !== null && jumpLine !== undefined) {
    jumpToLineCol(jumpLine, jumpCol);
  } else {
    taEl.setSelectionRange(tab.cursorStart || 0, tab.cursorEnd || 0);
    taEl.scrollTop = tab.scrollTop || 0;
    taEl.scrollLeft = tab.scrollLeft || 0;
    syncScroll();
    updateCursorStatus();
  }
  requestDiagnosticsDebounced(tab.path, tab.content, tab.language);
}

export function initEditor() {
  taEl = document.getElementById("editor-textarea");
  preEl = document.getElementById("editor-highlight");
  codeEl = document.getElementById("editor-code");
  gutterInnerEl = document.getElementById("gutter-inner");
  activeLineEl = document.getElementById("editor-active-line");
  minimapCanvas = document.getElementById("minimap-canvas");
  minimapViewport = document.getElementById("minimap-viewport");
  completionEl = document.getElementById("completion-popup");
  hoverEl = document.getElementById("hover-tooltip");

  if (!taEl) return;

  on("tab:activated", loadActiveTabIntoEditor);
  on("diagnostics:changed", () => {
    lastGutterSig = "";
    renderHighlight();
  });
  on("breakpoints:changed", () => {
    lastGutterSig = "";
    renderGutter();
  });
  on("settings:applied", () => {
    lastGutterSig = "";
    renderHighlight();
    syncScroll();
  });
  on("file:jump", async ({ path, line, col }) => {
    await openFileTab(path, { jumpLine: line || 1, jumpCol: col || 1 });
  });

  // Composition safety (Vietnamese / CJK IME)
  taEl.addEventListener("compositionstart", () => {
    isComposing = true;
  });
  taEl.addEventListener("compositionend", () => {
    isComposing = false;
    const tab = getActiveTabObj();
    if (!tab) return;
    tab.content = taEl.value;
    tab.dirty = tab.content !== tab.savedContent;
    emit("tab:dirty-changed", tab);
    renderHighlight();
    updateCursorStatus();
    syncScroll();
  });

  taEl.addEventListener("input", () => {
    const tab = getActiveTabObj();
    if (!tab) return;
    if (!isComposing) pushUndoSnapshot(tab, false);
    tab.content = taEl.value;
    tab.dirty = tab.content !== tab.savedContent;
    emit("tab:dirty-changed", tab);
    if (findState.open) recomputeFindMatches(false);
    renderHighlight();
    updateCursorStatus();
    syncScroll();
    if (!isComposing) {
      requestDiagnosticsDebounced(tab.path, tab.content, tab.language);
      debouncedAutoSave();
    }
  });

  taEl.addEventListener("scroll", syncScroll, { passive: true });
  taEl.addEventListener("click", () => {
    hideHoverTooltip();
    updateCursorStatus();
  });
  taEl.addEventListener("keyup", (e) => {
    if (!isComposing && e.key !== "Escape") updateCursorStatus();
  });

  const debouncedHover = debounce((e) => handleEditorHover(e), 480);
  taEl.addEventListener("mousemove", (e) => {
    debouncedHover(e);
  });
  taEl.addEventListener("mouseleave", () => {
    debouncedHover.cancel();
    hideHoverTooltip();
  });

  taEl.addEventListener("keydown", (e) => {
    if (isComposing || e.isComposing || e.keyCode === 229) return;
    const tab = getActiveTabObj();
    if (!tab) return;

    // Active completion popup navigation
    if (completionEl && !completionEl.classList.contains("hidden")) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        compIdx = (compIdx + 1) % compItems.length;
        renderCompletionList();
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        compIdx = (compIdx - 1 + compItems.length) % compItems.length;
        renderCompletionList();
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        acceptCompletion(compIdx);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        hideCompletionPopup();
        return;
      }
    }

    const ctrl = e.ctrlKey || e.metaKey;

    if (ctrl && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "z") {
      e.preventDefault();
      performUndo();
      return;
    }
    if (
      (ctrl && !e.altKey && e.key.toLowerCase() === "y") ||
      (ctrl && e.shiftKey && e.key.toLowerCase() === "z")
    ) {
      e.preventDefault();
      performRedo();
      return;
    }
    if (ctrl && !e.altKey && !e.shiftKey && e.key === "/") {
      e.preventDefault();
      toggleLineComment();
      return;
    }
    if (e.altKey && !ctrl && !e.shiftKey && e.key === "ArrowUp") {
      e.preventDefault();
      moveSelectedLines(-1);
      return;
    }
    if (e.altKey && !ctrl && !e.shiftKey && e.key === "ArrowDown") {
      e.preventDefault();
      moveSelectedLines(1);
      return;
    }
    if (e.altKey && e.shiftKey && !ctrl && e.key === "ArrowDown") {
      e.preventDefault();
      duplicateSelectedLines();
      return;
    }
    if (ctrl && e.key === " ") {
      e.preventDefault();
      triggerCompletion();
      return;
    }
    if (e.key === "F12") {
      e.preventDefault();
      triggerGoToDefinition();
      return;
    }

    // Tab / Shift+Tab
    if (e.key === "Tab") {
      e.preventDefault();
      const unit = getIndentUnit();
      const text = taEl.value;
      const start = taEl.selectionStart || 0;
      const end = taEl.selectionEnd || 0;
      if (start !== end || e.shiftKey) {
        const ls = text.lastIndexOf("\n", start - 1) + 1;
        let le = text.indexOf("\n", end);
        if (le === -1) le = text.length;
        const lines = text.slice(ls, le).split("\n");
        const nextLines = lines.map((line) => {
          if (e.shiftKey) {
            if (line.startsWith(unit)) return line.slice(unit.length);
            if (line.startsWith("\t")) return line.slice(1);
            return line.replace(/^ {1,4}/, (m) => m.slice(Math.min(m.length, unit.length)));
          }
          return unit + line;
        });
        const rep = nextLines.join("\n");
        applyContentChange(tab, text.slice(0, ls) + rep + text.slice(le), ls, ls + rep.length);
      } else {
        const next = text.slice(0, start) + unit + text.slice(end);
        applyContentChange(tab, next, start + unit.length, start + unit.length);
      }
      return;
    }

    // Smart Enter indent
    if (e.key === "Enter" && !ctrl && !e.altKey) {
      e.preventDefault();
      const text = taEl.value;
      const start = taEl.selectionStart || 0;
      const end = taEl.selectionEnd || 0;
      const ls = text.lastIndexOf("\n", start - 1) + 1;
      const lineBefore = text.slice(ls, start);
      const baseIndent = (lineBefore.match(/^[ \t]*/) || [""])[0];
      const prevChar = lineBefore.trimEnd().slice(-1);
      const nextChar = text[end] || "";
      const unit = getIndentUnit();

      if (prevChar === "{" && nextChar === "}") {
        const insert = `\n${baseIndent}${unit}\n${baseIndent}`;
        const caret = start + 1 + baseIndent.length + unit.length;
        applyContentChange(tab, text.slice(0, start) + insert + text.slice(end), caret, caret);
        return;
      }
      const extra = prevChar === "{" || prevChar === ":" || prevChar === "(" ? unit : "";
      const insert = `\n${baseIndent}${extra}`;
      applyContentChange(
        tab,
        text.slice(0, start) + insert + text.slice(end),
        start + insert.length,
        start + insert.length
      );
      return;
    }

    // Backspace removes empty auto-pair
    if (e.key === "Backspace" && !ctrl && !e.altKey) {
      const start = taEl.selectionStart || 0;
      const end = taEl.selectionEnd || 0;
      if (start === end && start > 0) {
        const prev = taEl.value[start - 1];
        const next = taEl.value[start];
        if (AUTO_PAIRS[prev] && AUTO_PAIRS[prev] === next) {
          e.preventDefault();
          applyContentChange(
            tab,
            taEl.value.slice(0, start - 1) + taEl.value.slice(start + 1),
            start - 1,
            start - 1
          );
          return;
        }
      }
    }

    // Auto-pair insertion / closer skip
    if (!ctrl && !e.altKey && e.key.length === 1) {
      const text = taEl.value;
      const start = taEl.selectionStart || 0;
      const end = taEl.selectionEnd || 0;

      if (CLOSERS.has(e.key) && start === end && text[start] === e.key) {
        e.preventDefault();
        taEl.setSelectionRange(start + 1, start + 1);
        updateCursorStatus();
        return;
      }
      if (AUTO_PAIRS[e.key]) {
        const close = AUTO_PAIRS[e.key];
        e.preventDefault();
        const selected = text.slice(start, end);
        const inserted = e.key + selected + close;
        const next = text.slice(0, start) + inserted + text.slice(end);
        const newStart = start + 1;
        const newEnd = end + 1;
        applyContentChange(tab, next, newStart, newEnd);
      }
    }
  });

  // Gutter click toggles breakpoint
  gutterInnerEl?.addEventListener("click", (e) => {
    const row = e.target.closest(".gutter-line[data-line]");
    const tab = getActiveTabObj();
    if (!row || !tab) return;
    const line = Number(row.getAttribute("data-line"));
    if (line > 0) toggleBreakpoint(tab.path, line);
  });

  // Minimap click jumps viewport
  const minimapWrap = document.getElementById("editor-minimap");
  minimapWrap?.addEventListener("click", (e) => {
    if (!taEl) return;
    const rect = minimapWrap.getBoundingClientRect();
    const frac = clamp((e.clientY - rect.top) / Math.max(1, rect.height), 0, 1);
    taEl.scrollTop = frac * Math.max(0, taEl.scrollHeight - taEl.clientHeight);
    syncScroll();
  });

  // Find widget bindings
  const findInput = document.getElementById("find-input");
  findInput?.addEventListener("input", () => {
    findState.query = findInput.value;
    findState.activeIdx = 0;
    recomputeFindMatches(false);
  });
  findInput?.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      if (e.shiftKey) selectFindMatch(findState.activeIdx - 1);
      else selectFindMatch(findState.activeIdx + 1);
    } else if (e.key === "Escape") {
      e.preventDefault();
      closeFindWidget();
    }
  });

  document.getElementById("find-case")?.addEventListener("click", (e) => {
    findState.caseSensitive = !findState.caseSensitive;
    e.currentTarget.setAttribute("aria-pressed", findState.caseSensitive ? "true" : "false");
    recomputeFindMatches(false);
  });
  document.getElementById("find-regex")?.addEventListener("click", (e) => {
    findState.regex = !findState.regex;
    e.currentTarget.setAttribute("aria-pressed", findState.regex ? "true" : "false");
    recomputeFindMatches(false);
  });
  document.getElementById("find-prev")?.addEventListener("click", () => {
    selectFindMatch(findState.activeIdx - 1);
  });
  document.getElementById("find-next")?.addEventListener("click", () => {
    selectFindMatch(findState.activeIdx + 1);
  });
  document.getElementById("find-close")?.addEventListener("click", closeFindWidget);
  document.getElementById("replace-one")?.addEventListener("click", replaceCurrentMatch);
  document.getElementById("replace-all")?.addEventListener("click", replaceAllMatches);

  document.getElementById("status-cursor")?.addEventListener("click", openGoToLineDialog);
}
