// Integrated multi-session PTY terminal with genuine ANSI SGR 16/256/truecolor
// parser, cursor movement, scrollback buffer, OSC stripping & ResizeObserver.

import { TerminalSocket } from "./api.js";
import { escapeHtml } from "./utils.js";

const MAX_SCROLLBACK = 1200;

function defaultAttr() {
  return {
    fg: null, // null | { kind: 'idx'|'rgb', val }
    bg: null,
    bold: false,
    dim: false,
    italic: false,
    underline: false,
    inverse: false,
    hidden: false,
    strike: false,
  };
}

function cloneAttr(a) {
  return { ...a };
}

function sameAttr(a, b) {
  if (
    a.bold !== b.bold ||
    a.dim !== b.dim ||
    a.italic !== b.italic ||
    a.underline !== b.underline ||
    a.inverse !== b.inverse ||
    a.hidden !== b.hidden ||
    a.strike !== b.strike
  ) {
    return false;
  }
  const eqColor = (x, y) => {
    if (x === y) return true;
    if (!x || !y) return false;
    return x.kind === y.kind && x.val === y.val;
  };
  return eqColor(a.fg, b.fg) && eqColor(a.bg, b.bg);
}

function color256ToHex(n) {
  const idx = Math.max(0, Math.min(255, n | 0));
  if (idx < 16) return null; // handled by CSS class ansi-fg-n / ansi-bg-n
  if (idx >= 232) {
    const v = 8 + (idx - 232) * 10;
    const h = v.toString(16).padStart(2, "0");
    return `#${h}${h}${h}`;
  }
  const c = idx - 16;
  const levels = [0, 95, 135, 175, 215, 255];
  const r = levels[Math.floor(c / 36)];
  const g = levels[Math.floor((c % 36) / 6)];
  const b = levels[c % 6];
  return `#${r.toString(16).padStart(2, "0")}${g.toString(16).padStart(2, "0")}${b.toString(16).padStart(2, "0")}`;
}

function attrToClassAndStyle(attr) {
  const classes = [];
  const styles = [];
  let fg = attr.fg;
  let bg = attr.bg;
  if (attr.inverse) {
    const tmp = fg;
    fg = bg || { kind: "css", val: "var(--bg-terminal)" };
    bg = tmp || { kind: "css", val: "var(--fg)" };
  }
  if (attr.bold) classes.push("ansi-bold");
  if (attr.dim) classes.push("ansi-dim");
  if (attr.italic) classes.push("ansi-italic");
  if (attr.underline) classes.push("ansi-underline");
  if (attr.strike) classes.push("ansi-strike");
  if (attr.hidden) classes.push("ansi-hidden");

  if (fg) {
    if (fg.kind === "idx" && fg.val >= 0 && fg.val < 16) classes.push(`ansi-fg-${fg.val}`);
    else if (fg.kind === "idx") {
      const hex = color256ToHex(fg.val);
      if (hex) styles.push(`color:${hex}`);
    } else if (fg.kind === "rgb") styles.push(`color:rgb(${fg.val})`);
    else if (fg.kind === "css") styles.push(`color:${fg.val}`);
  }
  if (bg) {
    if (bg.kind === "idx" && bg.val >= 0 && bg.val < 16) classes.push(`ansi-bg-${bg.val}`);
    else if (bg.kind === "idx") {
      const hex = color256ToHex(bg.val);
      if (hex) styles.push(`background-color:${hex}`);
    } else if (bg.kind === "rgb") styles.push(`background-color:rgb(${bg.val})`);
    else if (bg.kind === "css") styles.push(`background-color:${bg.val}`);
  }
  return {
    className: classes.join(" "),
    style: styles.join(";"),
  };
}

class AnsiScreen {
  constructor(cols = 100, rows = 20) {
    this.cols = cols;
    this.rows = rows;
    this.lines = [[]]; // array of cell arrays { ch, attr }
    this.scrollback = [];
    this.row = 0;
    this.col = 0;
    this.savedRow = 0;
    this.savedCol = 0;
    this.attr = defaultAttr();
    // Parser state: 'normal' | 'esc' | 'csi' | 'osc' | 'osc_esc'
    this.pState = "normal";
    this.buf = "";
  }

  ensureRow(r) {
    while (this.lines.length <= r) this.lines.push([]);
  }

