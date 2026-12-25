// Deep single-pass C++20/23 & C syntax highlighter (100% HTML-escaped, XSS-safe).

import { escapeHtml } from "./utils.js";

const CPP_KEYWORDS = new Set([
  "alignas", "alignof", "and", "and_eq", "asm", "auto", "bitand", "bitor",
  "break", "case", "catch", "class", "compl", "concept", "const", "consteval",
  "constexpr", "constinit", "const_cast", "continue", "co_await", "co_return",
  "co_yield", "decltype", "default", "delete", "do", "dynamic_cast", "else",
  "enum", "explicit", "export", "extern", "final", "for", "friend", "goto",
  "if", "import", "inline", "module", "mutable", "namespace", "new", "noexcept",
  "not", "not_eq", "nullptr", "operator", "or", "or_eq", "override", "private",
  "protected", "public", "register", "reinterpret_cast", "requires", "return",
  "sizeof", "static", "static_assert", "static_cast", "struct", "switch",
  "template", "this", "thread_local", "throw", "try", "typedef", "typeid",
  "typename", "union", "using", "virtual", "volatile", "while", "xor", "xor_eq",
  "NULL", "restrict", "_Alignas", "_Alignof", "_Atomic", "_Generic", "_Noreturn",
  "_Static_assert", "_Thread_local",
]);

const CPP_BOOL = new Set(["true", "false"]);

const CPP_PRIMITIVE_TYPES = new Set([
  "bool", "char", "char8_t", "char16_t", "char32_t", "double", "float", "int",
  "long", "short", "signed", "unsigned", "void", "wchar_t", "size_t", "ssize_t",
  "ptrdiff_t", "intptr_t", "uintptr_t", "int8_t", "int16_t", "int32_t", "int64_t",
  "uint8_t", "uint16_t", "uint32_t", "uint64_t", "FILE", "clock_t", "time_t",
  "_Bool", "_Complex", "_Imaginary",
]);

const CPP_STL_TYPES = new Set([
  "string", "wstring", "u8string", "string_view", "wstring_view",
  "vector", "array", "deque", "list", "forward_list", "set", "multiset",
  "unordered_set", "unordered_multiset", "map", "multimap", "unordered_map",
  "unordered_multimap", "stack", "queue", "priority_queue", "pair", "tuple",
  "optional", "variant", "any", "expected", "unexpected", "span", "mdspan",
  "unique_ptr", "shared_ptr", "weak_ptr", "function", "reference_wrapper",
  "thread", "jthread", "mutex", "recursive_mutex", "shared_mutex",
  "lock_guard", "unique_lock", "scoped_lock", "condition_variable", "atomic",
  "future", "promise", "packaged_task", "istream", "ostream", "iostream",
  "ifstream", "ofstream", "fstream", "istringstream", "ostringstream",
  "stringstream", "filesystem", "path", "chrono", "duration", "time_point",
  "regex", "smatch", "bitset", "complex", "coroutine_handle", "generator",
  "ranges", "views", "formatter", "error_code", "exception", "runtime_error",
  "logic_error", "invalid_argument", "out_of_range", "numeric_limits",
  "initializer_list", "nullptr_t", "byte", "strong_ordering", "weak_ordering",
  "partial_ordering", "source_location", "format_string",
]);

