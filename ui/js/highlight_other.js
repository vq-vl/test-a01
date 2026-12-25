// Multi-language offline syntax highlighter (100% HTML-escaped, zero XSS).

import { escapeHtml } from "./utils.js";
import { highlightCpp } from "./highlight_cpp.js";

function span(cls, text) {
  return `<span class="${cls}">${escapeHtml(text)}</span>`;
}

function scanQuotedSimple(src, start, quote, allowMultiline = false) {
  const len = src.length;
  let i = start + 1;
  while (i < len) {
    if (src[i] === "\\") {
      i += i + 1 < len ? 2 : 1;
      continue;
    }
    if (src[i] === quote) return i + 1;
    if (!allowMultiline && src[i] === "\n") return i;
    i++;
  }
  return len;
}

const PY_KW = new Set([
  "and", "as", "assert", "async", "await", "break", "class", "continue", "def",
  "del", "elif", "else", "except", "finally", "for", "from", "global", "if",
  "import", "in", "is", "lambda", "match", "case", "nonlocal", "not", "or",
  "pass", "raise", "return", "try", "while", "with", "yield",
]);
const PY_BOOL = new Set(["True", "False", "None"]);
const PY_TYPES = new Set([
  "int", "float", "str", "bytes", "bool", "list", "dict", "set", "tuple",
  "object", "type", "range", "len", "print", "enumerate", "zip", "map", "filter",
  "Exception", "ValueError", "TypeError", "KeyError", "RuntimeError", "Path",
]);

function highlightPython(src) {
  let out = "";
  let i = 0;
  const len = src.length;
  while (i < len) {
    const ch = src[i];
    if (ch === "#") {
      let j = src.indexOf("\n", i);
      if (j === -1) j = len;
      out += span("tok-cmt", src.slice(i, j));
      i = j;
    } else if (ch === "@") {
      let j = i + 1;
      while (j < len && /[\w.]/.test(src[j])) j++;
      out += span("tok-attr", src.slice(i, j));
      i = j;
    } else if (src.startsWith('"""', i) || src.startsWith("'''", i)) {
      const q = src.slice(i, i + 3);
      const end = src.indexOf(q, i + 3);
      const j = end === -1 ? len : end + 3;
      out += span("tok-str", src.slice(i, j));
      i = j;
    } else if (ch === '"' || ch === "'") {
      const j = scanQuotedSimple(src, i, ch);
      out += span("tok-str", src.slice(i, j));
      i = j;
    } else if (/\d/.test(ch)) {
      let j = i + 1;
      while (j < len && /[\w._]/.test(src[j])) j++;
      out += span("tok-num", src.slice(i, j));
      i = j;
    } else if (/[A-Za-z_]/.test(ch)) {
      let j = i + 1;
      while (j < len && /\w/.test(src[j])) j++;
      const word = src.slice(i, j);
      if (PY_BOOL.has(word)) out += span("tok-bool", word);
      else if (PY_KW.has(word)) out += span("tok-kw", word);
      else if (PY_TYPES.has(word)) out += span("tok-type", word);
      else if (src[j] === "(") out += span("tok-fn", word);
      else out += escapeHtml(word);
      i = j;
    } else {
      out += escapeHtml(ch);
      i++;
    }
  }
  return out;
}

function highlightJson(src) {
  let out = "";
  let i = 0;
  const len = src.length;
  while (i < len) {
    const ch = src[i];
    if (ch === '"') {
      const j = scanQuotedSimple(src, i, '"');
      const token = src.slice(i, j);
      let k = j;
      while (k < len && (src[k] === " " || src[k] === "\t")) k++;
      out += span(src[k] === ":" ? "tok-key" : "tok-str", token);
      i = j;
    } else if (ch === "-" || /\d/.test(ch)) {
      let j = i + 1;
      while (j < len && /[\d.eE+-]/.test(src[j])) j++;
      out += span("tok-num", src.slice(i, j));
      i = j;
    } else if (src.startsWith("true", i)) {
      out += span("tok-bool", "true");
      i += 4;
    } else if (src.startsWith("false", i)) {
      out += span("tok-bool", "false");
      i += 5;
    } else if (src.startsWith("null", i)) {
      out += span("tok-kw", "null");
      i += 4;
    } else if ("{}[]:,".includes(ch)) {
      out += span("tok-op", ch);
      i++;
    } else {
      out += escapeHtml(ch);
      i++;
    }
  }
  return out;
}