  clear() {
    this.scrollback = [];
    this.lines = [[]];
    this.row = 0;
    this.col = 0;
  }

  resize(cols, rows) {
    this.cols = Math.max(10, Math.floor(cols));
    this.rows = Math.max(4, Math.floor(rows));
    while (this.lines.length > this.rows) {
      this.scrollback.push(this.lines.shift());
      if (this.scrollback.length > MAX_SCROLLBACK) this.scrollback.shift();
      this.row = Math.max(0, this.row - 1);
    }
    this.row = Math.min(this.row, this.rows - 1);
    this.col = Math.min(this.col, this.cols - 1);
  }

  newline() {
    this.row++;
    if (this.row >= this.rows) {
      this.scrollback.push(this.lines.shift() || []);
      if (this.scrollback.length > MAX_SCROLLBACK) this.scrollback.shift();
      this.row = this.rows - 1;
      this.lines.push([]);
    } else {
      this.ensureRow(this.row);
    }
  }

  putChar(ch) {
    if (this.col >= this.cols) {
      this.col = 0;
      this.newline();
    }
    this.ensureRow(this.row);
    const line = this.lines[this.row];
    while (line.length < this.col) line.push({ ch: " ", attr: defaultAttr() });
    line[this.col] = { ch, attr: cloneAttr(this.attr) };
    this.col++;
  }

  write(data) {
    for (let i = 0; i < data.length; i++) {
      const ch = data[i];
      const code = ch.charCodeAt(0);

      if (this.pState === "normal") {
        if (code === 0x1b) {
          this.pState = "esc";
        } else if (code === 0x0d) {
          this.col = 0;
        } else if (code === 0x0a) {
          this.newline();
        } else if (code === 0x08) {
          this.col = Math.max(0, this.col - 1);
        } else if (code === 0x09) {
          const nextTab = (Math.floor(this.col / 8) + 1) * 8;
          while (this.col < nextTab && this.col < this.cols) this.putChar(" ");
        } else if (code === 0x07) {
          // BEL ignored
        } else if (code >= 0x20 || code > 0x7f) {
          this.putChar(ch);
        }
      } else if (this.pState === "esc") {
        if (ch === "[") {
          this.pState = "csi";
          this.buf = "";
        } else if (ch === "]") {
          this.pState = "osc";
          this.buf = "";
        } else if (ch === "(" || ch === ")" || ch === "*" || ch === "+") {
          // Charset selector: skip 1 char
          this.pState = "charset";
        } else if (ch === "7") {
          this.savedRow = this.row;
          this.savedCol = this.col;
          this.pState = "normal";
        } else if (ch === "8") {
          this.row = this.savedRow;
          this.col = this.savedCol;
          this.pState = "normal";
        } else if (ch === "c") {
          this.attr = defaultAttr();
          this.clear();
          this.pState = "normal";
        } else {
          this.pState = "normal";
        }
      } else if (this.pState === "charset") {
        this.pState = "normal";
      } else if (this.pState === "osc") {
        if (code === 0x07) {
          this.pState = "normal";
        } else if (code === 0x1b) {
          this.pState = "osc_esc";
        }
      } else if (this.pState === "osc_esc") {
        this.pState = ch === "\\" ? "normal" : "osc";
      } else if (this.pState === "csi") {
        if (code >= 0x40 && code <= 0x7e) {
          this.handleCsi(this.buf, ch);
          this.pState = "normal";
          this.buf = "";
        } else {
          this.buf += ch;
          if (this.buf.length > 64) {
            this.pState = "normal";
            this.buf = "";
          }
        }
      }
    }
  }