function isIdentStart(ch) {
  const c = ch.charCodeAt(0);
  return (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || c === 95 || c === 36;
}

function isIdentPart(ch) {
  const c = ch.charCodeAt(0);
  return (
    (c >= 65 && c <= 90) ||
    (c >= 97 && c <= 122) ||
    (c >= 48 && c <= 57) ||
    c === 95 ||
    c === 36
  );
}

function isDigit(ch) {
  const c = ch.charCodeAt(0);
  return c >= 48 && c <= 57;
}

function isHexDigit(ch) {
  const c = ch.charCodeAt(0);
  return (c >= 48 && c <= 57) || (c >= 65 && c <= 70) || (c >= 97 && c <= 102);
}

function wrap(cls, text) {
  return `<span class="${cls}">${escapeHtml(text)}</span>`;
}

function scanNumber(src, start) {
  const len = src.length;
  let i = start;

  if (src[i] === "0" && i + 1 < len) {
    const next = src[i + 1];
    if (next === "x" || next === "X") {
      i += 2;
      while (i < len && (isHexDigit(src[i]) || src[i] === "'" || src[i] === ".")) i++;
      if (i < len && (src[i] === "p" || src[i] === "P")) {
        i++;
        if (i < len && (src[i] === "+" || src[i] === "-")) i++;
        while (i < len && (isDigit(src[i]) || src[i] === "'")) i++;
      }
      while (i < len && isIdentPart(src[i])) i++;
      return i;
    }
    if (next === "b" || next === "B") {
      i += 2;
      while (i < len && (src[i] === "0" || src[i] === "1" || src[i] === "'")) i++;
      while (i < len && isIdentPart(src[i])) i++;
      return i;
    }
  }

  while (i < len && (isDigit(src[i]) || src[i] === "'")) i++;
  if (i < len && src[i] === "." && !(i + 1 < len && src[i + 1] === ".")) {
    i++;
    while (i < len && (isDigit(src[i]) || src[i] === "'")) i++;
  }
  if (i < len && (src[i] === "e" || src[i] === "E")) {
    const save = i;
    i++;
    if (i < len && (src[i] === "+" || src[i] === "-")) i++;
    if (i < len && isDigit(src[i])) {
      while (i < len && (isDigit(src[i]) || src[i] === "'")) i++;
    } else {
      i = save;
    }
  }
  // Suffixes: u, U, l, L, ll, LL, f, F, z, Z, uz, UZ, user-defined literals
  while (i < len && isIdentPart(src[i])) i++;
  return i;
}

function scanQuoted(src, start, quote) {
  const len = src.length;
  let i = start + 1;
  while (i < len) {
    const ch = src[i];
    if (ch === "\\") {
      i += i + 1 < len ? 2 : 1;
      continue;
    }
    if (ch === quote) return i + 1;
    if (ch === "\n") return i; // keep unterminated literal contained to line
    i++;
  }
  return len;
}

function scanRawString(src, quoteIdx) {
  const len = src.length;
  const openParen = src.indexOf("(", quoteIdx + 1);
  if (openParen === -1 || openParen - (quoteIdx + 1) > 16) return len;
  const delim = src.slice(quoteIdx + 1, openParen);
  if (delim.includes("\n") || delim.includes(" ") || delim.includes("\t")) return len;
  const closeMarker = `)${delim}"`;
  const closeIdx = src.indexOf(closeMarker, openParen + 1);
  return closeIdx === -1 ? len : closeIdx + closeMarker.length;
}

function matchStringPrefix(src, i) {
  // u8, u, U, L optionally followed by R"..." or "..." or '...'
  const rest = src.slice(i, i + 4);
  const m = rest.match(/^(u8|u|U|L)?(R)?(["'])/);
  if (!m) return null;
  // Ensure prefix is not part of a longer identifier
  if (i > 0 && isIdentPart(src[i - 1]) && (m[1] || m[2])) return null;
  return {
    prefixLen: (m[1] ? m[1].length : 0) + (m[2] ? 1 : 0),
    isRaw: Boolean(m[2]) && m[3] === '"',
    quote: m[3],
  };
}

export function highlightCpp(src, isC = false) {
  const len = src.length;
  let out = "";
  let i = 0;
  let lineStart = true;

  while (i < len) {
    const ch = src[i];

    if (ch === "\n") {
      out += "\n";
      i++;
      lineStart = true;
      continue;
    }

    if (ch === " " || ch === "\t" || ch === "\r") {
      let j = i + 1;
      while (j < len && (src[j] === " " || src[j] === "\t" || src[j] === "\r")) j++;
      out += escapeHtml(src.slice(i, j));
      i = j;
      continue;
    }

    // Preprocessor directive at start of line
    if (lineStart && ch === "#") {
      let j = i;
      while (j < len) {
        if (src[j] === "\\" && j + 1 < len && src[j + 1] === "\n") {
          j += 2;
          continue;
        }
        if (src[j] === "\n") break;
        if (src[j] === "/" && j + 1 < len && (src[j + 1] === "/" || src[j + 1] === "*")) break;
        j++;
      }
      const directive = src.slice(i, j);
      // Highlight angle-bracket header or quoted header inside #include
      const incMatch = directive.match(/^(\s*#\s*include\s*)(<[^>\n]*>|"[^"\n]*")([\s\S]*)$/);
      if (incMatch) {
        out += wrap("tok-pre", incMatch[1]) + wrap("tok-str", incMatch[2]) + wrap("tok-pre", incMatch[3]);
      } else {
        out += wrap("tok-pre", directive);
      }
      i = j;
      lineStart = false;
      continue;
    }

    lineStart = false;

    // Single-line comment
    if (ch === "/" && i + 1 < len && src[i + 1] === "/") {
      let j = src.indexOf("\n", i + 2);
      if (j === -1) j = len;
      out += wrap("tok-cmt", src.slice(i, j));
      i = j;
      continue;
    }

    // Block comment (unterminated safe)
    if (ch === "/" && i + 1 < len && src[i + 1] === "*") {
      const end = src.indexOf("*/", i + 2);
      const j = end === -1 ? len : end + 2;
      out += wrap("tok-cmt", src.slice(i, j));
      i = j;
      continue;
    }

    // C++ attributes [[nodiscard]]
    if (!isC && ch === "[" && i + 1 < len && src[i + 1] === "[") {
      const close = src.indexOf("]]", i + 2);
      if (close !== -1 && src.slice(i, close).indexOf("\n") === -1) {
        out += wrap("tok-attr", src.slice(i, close + 2));
        i = close + 2;
        continue;
      }
    }

    // String / Raw string / Char literals
    const strMatch = matchStringPrefix(src, i);
    if (strMatch) {
      const qIdx = i + strMatch.prefixLen;
      if (strMatch.isRaw) {
        const end = scanRawString(src, qIdx);
        out += wrap("tok-str", src.slice(i, end));
        i = end;
        continue;
      }
      const end = scanQuoted(src, qIdx, strMatch.quote);
      out += wrap(strMatch.quote === "'" ? "tok-chr" : "tok-str", src.slice(i, end));
      i = end;
      continue;
    }

    // Numbers (including .5 floats)
    if (isDigit(ch) || (ch === "." && i + 1 < len && isDigit(src[i + 1]))) {
      const end = scanNumber(src, i);
      out += wrap("tok-num", src.slice(i, end));
      i = end;
      continue;
    }

    // Identifiers, keywords, types, namespaces, function calls
    if (isIdentStart(ch)) {
      let j = i + 1;
      while (j < len && isIdentPart(src[j])) j++;
      const word = src.slice(i, j);

      // Peek past horizontal whitespace for :: or (
      let k = j;
      while (k < len && (src[k] === " " || src[k] === "\t")) k++;
      const isNamespace = !isC && src[k] === ":" && src[k + 1] === ":";
      const isCall = src[k] === "(";

      if (CPP_BOOL.has(word)) {
        out += wrap("tok-bool", word);
      } else if (CPP_KEYWORDS.has(word)) {
        out += wrap("tok-kw", word);
      } else if (CPP_PRIMITIVE_TYPES.has(word)) {
        out += wrap("tok-type", word);
      } else if (!isC && isNamespace) {
        out += wrap("tok-ns", word);
      } else if (!isC && CPP_STL_TYPES.has(word)) {
        out += wrap("tok-stl", word);
      } else if (isCall) {
        out += wrap("tok-fn", word);
      } else if (!isC && /^[A-Z][A-Za-z0-9_]*$/.test(word) && word.length > 1) {
        out += wrap("tok-type", word);
      } else {
        out += escapeHtml(word);
      }
      i = j;
      continue;
    }

    // Multi-char operators
    if ("+-*/%=!<>&|^~?:".includes(ch)) {
      let j = i + 1;
      while (j < len && "+-*/%=!<>&|^~?:".includes(src[j]) && j - i < 3) j++;
      out += wrap("tok-op", src.slice(i, j));
      i = j;
      continue;
    }

    out += escapeHtml(ch);
    i++;
  }

  return out;
}