function highlightMarkdown(src) {
  const lines = src.split("\n");
  let inFence = false;
  return lines
    .map((line) => {
      if (/^\s*```/.test(line)) {
        inFence = !inFence;
        return span("tok-pre", line);
      }
      if (inFence) return span("tok-str", line);
      if (/^\s*#{1,6}\s/.test(line)) return span("tok-heading", line);
      if (/^\s*>\s?/.test(line)) return span("tok-cmt", line);
      if (/^\s*([-*+]|\d+\.)\s/.test(line)) {
        const m = line.match(/^(\s*(?:[-*+]|\d+\.)\s)(.*)$/);
        if (m) return span("tok-kw", m[1]) + highlightMdInline(m[2]);
      }
      return highlightMdInline(line);
    })
    .join("\n");
}

function highlightMdInline(line) {
  let out = "";
  let i = 0;
  while (i < line.length) {
    if (line[i] === "`") {
      const end = line.indexOf("`", i + 1);
      if (end !== -1) {
        out += span("tok-str", line.slice(i, end + 1));
        i = end + 1;
        continue;
      }
    }
    if (line.startsWith("**", i)) {
      const end = line.indexOf("**", i + 2);
      if (end !== -1) {
        out += span("tok-num", line.slice(i, end + 2));
        i = end + 2;
        continue;
      }
    }
    if (line[i] === "[") {
      const close = line.indexOf("](", i + 1);
      if (close !== -1) {
        const end = line.indexOf(")", close + 2);
        if (end !== -1) {
          out += span("tok-link", line.slice(i, end + 1));
          i = end + 1;
          continue;
        }
      }
    }
    out += escapeHtml(line[i]);
    i++;
  }
  return out;
}

const SH_KW = new Set([
  "if", "then", "elif", "else", "fi", "for", "while", "until", "do", "done",
  "case", "esac", "in", "function", "return", "local", "export", "readonly",
  "set", "unset", "exit", "source", "echo", "printf", "cd", "test", "true", "false",
]);

function highlightShell(src) {
  let out = "";
  let i = 0;
  const len = src.length;
  while (i < len) {
    const ch = src[i];
    if (ch === "#") {
      let j = src.indexOf("\n", i);
      if (j === -1) j = len;
      out += span("tok-cmt", src.slice(i, j));
      i = j;
    } else if (ch === '"' || ch === "'") {
      const j = scanQuotedSimple(src, i, ch);
      out += span("tok-str", src.slice(i, j));
      i = j;
    } else if (ch === "$") {
      let j = i + 1;
      if (src[j] === "{") {
        const close = src.indexOf("}", j + 1);
        j = close === -1 ? len : close + 1;
      } else {
        while (j < len && /\w/.test(src[j])) j++;
      }
      out += span("tok-var", src.slice(i, j));
      i = j;
    } else if (/[A-Za-z_]/.test(ch)) {
      let j = i + 1;
      while (j < len && /[\w-]/.test(src[j])) j++;
      const word = src.slice(i, j);
      if (SH_KW.has(word)) out += span("tok-kw", word);
      else if (src[j] === "=") out += span("tok-var", word);
      else out += escapeHtml(word);
      i = j;
    } else {
      out += escapeHtml(ch);
      i++;
    }
  }
  return out;
}

function highlightMakefile(src) {
  return src
    .split("\n")
    .map((line) => {
      if (/^\s*#/.test(line)) return span("tok-cmt", line);
      const target = line.match(/^([A-Za-z0-9_./%-]+)(\s*:)(.*)$/);
      if (target) return span("tok-fn", target[1]) + span("tok-op", target[2]) + highlightVars(target[3]);
      const assign = line.match(/^([A-Za-z0-9_]+)(\s*[+:?]?=)(.*)$/);
      if (assign) return span("tok-var", assign[1]) + span("tok-op", assign[2]) + highlightVars(assign[3]);
      return highlightVars(line);
    })
    .join("\n");
}

function highlightVars(line) {
  let out = "";
  let i = 0;
  while (i < line.length) {
    if (line[i] === "$" && (line[i + 1] === "(" || line[i + 1] === "{")) {
      const closeCh = line[i + 1] === "(" ? ")" : "}";
      const end = line.indexOf(closeCh, i + 2);
      if (end !== -1) {
        out += span("tok-var", line.slice(i, end + 1));
        i = end + 1;
        continue;
      }
    }
    if (line[i] === "#") {
      out += span("tok-cmt", line.slice(i));
      break;
    }
    out += escapeHtml(line[i]);
    i++;
  }
  return out;
}

function highlightCMake(src) {
  let out = "";
  let i = 0;
  const len = src.length;
  while (i < len) {
    const ch = src[i];
    if (ch === "#") {
      let j = src.indexOf("\n", i);
      if (j === -1) j = len;
      out += span("tok-cmt", src.slice(i, j));
      i = j;
    } else if (ch === '"') {
      const j = scanQuotedSimple(src, i, '"');
      out += span("tok-str", src.slice(i, j));
      i = j;
    } else if (ch === "$" && src[i + 1] === "{") {
      const end = src.indexOf("}", i + 2);
      const j = end === -1 ? len : end + 1;
      out += span("tok-var", src.slice(i, j));
      i = j;
    } else if (/[A-Za-z_]/.test(ch)) {
      let j = i + 1;
      while (j < len && /[\w]/.test(src[j])) j++;
      const word = src.slice(i, j);
      if (src[j] === "(") out += span("tok-fn", word);
      else if (/^[A-Z][A-Z0-9_]+$/.test(word)) out += span("tok-kw", word);
      else out += escapeHtml(word);
      i = j;
    } else {
      out += escapeHtml(ch);
      i++;
    }
  }
  return out;
}

function highlightHtml(src) {
  let out = "";
  let i = 0;
  const len = src.length;
  while (i < len) {
    if (src.startsWith("<!--", i)) {
      const end = src.indexOf("-->", i + 4);
      const j = end === -1 ? len : end + 3;
      out += span("tok-cmt", src.slice(i, j));
      i = j;
    } else if (src[i] === "<") {
      const close = src.indexOf(">", i + 1);
      if (close === -1) {
        out += escapeHtml(src.slice(i));
        break;
      }
      const tagBody = src.slice(i, close + 1);
      out += highlightHtmlTag(tagBody);
      i = close + 1;
    } else {
      const next = src.indexOf("<", i);
      const j = next === -1 ? len : next;
      out += escapeHtml(src.slice(i, j));
      i = j;
    }
  }
  return out;
}

function highlightHtmlTag(tag) {
  const m = tag.match(/^(<\/?[\w!:-]+)([\s\S]*?)(\/?>)$/);
  if (!m) return span("tok-tag", tag);
  let attrs = "";
  const rest = m[2];
  let i = 0;
  while (i < rest.length) {
    if (rest[i] === '"' || rest[i] === "'") {
      const j = scanQuotedSimple(rest, i, rest[i]);
      attrs += span("tok-str", rest.slice(i, j));
      i = j;
    } else if (/[A-Za-z_:@-]/.test(rest[i])) {
      let j = i + 1;
      while (j < rest.length && /[\w:@.-]/.test(rest[j])) j++;
      attrs += span("tok-attr", rest.slice(i, j));
      i = j;
    } else {
      attrs += escapeHtml(rest[i]);
      i++;
    }
  }
  return span("tok-tag", m[1]) + attrs + span("tok-tag", m[3]);
}

function highlightCss(src) {
  let out = "";
  let i = 0;
  const len = src.length;
  while (i < len) {
    if (src[i] === "/" && src[i + 1] === "*") {
      const end = src.indexOf("*/", i + 2);
      const j = end === -1 ? len : end + 2;
      out += span("tok-cmt", src.slice(i, j));
      i = j;
    } else if (src[i] === '"' || src[i] === "'") {
      const j = scanQuotedSimple(src, i, src[i]);
      out += span("tok-str", src.slice(i, j));
      i = j;
    } else if (src[i] === "@" || src[i] === ".") {
      let j = i + 1;
      while (j < len && /[\w-]/.test(src[j])) j++;
      out += span(src[i] === "@" ? "tok-kw" : "tok-type", src.slice(i, j));
      i = j;
    } else if (src[i] === "#") {
      let j = i + 1;
      while (j < len && /[\w-]/.test(src[j])) j++;
      out += span("tok-num", src.slice(i, j));
      i = j;
    } else if (/\d/.test(src[i])) {
      let j = i + 1;
      while (j < len && /[\d.%a-zA-Z]/.test(src[j])) j++;
      out += span("tok-num", src.slice(i, j));
      i = j;
    } else if (/[A-Za-z-]/.test(src[i])) {
      let j = i + 1;
      while (j < len && /[\w-]/.test(src[j])) j++;
      const word = src.slice(i, j);
      let k = j;
      while (k < len && src[k] === " ") k++;
      out += src[k] === ":" ? span("tok-key", word) : escapeHtml(word);
      i = j;
    } else {
      out += escapeHtml(src[i]);
      i++;
    }
  }
  return out;
}

const JS_KW = new Set([
  "async", "await", "break", "case", "catch", "class", "const", "continue",
  "debugger", "default", "delete", "do", "else", "export", "extends", "finally",
  "for", "from", "function", "if", "import", "in", "instanceof", "let", "new",
  "of", "return", "static", "super", "switch", "this", "throw", "try", "typeof",
  "var", "void", "while", "yield", "interface", "type", "as",
]);
const JS_BOOL = new Set(["true", "false", "null", "undefined"]);

function highlightJs(src) {
  let out = "";
  let i = 0;
  const len = src.length;
  while (i < len) {
    const ch = src[i];
    if (ch === "/" && src[i + 1] === "/") {
      let j = src.indexOf("\n", i + 2);
      if (j === -1) j = len;
      out += span("tok-cmt", src.slice(i, j));
      i = j;
    } else if (ch === "/" && src[i + 1] === "*") {
      const end = src.indexOf("*/", i + 2);
      const j = end === -1 ? len : end + 2;
      out += span("tok-cmt", src.slice(i, j));
      i = j;
    } else if (ch === "`") {
      const j = scanQuotedSimple(src, i, "`", true);
      out += span("tok-str", src.slice(i, j));
      i = j;
    } else if (ch === '"' || ch === "'") {
      const j = scanQuotedSimple(src, i, ch);
      out += span("tok-str", src.slice(i, j));
      i = j;
    } else if (/\d/.test(ch)) {
      let j = i + 1;
      while (j < len && /[\w._]/.test(src[j])) j++;
      out += span("tok-num", src.slice(i, j));
      i = j;
    } else if (/[A-Za-z_$]/.test(ch)) {
      let j = i + 1;
      while (j < len && /[\w$]/.test(src[j])) j++;
      const word = src.slice(i, j);
      if (JS_BOOL.has(word)) out += span("tok-bool", word);
      else if (JS_KW.has(word)) out += span("tok-kw", word);
      else if (src[j] === "(") out += span("tok-fn", word);
      else if (/^[A-Z][A-Za-z0-9_]*$/.test(word) && word.length > 1) out += span("tok-type", word);
      else out += escapeHtml(word);
      i = j;
    } else {
      out += escapeHtml(ch);
      i++;
    }
  }
  return out;
}

export function highlightCode(src, lang) {
  const text = String(src ?? "");
  switch (lang) {
    case "cpp":
      return highlightCpp(text, false);
    case "c":
      return highlightCpp(text, true);
    case "python":
      return highlightPython(text);
    case "json":
      return highlightJson(text);
    case "markdown":
      return highlightMarkdown(text);
    case "shell":
      return highlightShell(text);
    case "makefile":
      return highlightMakefile(text);
    case "cmake":
      return highlightCMake(text);
    case "html":
      return highlightHtml(text);
    case "css":
      return highlightCss(text);
    case "javascript":
      return highlightJs(text);
    default:
      return escapeHtml(text);
  }
}