  handleCsi(rawParams, finalChar) {
    // Strip private mode prefix like '?' or '>'
    const isPrivate = rawParams.startsWith("?") || rawParams.startsWith(">");
    const paramStr = isPrivate ? rawParams.slice(1) : rawParams;
    const params = paramStr === "" ? [] : paramStr.split(";").map((s) => (s === "" ? 0 : parseInt(s, 10) || 0));
    const p0 = params[0] || 0;
    const n1 = Math.max(1, p0 || 1);

    if (isPrivate) {
      // Ignore cursor visibility / bracketed paste / alt-screen private modes gracefully
      return;
    }

    switch (finalChar) {
      case "m":
        this.applySgr(params.length ? params : [0]);
        break;
      case "A":
        this.row = Math.max(0, this.row - n1);
        break;
      case "B":
        this.row = Math.min(this.rows - 1, this.row + n1);
        break;
      case "C":
        this.col = Math.min(this.cols - 1, this.col + n1);
        break;
      case "D":
        this.col = Math.max(0, this.col - n1);
        break;
      case "G":
        this.col = Math.max(0, Math.min(this.cols - 1, n1 - 1));
        break;
      case "H":
      case "f": {
        const targetR = Math.max(1, params[0] || 1) - 1;
        const targetC = Math.max(1, params[1] || 1) - 1;
        this.row = Math.min(this.rows - 1, targetR);
        this.col = Math.min(this.cols - 1, targetC);
        this.ensureRow(this.row);
        break;
      }
      case "J":
        if (p0 === 2 || p0 === 3) {
          this.lines = [[]];
          this.row = 0;
          this.col = 0;
          if (p0 === 3) this.scrollback = [];
        } else if (p0 === 0) {
          this.ensureRow(this.row);
          this.lines[this.row] = this.lines[this.row].slice(0, this.col);
          this.lines = this.lines.slice(0, this.row + 1);
        } else if (p0 === 1) {
          for (let r = 0; r < this.row; r++) this.lines[r] = [];
          this.ensureRow(this.row);
          for (let c = 0; c <= this.col && c < this.lines[this.row].length; c++) {
            this.lines[this.row][c] = { ch: " ", attr: defaultAttr() };
          }
        }
        break;
      case "K":
        this.ensureRow(this.row);
        if (p0 === 0) {
          this.lines[this.row] = this.lines[this.row].slice(0, this.col);
        } else if (p0 === 1) {
          for (let c = 0; c <= this.col && c < this.lines[this.row].length; c++) {
            this.lines[this.row][c] = { ch: " ", attr: defaultAttr() };
          }
        } else if (p0 === 2) {
          this.lines[this.row] = [];
        }
        break;
      case "P": {
        this.ensureRow(this.row);
        this.lines[this.row].splice(this.col, n1);
        break;
      }
      case "s":
        this.savedRow = this.row;
        this.savedCol = this.col;
        break;
      case "u":
        this.row = this.savedRow;
        this.col = this.savedCol;
        break;
      default:
        break;
    }
  }

  applySgr(params) {
    for (let i = 0; i < params.length; i++) {
      const code = params[i];
      if (code === 0) this.attr = defaultAttr();
      else if (code === 1) this.attr.bold = true;
      else if (code === 2) this.attr.dim = true;
      else if (code === 3) this.attr.italic = true;
      else if (code === 4) this.attr.underline = true;
      else if (code === 7) this.attr.inverse = true;
      else if (code === 8) this.attr.hidden = true;
      else if (code === 9) this.attr.strike = true;
      else if (code === 22) {
        this.attr.bold = false;
        this.attr.dim = false;
      } else if (code === 23) this.attr.italic = false;
      else if (code === 24) this.attr.underline = false;
      else if (code === 27) this.attr.inverse = false;
      else if (code === 28) this.attr.hidden = false;
      else if (code === 29) this.attr.strike = false;
      else if (code >= 30 && code <= 37) this.attr.fg = { kind: "idx", val: code - 30 };
      else if (code === 39) this.attr.fg = null;
      else if (code >= 40 && code <= 47) this.attr.bg = { kind: "idx", val: code - 40 };
      else if (code === 49) this.attr.bg = null;
      else if (code >= 90 && code <= 97) this.attr.fg = { kind: "idx", val: code - 90 + 8 };
      else if (code >= 100 && code <= 107) this.attr.bg = { kind: "idx", val: code - 100 + 8 };
      else if (code === 38 || code === 48) {
        const isFg = code === 38;
        const mode = params[i + 1];
        if (mode === 5 && i + 2 < params.length) {
          const val = params[i + 2];
          if (isFg) this.attr.fg = { kind: "idx", val };
          else this.attr.bg = { kind: "idx", val };
          i += 2;
        } else if (mode === 2 && i + 4 < params.length) {
          const rgb = `${params[i + 2]},${params[i + 3]},${params[i + 4]}`;
          if (isFg) this.attr.fg = { kind: "rgb", val: rgb };
          else this.attr.bg = { kind: "rgb", val: rgb };
          i += 4;
        }
      }
    }
  }

