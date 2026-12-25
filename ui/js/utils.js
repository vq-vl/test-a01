// CodeNova shared pure utility helpers — zero external deps.

export function escapeHtml(str) {
  return String(str ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

export function debounce(fn, waitMs = 150) {
  let timer = null;
  const debounced = (...args) => {
    if (timer !== null) clearTimeout(timer);
    timer = setTimeout(() => {
      timer = null;
      fn(...args);
    }, waitMs);
  };
  debounced.cancel = () => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  };
  return debounced;
}

export function throttle(fn, waitMs = 60) {
  let last = 0;
  let timer = null;
  return (...args) => {
    const now = performance.now();
    const remaining = waitMs - (now - last);
    if (remaining <= 0) {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      last = now;
      fn(...args);
    } else if (timer === null) {
      timer = setTimeout(() => {
        timer = null;
        last = performance.now();
        fn(...args);
      }, remaining);
    }
  };
}

export function clamp(value, min, max) {
  return Math.max(min, Math.min(max, value));
}

export function normalizeRelPath(p) {
  return String(p ?? "")
    .replace(/\\/g, "/")
    .replace(/^\.\//, "")
    .replace(/\/+/g, "/")
    .replace(/^\/+/, "");
}

export function getBaseName(p) {
  const norm = String(p ?? "").replace(/\\/g, "/").replace(/\/+$/, "");
  const idx = norm.lastIndexOf("/");
  return idx >= 0 ? norm.slice(idx + 1) : norm;
}

export function getDirName(p) {
  const norm = normalizeRelPath(p);
  const idx = norm.lastIndexOf("/");
  return idx >= 0 ? norm.slice(0, idx) : "";
}

export function joinRelPath(dir, name) {
  const d = normalizeRelPath(dir).replace(/\/+$/, "");
  const n = normalizeRelPath(name).replace(/^\/+/, "");
  if (!d || d === ".") return n;
  return `${d}/${n}`;
}

export function fuzzyScore(query, target) {
  const q = String(query ?? "").toLowerCase();
  const t = String(target ?? "").toLowerCase();
  if (!q) return 1;
  if (!t) return -1;

  // Direct substring gets strong bonus
  const subIdx = t.indexOf(q);
  if (subIdx >= 0) {
    return 1000 - subIdx * 2 - (t.length - q.length) * 0.1;
  }

  let qi = 0;
  let score = 0;
  let prev = -2;
  for (let ti = 0; ti < t.length && qi < q.length; ti++) {
    if (t[ti] === q[qi]) {
      let bonus = 10;
      if (ti === prev + 1) bonus += 18;
      if (ti === 0 || "/\\_- .".includes(t[ti - 1])) bonus += 14;
      score += bonus;
      prev = ti;
      qi++;
    }
  }
  return qi === q.length ? score - (t.length - q.length) * 0.25 : -1;
}

export function fuzzyFilter(items, query, getText) {
  const q = String(query ?? "").trim();
  if (!q) return items.slice();
  const scored = [];
  for (const item of items) {
    const score = fuzzyScore(q, getText(item));
    if (score >= 0) scored.push({ item, score });
  }
  scored.sort((a, b) => b.score - a.score || getText(a.item).localeCompare(getText(b.item)));
  return scored.map((entry) => entry.item);
}

const EXT_TO_LANG = {
  cpp: "cpp",
  cc: "cpp",
  cxx: "cpp",
  "c++": "cpp",
  hpp: "cpp",
  hh: "cpp",
  hxx: "cpp",
  "h++": "cpp",
  inl: "cpp",
  ipp: "cpp",
  tpp: "cpp",
  c: "c",
  h: "c",
  py: "python",
  pyw: "python",
  pyi: "python",
  json: "json",
  jsonc: "json",
  md: "markdown",
  markdown: "markdown",
  cmake: "cmake",
  sh: "shell",
  bash: "shell",
  zsh: "shell",
  mk: "makefile",
  html: "html",
  htm: "html",
  svg: "html",
  xml: "html",
  css: "css",
  scss: "css",
  js: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  ts: "javascript",
  tsx: "javascript",
  jsx: "javascript",
  txt: "plaintext",
  log: "plaintext",
  rs: "cpp",
};

const LANG_LABELS = {
  cpp: "C++",
  c: "C",
  python: "Python",
  json: "JSON",
  markdown: "Markdown",
  makefile: "Makefile",
  cmake: "CMake",
  shell: "Shell",
  html: "HTML",
  css: "CSS",
  javascript: "JavaScript",
  plaintext: "Plain Text",
};

export function detectLanguage(filePath, serverHint) {
  const base = getBaseName(filePath);
  const lower = base.toLowerCase();
  if (lower === "makefile" || lower === "gnumakefile" || lower.endsWith(".mk")) return "makefile";
  if (lower === "cmakelists.txt" || lower.endsWith(".cmake")) return "cmake";
  if (lower === ".bashrc" || lower === ".profile" || lower === ".zshrc") return "shell";
  const dot = lower.lastIndexOf(".");
  if (dot >= 0) {
    const ext = lower.slice(dot + 1);
    if (EXT_TO_LANG[ext]) return EXT_TO_LANG[ext];
  }
  if (serverHint) {
    const s = String(serverHint).toLowerCase();
    if (s === "c++" || s === "cpp") return "cpp";
    if (s === "sh" || s === "bash" || s === "shell") return "shell";
    if (s === "js" || s === "javascript" || s === "typescript") return "javascript";
    if (LANG_LABELS[s]) return s;
  }
  return "plaintext";
}

export function languageDisplayName(lang) {
  return LANG_LABELS[lang] || "Plain Text";
}

export function formatDuration(ms) {
  const n = Number(ms ?? 0);
  if (!Number.isFinite(n) || n < 0) return "0 ms";
  if (n < 1000) return `${Math.round(n)} ms`;
  return `${(n / 1000).toFixed(2)} s`;
}

export function formatBytes(bytes) {
  const b = Number(bytes ?? 0);
  if (b < 1024) return `${b} B`;
  if (b < 1024 * 1024) return `${(b / 1024).toFixed(1)} KB`;
  return `${(b / (1024 * 1024)).toFixed(2)} MB`;
}

export function splitArgs(input) {
  const out = [];
  const s = String(input ?? "").trim();
  let i = 0;
  while (i < s.length) {
    while (i < s.length && /\s/.test(s[i])) i++;
    if (i >= s.length) break;
    let tok = "";
    let quote = null;
    while (i < s.length) {
      const ch = s[i];
      if (quote) {
        if (ch === "\\" && quote === '"' && i + 1 < s.length) {
          i++;
          tok += s[i];
        } else if (ch === quote) {
          quote = null;
        } else {
          tok += ch;
        }
      } else if (ch === '"' || ch === "'") {
        quote = ch;
      } else if (ch === "\\" && i + 1 < s.length) {
        i++;
        tok += s[i];
      } else if (/\s/.test(ch)) {
        break;
      } else {
        tok += ch;
      }
      i++;
    }
    out.push(tok);
  }
  return out;
}

export function lineColFromOffset(text, offset) {
  const clamped = clamp(offset, 0, text.length);
  let line = 1;
  let lastNl = -1;
  for (let i = 0; i < clamped; i++) {
    if (text.charCodeAt(i) === 10) {
      line++;
      lastNl = i;
    }
  }
  return { line, col: clamped - lastNl };
}

export function offsetFromLineCol(text, line, col = 1) {
  const targetLine = Math.max(1, Math.floor(Number(line) || 1));
  const targetCol = Math.max(1, Math.floor(Number(col) || 1));
  let curLine = 1;
  let lineStart = 0;
  while (curLine < targetLine) {
    const nl = text.indexOf("\n", lineStart);
    if (nl === -1) break;
    lineStart = nl + 1;
    curLine++;
  }
  const nlEnd = text.indexOf("\n", lineStart);
  const lineEnd = nlEnd === -1 ? text.length : nlEnd;
  return clamp(lineStart + targetCol - 1, lineStart, lineEnd);
}

export function isCommentHashLang(lang) {
  return lang === "python" || lang === "shell" || lang === "makefile" || lang === "cmake";
}