  renderHtml() {
    const allLines = this.scrollback.concat(this.lines);
    const out = [];
    for (let r = 0; r < allLines.length; r++) {
      const cells = allLines[r];
      if (!cells || cells.length === 0) {
        out.push(`<div class="term-line"> </div>`);
        continue;
      }
      let html = "";
      let runAttr = null;
      let runText = "";
      const flush = () => {
        if (!runText) return;
        const { className, style } = attrToClassAndStyle(runAttr);
        if (!className && !style) {
          html += escapeHtml(runText);
        } else {
          const cls = className ? ` class="${className}"` : "";
          const sty = style ? ` style="${style}"` : "";
          html += `<span${cls}${sty}>${escapeHtml(runText)}</span>`;
        }
        runText = "";
      };
      for (let c = 0; c < cells.length; c++) {
        const cell = cells[c] || { ch: " ", attr: defaultAttr() };
        if (!runAttr || !sameAttr(runAttr, cell.attr)) {
          flush();
          runAttr = cell.attr;
        }
        runText += cell.ch;
      }
      flush();
      out.push(`<div class="term-line">${html || " "}</div>`);
    }
    return out.join("");
  }
}

let nextTermId = 1;
const sessions = []; // [{ id, label, paneEl, screen, socket, exited, renderPending }]
let activeId = null;
let resizeObserver = null;

function computeTermGrid(el) {
  const rect = el.getBoundingClientRect();
  if (rect.width < 20 || rect.height < 20) return { cols: 80, rows: 16 };
  const charW = 7.85;
  const lineH = 17.55;
  return {
    cols: Math.max(20, Math.floor((rect.width - 20) / charW)),
    rows: Math.max(4, Math.floor((rect.height - 12) / lineH)),
  };
}

function scheduleRender(sess) {
  if (sess.renderPending) return;
  sess.renderPending = true;
  requestAnimationFrame(() => {
    sess.renderPending = false;
    sess.paneEl.innerHTML = sess.screen.renderHtml();
    sess.paneEl.scrollTop = sess.paneEl.scrollHeight;
  });
}

function renderTerminalTabs() {
  const tabBar = document.getElementById("terminal-tabs");
  if (!tabBar) return;
  tabBar.innerHTML = "";

  for (const sess of sessions) {
    const isActive = sess.id === activeId;
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "terminal-tab";
    btn.setAttribute("role", "tab");
    btn.setAttribute("aria-selected", isActive ? "true" : "false");
    btn.setAttribute("aria-label", sess.label);
    btn.textContent = sess.exited ? `${sess.label} (exited)` : sess.label;
    btn.addEventListener("click", () => {
      activateTerminal(sess.id);
    });
    tabBar.appendChild(btn);

    sess.paneEl.classList.toggle("hidden", !isActive);
  }
}

export function activateTerminal(id) {
  const sess = sessions.find((s) => s.id === id);
  if (!sess) return;
  activeId = id;
  renderTerminalTabs();
  const { cols, rows } = computeTermGrid(sess.paneEl);
  sess.screen.resize(cols, rows);
  sess.socket.sendResize(cols, rows);
  sess.paneEl.focus();
}

function mapKeyToVt(e) {
  if (e.ctrlKey && !e.altKey) {
    const k = e.key.toLowerCase();
    if (k.length === 1 && k >= "a" && k <= "z") {
      return String.fromCharCode(k.charCodeAt(0) - 96);
    }
    if (k === "[") return "\x1b";
    if (k === "\\") return "\x1c";
    if (k === "]") return "\x1d";
  }
  switch (e.key) {
    case "Enter":
      return "\r";
    case "Backspace":
      return "\x7f";
    case "Tab":
      return "\t";
    case "Escape":
      return "\x1b";
    case "ArrowUp":
      return "\x1b[A";
    case "ArrowDown":
      return "\x1b[B";
    case "ArrowRight":
      return "\x1b[C";
    case "ArrowLeft":
      return "\x1b[D";
    case "Home":
      return "\x1b[H";
    case "End":
      return "\x1b[F";
    case "Delete":
      return "\x1b[3~";
    case "PageUp":
      return "\x1b[5~";
    case "PageDown":
      return "\x1b[6~";
    default:
      if (e.key.length === 1 && !e.ctrlKey && !e.metaKey) return e.key;
      return null;
  }
}

export function createTerminalSession({ focus = true } = {}) {
  const container = document.getElementById("terminal-container");
  if (!container) return null;

  const id = nextTermId++;
  const label = `Terminal ${id}`;
  const paneEl = document.createElement("div");
  paneEl.className = "terminal";
  paneEl.setAttribute("data-terminal-id", String(id));
  paneEl.setAttribute("tabindex", "0");
  paneEl.setAttribute("role", "region");
  paneEl.setAttribute("aria-label", label);

  const screen = new AnsiScreen(100, 20);
  const sess = { id, label, paneEl, screen, socket: null, exited: false, renderPending: false };

  const socket = new TerminalSocket(id, {
    onOpen: () => {
      const { cols, rows } = computeTermGrid(paneEl);
      screen.resize(cols, rows);
      socket.sendResize(cols, rows);
    },
    onData: (data) => {
      screen.write(data);
      scheduleRender(sess);
    },
    onExit: (code) => {
      sess.exited = true;
      screen.write(`\r\n[process exited with code ${code}]\r\n`);
      scheduleRender(sess);
      renderTerminalTabs();
    },
  });
  sess.socket = socket;

  paneEl.addEventListener("keydown", (e) => {
    // Allow Ctrl+Shift+P, Ctrl+Shift+B, Ctrl+J, Ctrl+`, F5 to bubble to workbench shortcuts
    if (
      (e.ctrlKey && e.shiftKey && ["p", "b", "o", "t"].includes(e.key.toLowerCase())) ||
      (e.ctrlKey && ["`", "j", "b", "p"].includes(e.key.toLowerCase()) && !e.shiftKey) ||
      e.key === "F5"
    ) {
      return;
    }
    const seq = mapKeyToVt(e);
    if (seq !== null) {
      e.preventDefault();
      e.stopPropagation();
      if (!sess.exited) socket.sendData(seq);
    }
  });

  paneEl.addEventListener("paste", (e) => {
    const text = e.clipboardData?.getData("text");
    if (text && !sess.exited) {
      e.preventDefault();
      socket.sendData(text.replace(/\r?\n/g, "\r"));
    }
  });

  container.appendChild(paneEl);
  sessions.push(sess);
  activeId = id;
  renderTerminalTabs();
  scheduleRender(sess);
  socket.connect();

  if (resizeObserver) resizeObserver.observe(paneEl);
  if (focus) paneEl.focus();
  return sess;
}

export function clearActiveTerminal() {
  const sess = sessions.find((s) => s.id === activeId);
  if (!sess) return;
  sess.screen.clear();
  sess.paneEl.innerHTML = "";
}

export function killActiveTerminal() {
  const idx = sessions.findIndex((s) => s.id === activeId);
  if (idx === -1) return;
  const [sess] = sessions.splice(idx, 1);
  if (resizeObserver) resizeObserver.unobserve(sess.paneEl);
  sess.socket.close();
  sess.paneEl.remove();
  if (sessions.length > 0) {
    activeId = sessions[Math.min(idx, sessions.length - 1)].id;
  } else {
    activeId = null;
  }
  renderTerminalTabs();
}

export function ensureTerminalReady() {
  if (sessions.length === 0) {
    createTerminalSession({ focus: true });
  } else {
    activateTerminal(activeId ?? sessions[0].id);
  }
}

export function initTerminal() {
  const container = document.getElementById("terminal-container");
  if (container && typeof ResizeObserver !== "undefined") {
    resizeObserver = new ResizeObserver(() => {
      const sess = sessions.find((s) => s.id === activeId);
      if (!sess) return;
      const { cols, rows } = computeTermGrid(sess.paneEl);
      if (cols !== sess.screen.cols || rows !== sess.screen.rows) {
        sess.screen.resize(cols, rows);
        sess.socket.sendResize(cols, rows);
      }
    });
  }

  document.getElementById("btn-term-new")?.addEventListener("click", () => {
    createTerminalSession({ focus: true });
  });
  document.getElementById("btn-term-clear")?.addEventListener("click", () => {
    clearActiveTerminal();
  });
  document.getElementById("btn-term-kill")?.addEventListener("click", () => {
    killActiveTerminal();
  });
}
