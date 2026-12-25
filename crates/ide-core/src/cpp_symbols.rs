use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use codenova_common::fs_safe::resolve_contained_path;
use codenova_common::process::{run_command, ProcessOptions};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::cpp_toolchain::{find_tool_path, CLANG_TIDY_CANDIDATES, CPPCHECK_CANDIDATES};
use crate::diagnostics_parser::{parse_diagnostics, Diagnostic};
use crate::error::{IdeError, Result};
use crate::runner_service::{is_source_file, RunnerService};

const MAX_FALLBACK_COMPLETIONS: usize = 64;
const MAX_LINT_FILES: usize = 20;
const LINT_TIMEOUT: Duration = Duration::from_secs(20);
const LINT_MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolInfo {
    pub name: String,
    pub kind: String,
    pub line: u32,
    pub col: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionItem {
    pub label: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insert_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LintResponse {
    pub available: bool,
    pub tool: String,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokKind {
    Ident(String),
    Punct(char),
    DoubleColon,
    Arrow,
    Other,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokKind,
    line: u32,
    col: u32,
}

impl Token {
    fn is_punct(&self, ch: char) -> bool {
        matches!(self.kind, TokKind::Punct(c) if c == ch)
    }

    fn as_ident(&self) -> Option<&str> {
        match &self.kind {
            TokKind::Ident(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

/// Scans C/C++ source code into tokens while ignoring comments, string literals
/// (including C++ raw strings `R"delim(...)delim"`), and character literals.
/// Emits `#define NAME` macros directly into `macros` with 1-based `line` & `col`.
fn tokenize_cpp(content: &str, macros: &mut Vec<SymbolInfo>) -> Vec<Token> {
    let chars: Vec<char> = content.chars().collect();
    let len = chars.len();
    let mut i = 0usize;
    let mut line: u32 = 1;
    let mut col: u32 = 1;
    let mut at_line_start = true;
    let mut tokens = Vec::new();

    let advance = |i: &mut usize, line: &mut u32, col: &mut u32| -> Option<char> {
        let ch = *chars.get(*i)?;
        *i += 1;
        if ch == '\n' {
            *line += 1;
            *col = 1;
        } else if ch != '\r' {
            *col += 1;
        }
        Some(ch)
    };

    while i < len {
        let ch = chars[i];

        // Skip whitespace while tracking logical line start.
        if ch == ' ' || ch == '\t' || ch == '\r' || ch == '\x0c' {
            advance(&mut i, &mut line, &mut col);
            continue;
        }
        if ch == '\n' {
            advance(&mut i, &mut line, &mut col);
            at_line_start = true;
            continue;
        }

        // Line continuation outside comments/strings.
        if ch == '\\' && i + 1 < len && (chars[i + 1] == '\n' || chars[i + 1] == '\r') {
            advance(&mut i, &mut line, &mut col);
            if i < len && chars[i] == '\r' {
                advance(&mut i, &mut line, &mut col);
            }
            if i < len && chars[i] == '\n' {
                advance(&mut i, &mut line, &mut col);
            }
            continue;
        }

        // Single-line comment `// ...` (respects backslash line continuations).
        if ch == '/' && i + 1 < len && chars[i + 1] == '/' {
            let mut prev = '\0';
            while i < len {
                let c = advance(&mut i, &mut line, &mut col).unwrap_or('\n');
                if c == '\n' && prev != '\\' {
                    at_line_start = true;
                    break;
                }
                if c != '\r' {
                    prev = c;
                }
            }
            continue;
        }

        // Block comment `/* ... */`.
        if ch == '/' && i + 1 < len && chars[i + 1] == '*' {
            advance(&mut i, &mut line, &mut col);
            advance(&mut i, &mut line, &mut col);
            while i < len {
                let c = advance(&mut i, &mut line, &mut col).unwrap_or('\0');
                if c == '*' && i < len && chars[i] == '/' {
                    advance(&mut i, &mut line, &mut col);
                    break;
                }
            }
            continue;
        }

        // Preprocessor directive at logical line start.
        if ch == '#' && at_line_start {
            advance(&mut i, &mut line, &mut col);
            while i < len && (chars[i] == ' ' || chars[i] == '\t') {
                advance(&mut i, &mut line, &mut col);
            }
            let mut dir = String::new();
            while i < len && chars[i].is_ascii_alphabetic() {
                dir.push(chars[i]);
                advance(&mut i, &mut line, &mut col);
            }
            if dir == "define" {
                while i < len && (chars[i] == ' ' || chars[i] == '\t') {
                    advance(&mut i, &mut line, &mut col);
                }
                if i < len && is_ident_start(chars[i]) {
                    let m_line = line;
                    let m_col = col;
                    let mut m_name = String::new();
                    while i < len && is_ident_continue(chars[i]) {
                        m_name.push(chars[i]);
                        advance(&mut i, &mut line, &mut col);
                    }
                    macros.push(SymbolInfo {
                        name: m_name,
                        kind: "macro".to_string(),
                        line: m_line,
                        col: m_col,
                        scope: None,
                    });
                }
            }
            // Skip remainder of preprocessor directive, honoring trailing `\`.
            let mut prev_non_cr = '\0';
            while i < len {
                let c = advance(&mut i, &mut line, &mut col).unwrap_or('\n');
                if c == '\n' && prev_non_cr != '\\' {
                    at_line_start = true;
                    break;
                }
                if c != '\r' {
                    prev_non_cr = c;
                }
            }
            continue;
        }

        // C++ raw string literal: R"delim(...)delim" (with optional encoding prefix).
        if is_raw_string_start(&chars, i) {
            // Advance through R"
            advance(&mut i, &mut line, &mut col);
            advance(&mut i, &mut line, &mut col);
            let mut delim = Vec::new();
            while i < len && chars[i] != '(' && chars[i] != '\n' {
                delim.push(chars[i]);
                advance(&mut i, &mut line, &mut col);
            }
            if i < len && chars[i] == '(' {
                advance(&mut i, &mut line, &mut col);
                while i < len {
                    let c = advance(&mut i, &mut line, &mut col).unwrap_or('\0');
                    if c == ')' {
                        let rem = &chars[i..];
                        if rem.len() > delim.len()
                            && rem[..delim.len()] == delim[..]
                            && rem[delim.len()] == '"'
                        {
                            for _ in 0..=delim.len() {
                                advance(&mut i, &mut line, &mut col);
                            }
                            break;
                        }
                    }
                }
            }
            at_line_start = false;
            tokens.push(Token {
                kind: TokKind::Other,
                line,
                col,
            });
            continue;
        }

        // Standard string literal `"..."`.
        if ch == '"' {
            let s_line = line;
            let s_col = col;
            advance(&mut i, &mut line, &mut col);
            while i < len {
                let c = advance(&mut i, &mut line, &mut col).unwrap_or('\0');
                if c == '\\' && i < len {
                    advance(&mut i, &mut line, &mut col);
                } else if c == '"' {
                    break;
                }
            }
            at_line_start = false;
            tokens.push(Token {
                kind: TokKind::Other,
                line: s_line,
                col: s_col,
            });
            continue;
        }

        // Char literal `'...'`.
        if ch == '\'' {
            let c_line = line;
            let c_col = col;
            advance(&mut i, &mut line, &mut col);
            while i < len {
                let c = advance(&mut i, &mut line, &mut col).unwrap_or('\0');
                if c == '\\' && i < len {
                    advance(&mut i, &mut line, &mut col);
                } else if c == '\'' {
                    break;
                }
            }
            at_line_start = false;
            tokens.push(Token {
                kind: TokKind::Other,
                line: c_line,
                col: c_col,
            });
            continue;
        }

        // Identifiers (skip single-char raw string prefix 'R' already handled above).
        if is_ident_start(ch) {
            let t_line = line;
            let t_col = col;
            let mut ident = String::new();
            while i < len && is_ident_continue(chars[i]) {
                ident.push(chars[i]);
                advance(&mut i, &mut line, &mut col);
            }
            at_line_start = false;
            tokens.push(Token {
                kind: TokKind::Ident(ident),
                line: t_line,
                col: t_col,
            });
            continue;
        }

        // Two-character tokens `::` and `->`.
        let t_line = line;
        let t_col = col;
        if ch == ':' && i + 1 < len && chars[i + 1] == ':' {
            advance(&mut i, &mut line, &mut col);
            advance(&mut i, &mut line, &mut col);
            at_line_start = false;
            tokens.push(Token {
                kind: TokKind::DoubleColon,
                line: t_line,
                col: t_col,
            });
            continue;
        }
        if ch == '-' && i + 1 < len && chars[i + 1] == '>' {
            advance(&mut i, &mut line, &mut col);
            advance(&mut i, &mut line, &mut col);
            at_line_start = false;
            tokens.push(Token {
                kind: TokKind::Arrow,
                line: t_line,
                col: t_col,
            });
            continue;
        }

        advance(&mut i, &mut line, &mut col);
        at_line_start = false;
        let kind = if matches!(
            ch,
            '{' | '}' | '(' | ')' | '[' | ']' | '<' | '>' | ';' | '=' | ',' | ':' | '~' | '*' | '&'
        ) {
            TokKind::Punct(ch)
        } else {
            TokKind::Other
        };
        tokens.push(Token {
            kind,
            line: t_line,
            col: t_col,
        });
    }

    tokens
}

fn is_raw_string_start(chars: &[char], i: usize) -> bool {
    if chars.get(i) != Some(&'R') || chars.get(i + 1) != Some(&'"') {
        return false;
    }
    if i == 0 {
        return true;
    }
    let prev = chars[i - 1];
    // Allow standalone R"..." or encoding prefixes u8R"...", uR"...", UR"...", LR"...".
    if !is_ident_continue(prev) {
        return true;
    }
    matches!(prev, 'L' | 'u' | 'U') && (i < 2 || !is_ident_continue(chars[i - 2]))
        || (prev == '8'
            && i >= 2
            && chars[i - 2] == 'u'
            && (i < 3 || !is_ident_continue(chars[i - 3])))
}

fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn is_ident_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

#[derive(Debug, Clone)]
enum ScopeKind {
    Namespace(String),
    Type(String),
    Enum,
    Function,
}

fn scope_string(stack: &[ScopeKind]) -> Option<String> {
    let mut parts = Vec::new();
    for s in stack {
        match s {
            ScopeKind::Namespace(n) | ScopeKind::Type(n) => parts.push(n.as_str()),
            ScopeKind::Enum | ScopeKind::Function => {}
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("::"))
    }
}

fn inside_function(stack: &[ScopeKind]) -> bool {
    stack.iter().any(|s| matches!(s, ScopeKind::Function))
}

fn inside_type(stack: &[ScopeKind]) -> bool {
    matches!(stack.last(), Some(ScopeKind::Type(_)))
}

fn inside_enum(stack: &[ScopeKind]) -> bool {
    matches!(stack.last(), Some(ScopeKind::Enum))
}

fn skip_balanced(tokens: &[Token], mut i: usize, open: char, close: char) -> usize {
    if i >= tokens.len() || !tokens[i].is_punct(open) {
        return i;
    }
    let mut depth = 0usize;
    while i < tokens.len() {
        if tokens[i].is_punct(open) {
            depth += 1;
        } else if tokens[i].is_punct(close) {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    i
}

/// Skips leading `template <...>` and `[[...]]` attribute lists.
fn skip_template_and_attrs(tokens: &[Token], mut i: usize) -> usize {
    while i < tokens.len() {
        if tokens[i].as_ident() == Some("template")
            && i + 1 < tokens.len()
            && tokens[i + 1].is_punct('<')
        {
            i = skip_balanced(tokens, i + 1, '<', '>');
            continue;
        }
        if tokens[i].is_punct('[') && i + 1 < tokens.len() && tokens[i + 1].is_punct('[') {
            i = skip_balanced(tokens, i, '[', ']');
            continue;
        }
        break;
    }
    i
}

fn skip_statement_attrs(tokens: &[Token], mut i: usize) -> usize {
    while i < tokens.len() {
        if tokens[i].is_punct('[') && i + 1 < tokens.len() && tokens[i + 1].is_punct('[') {
            i = skip_balanced(tokens, i, '[', ']');
            continue;
        }
        if matches!(
            tokens[i].as_ident(),
            Some("alignas") | Some("__attribute__")
        ) && i + 1 < tokens.len()
            && tokens[i + 1].is_punct('(')
        {
            i = skip_balanced(tokens, i + 1, '(', ')');
            continue;
        }
        break;
    }
    i
}

fn is_control_or_non_fn_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "if" | "else"
            | "for"
            | "while"
            | "do"
            | "switch"
            | "catch"
            | "try"
            | "return"
            | "sizeof"
            | "alignof"
            | "decltype"
            | "static_assert"
            | "noexcept"
            | "requires"
            | "co_await"
            | "co_return"
            | "co_yield"
            | "new"
            | "delete"
            | "throw"
            | "namespace"
            | "class"
            | "struct"
            | "union"
            | "enum"
            | "typedef"
            | "using"
            | "alignas"
            | "concept"
            | "extern"
            | "attribute"
            | "__attribute__"
            | "__declspec"
    )
}

/// Parses C/C++ outline symbols (namespaces, classes, structs, unions, enums,
/// functions, methods, `#define` macros, `typedef`, and `using` aliases) with
/// 1-based `line` and `col`, ignoring comments and string/char literals.
pub fn parse_cpp_symbols(content: &str) -> Vec<SymbolInfo> {
    if content.is_empty() {
        return Vec::new();
    }

    let mut symbols = Vec::new();
    let tokens = tokenize_cpp(content, &mut symbols);
    let mut scope_stack: Vec<ScopeKind> = Vec::new();
    let mut stmt_start = 0usize;
    let mut i = 0usize;

    while i < tokens.len() {
        if tokens[i].is_punct('}') {
            scope_stack.pop();
            i += 1;
            stmt_start = i;
            continue;
        }

        if tokens[i].is_punct(';') {
            if !inside_function(&scope_stack) && !inside_enum(&scope_stack) {
                if let Some(sym) = parse_declaration_stmt(&tokens[stmt_start..i], &scope_stack) {
                    symbols.push(sym);
                }
            }
            i += 1;
            stmt_start = i;
            continue;
        }

        if tokens[i].is_punct('{') {
            if inside_function(&scope_stack) {
                scope_stack.push(ScopeKind::Function);
                i += 1;
                stmt_start = i;
                continue;
            }
            if inside_enum(&scope_stack) {
                scope_stack.push(ScopeKind::Enum);
                i += 1;
                stmt_start = i;
                continue;
            }

            let stmt = &tokens[stmt_start..i];
            let new_scope = parse_block_opener(stmt, &scope_stack, &mut symbols);
            scope_stack.push(new_scope);
            i += 1;
            stmt_start = i;
            continue;
        }

        // Skip access specifier labels like `public:`, `protected:`, `private:` at class scope.
        if inside_type(&scope_stack)
            && tokens[i].is_punct(':')
            && i > stmt_start
            && i - stmt_start == 1
            && matches!(
                tokens[stmt_start].as_ident(),
                Some("public") | Some("protected") | Some("private")
            )
        {
            i += 1;
            stmt_start = i;
            continue;
        }

        // Skip parens/brackets so `;` or `{` inside expressions/for-loops/attributes don't split headers early.
        if tokens[i].is_punct('(') {
            i = skip_balanced(&tokens, i, '(', ')');
            continue;
        }
        if tokens[i].is_punct('[') {
            i = skip_balanced(&tokens, i, '[', ']');
            continue;
        }

        i += 1;
    }

    symbols.sort_by_key(|s| (s.line, s.col));
    symbols
}

fn parse_block_opener(
    raw_stmt: &[Token],
    scope_stack: &[ScopeKind],
    symbols: &mut Vec<SymbolInfo>,
) -> ScopeKind {
    let mut start = skip_template_and_attrs(raw_stmt, 0);
    while start < raw_stmt.len() {
        if matches!(
            raw_stmt[start].as_ident(),
            Some("inline") | Some("export") | Some("extern")
        ) {
            // Skip `extern "C"` linkage blocks cleanly as transparent scope.
            if raw_stmt[start].as_ident() == Some("extern")
                && start + 1 < raw_stmt.len()
                && matches!(raw_stmt[start + 1].kind, TokKind::Other)
            {
                return ScopeKind::Enum;
            }
            start += 1;
        } else {
            break;
        }
    }
    let stmt = &raw_stmt[start..];
    if stmt.is_empty() {
        return ScopeKind::Function;
    }

    // 1. Namespace: `namespace foo` or `namespace a::b`.
    if stmt[0].as_ident() == Some("namespace") {
        let mut idx = 1;
        let mut parts = Vec::new();
        let mut first_tok: Option<&Token> = None;
        while idx < stmt.len() {
            if let Some(name) = stmt[idx].as_ident() {
                if first_tok.is_none() {
                    first_tok = Some(&stmt[idx]);
                }
                parts.push(name);
                idx += 1;
                if idx < stmt.len() && matches!(stmt[idx].kind, TokKind::DoubleColon) {
                    idx += 1;
                    continue;
                }
            }
            break;
        }
        if let Some(tok) = first_tok {
            let full_name = parts.join("::");
            let parent = scope_string(scope_stack);
            symbols.push(SymbolInfo {
                name: full_name.clone(),
                kind: "namespace".to_string(),
                line: tok.line,
                col: tok.col,
                scope: parent,
            });
            return ScopeKind::Namespace(full_name);
        }
        return ScopeKind::Namespace(String::new());
    }

    // 2. Class / struct / union / enum.
    if let Some(kw) = stmt[0].as_ident() {
        if matches!(kw, "class" | "struct" | "union") {
            let mut idx = skip_statement_attrs(stmt, 1);
            // Skip optional Windows `__declspec(dllexport)` style macros/keywords.
            if idx < stmt.len() && stmt[idx].as_ident() == Some("__declspec") {
                idx = skip_balanced(stmt, idx + 1, '(', ')');
            }
            idx = skip_statement_attrs(stmt, idx);
            if let Some(name_tok) = find_last_type_name_before_base(stmt, idx) {
                let name = name_tok.as_ident().unwrap_or_default().to_string();
                symbols.push(SymbolInfo {
                    name: name.clone(),
                    kind: kw.to_string(),
                    line: name_tok.line,
                    col: name_tok.col,
                    scope: scope_string(scope_stack),
                });
                return ScopeKind::Type(name);
            }
            return ScopeKind::Type(String::new());
        }
        if kw == "enum" {
            let mut idx = 1;
            if idx < stmt.len() && matches!(stmt[idx].as_ident(), Some("class") | Some("struct")) {
                idx += 1;
            }
            idx = skip_statement_attrs(stmt, idx);
            if let Some(name_tok) = stmt.get(idx).filter(|t| t.as_ident().is_some()) {
                let name = name_tok.as_ident().unwrap_or_default().to_string();
                symbols.push(SymbolInfo {
                    name,
                    kind: "enum".to_string(),
                    line: name_tok.line,
                    col: name_tok.col,
                    scope: scope_string(scope_stack),
                });
            }
            return ScopeKind::Enum;
        }
    }

    // 3. Function or method definition.
    if let Some(sym) = parse_callable(stmt, scope_stack, true) {
        symbols.push(sym);
    }
    ScopeKind::Function
}

fn find_last_type_name_before_base<'a>(stmt: &'a [Token], mut idx: usize) -> Option<&'a Token> {
    let mut name_tok: Option<&'a Token> = None;
    while idx < stmt.len() {
        if stmt[idx].is_punct(':')
            || stmt[idx].is_punct('<')
            || stmt[idx].as_ident() == Some("final")
        {
            break;
        }
        if stmt[idx].as_ident().is_some() {
            name_tok = Some(&stmt[idx]);
            idx += 1;
            if idx < stmt.len() && matches!(stmt[idx].kind, TokKind::DoubleColon) {
                idx += 1;
                continue;
            }
        } else {
            break;
        }
    }
    name_tok
}

fn parse_declaration_stmt(raw_stmt: &[Token], scope_stack: &[ScopeKind]) -> Option<SymbolInfo> {
    let start = skip_template_and_attrs(raw_stmt, 0);
    let stmt = &raw_stmt[start..];
    if stmt.is_empty() {
        return None;
    }

    // `using Alias = ...;` (ignore `using namespace ...;` and `using Base::member;`).
    if stmt[0].as_ident() == Some("using") {
        if stmt.len() >= 4
            && stmt[1].as_ident().is_some()
            && stmt[1].as_ident() != Some("namespace")
            && stmt[2].is_punct('=')
        {
            let name = stmt[1].as_ident()?.to_string();
            return Some(SymbolInfo {
                name,
                kind: "using".to_string(),
                line: stmt[1].line,
                col: stmt[1].col,
                scope: scope_string(scope_stack),
            });
        }
        return None;
    }

    // `typedef ... Name;` (or function-pointer typedef).
    if stmt[0].as_ident() == Some("typedef") {
        // Ignore trailing array brackets like `typedef int Arr[4];`
        let mut end = stmt.len();
        while end >= 2 && stmt[end - 1].is_punct(']') {
            let mut depth = 0usize;
            while end > 0 {
                end -= 1;
                if stmt[end].is_punct(']') {
                    depth += 1;
                } else if stmt[end].is_punct('[') {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
        }
        if end >= 3 {
            if let Some(tok) = stmt[..end].last().filter(|t| t.as_ident().is_some()) {
                return Some(SymbolInfo {
                    name: tok.as_ident()?.to_string(),
                    kind: "typedef".to_string(),
                    line: tok.line,
                    col: tok.col,
                    scope: scope_string(scope_stack),
                });
            }
        }
        return None;
    }

    // Skip forward declarations (`class Foo;`, `struct Bar;`, `enum Baz;`).
    if matches!(
        stmt[0].as_ident(),
        Some("class") | Some("struct") | Some("union") | Some("enum") | Some("friend")
    ) {
        return None;
    }

    // Function or method declaration (skip variable initializations with `=`).
    parse_callable(stmt, scope_stack, false)
}

fn parse_callable(
    stmt: &[Token],
    scope_stack: &[ScopeKind],
    is_definition: bool,
) -> Option<SymbolInfo> {
    // Find the parameter list `(` belonging to the callable (ignore `=` initializers before `(`).
    let mut paren_idx: Option<usize> = None;
    let mut i = 0usize;
    while i < stmt.len() {
        if stmt[i].is_punct('=') && !is_operator_decl(stmt, i) {
            return None;
        }
        // In constructor definitions, member initializer list starts at a single `:` after `)`.
        if stmt[i].is_punct('(') {
            // Skip `alignas(...)`, `__attribute__((...))`, `__declspec(...)`, `requires(...)`.
            if i > 0
                && matches!(
                    stmt[i - 1].as_ident(),
                    Some("alignas") | Some("__attribute__") | Some("__declspec") | Some("decltype")
                )
            {
                i = skip_balanced(stmt, i, '(', ')');
                continue;
            }
            paren_idx = Some(i);
            break;
        }
        i += 1;
    }
    let p_idx = paren_idx?;
    if p_idx == 0 {
        return None;
    }

    let after_p = skip_balanced(stmt, p_idx, '(', ')');
    // Reject obvious variable declarations like `Foo x(1, 2);` unless it's a definition `{...}`
    // or has trailing qualifiers/explicit return type.
    if !is_definition && after_p < stmt.len() {
        let next = &stmt[after_p];
        let allowed_after = matches!(
            next.as_ident(),
            Some("const")
                | Some("noexcept")
                | Some("override")
                | Some("final")
                | Some("volatile")
                | Some("requires")
        ) || matches!(next.kind, TokKind::Arrow)
            || next.is_punct('=')
            || next.is_punct('&');
        if !allowed_after {
            return None;
        }
    }

    // Handle `operator ...(...)` declarations.
    if let Some((op_name, op_tok)) = extract_operator_name(stmt, p_idx) {
        let mut scope = scope_string(scope_stack);
        if let Some(qual) = extract_qualifier_before(stmt, op_tok.0) {
            scope = Some(match scope {
                Some(s) => format!("{s}::{qual}"),
                None => qual,
            });
        }
        let kind = if scope.is_some() && inside_type(scope_stack) {
            "method"
        } else {
            "function"
        };
        return Some(SymbolInfo {
            name: op_name,
            kind: kind.to_string(),
            line: stmt[op_tok.1].line,
            col: stmt[op_tok.1].col,
            scope,
        });
    }

    let name_idx = p_idx - 1;
    let name_tok = &stmt[name_idx];
    let raw_name = name_tok.as_ident()?;
    if is_control_or_non_fn_keyword(raw_name) {
        return None;
    }

    // Reject declarations whose "name" is preceded only by `return` or `throw`.
    if name_idx > 0
        && matches!(
            stmt[name_idx - 1].as_ident(),
            Some("return") | Some("throw")
        )
    {
        return None;
    }

    // Handle destructors `~Foo()`.
    let (final_name, qual_end) = if name_idx > 0 && stmt[name_idx - 1].is_punct('~') {
        (format!("~{raw_name}"), name_idx - 1)
    } else {
        (raw_name.to_string(), name_idx)
    };

    // Require either a preceding type/qualifier token OR being inside a class/struct (constructor/destructor).
    if qual_end == 0 && !inside_type(scope_stack) {
        return None;
    }

    let qualified_prefix = extract_qualifier_before(stmt, qual_end);
    let mut scope = scope_string(scope_stack);
    let is_method = inside_type(scope_stack) || qualified_prefix.is_some();
    if let Some(qual) = qualified_prefix {
        scope = Some(match scope {
            Some(s) => format!("{s}::{qual}"),
            None => qual,
        });
    }

    let is_qualified_method = scope.as_deref().is_some_and(|s| {
        s.contains("::") || !matches!(scope_stack.last(), Some(ScopeKind::Namespace(ns)) if ns == s)
    });
    let kind = if is_method && (inside_type(scope_stack) || is_qualified_method) {
        "method"
    } else {
        "function"
    };

    Some(SymbolInfo {
        name: final_name,
        kind: kind.to_string(),
        line: name_tok.line,
        col: name_tok.col,
        scope,
    })
}

fn is_operator_decl(stmt: &[Token], idx: usize) -> bool {
    (0..idx)
        .rev()
        .take(3)
        .any(|k| stmt[k].as_ident() == Some("operator"))
}

fn extract_operator_name(stmt: &[Token], paren_idx: usize) -> Option<(String, (usize, usize))> {
    let start = paren_idx.saturating_sub(4);
    for (k, tok) in stmt.iter().enumerate().take(paren_idx).skip(start) {
        if tok.as_ident() == Some("operator") {
            return Some(("operator".to_string(), (k, k)));
        }
    }
    None
}

fn extract_qualifier_before(stmt: &[Token], name_idx: usize) -> Option<String> {
    let mut idx = name_idx;
    if idx == 0 || !matches!(stmt[idx - 1].kind, TokKind::DoubleColon) {
        return None;
    }
    let mut parts = Vec::new();
    while idx >= 2 && matches!(stmt[idx - 1].kind, TokKind::DoubleColon) {
        idx -= 2;
        if stmt[idx].is_punct('>') {
            // Skip template args on qualified class name like `Foo<T>::bar`.
            let mut depth = 0usize;
            while idx > 0 {
                if stmt[idx].is_punct('>') {
                    depth += 1;
                } else if stmt[idx].is_punct('<') {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                idx -= 1;
            }
            if idx == 0 {
                break;
            }
            idx -= 1;
        }
        if let Some(ident) = stmt[idx].as_ident() {
            parts.push(ident);
        } else {
            break;
        }
    }
    if parts.is_empty() {
        None
    } else {
        parts.reverse();
        Some(parts.join("::"))
    }
}

/// Fallback identifier, document-symbol, C++ keyword, and STL completion engine
/// used when `clangd` is unavailable. Accepts 1-based `line` and `col` (UTF-8 char index).
pub fn complete_fallback(content: &str, line: u32, col: u32) -> Vec<CompletionItem> {
    let prefix = identifier_prefix_at(content, line, col);
    let prefix_lower = prefix.to_ascii_lowercase();

    let mut items_by_label: HashMap<String, (u8, CompletionItem)> = HashMap::new();
    let mut insert = |rank: u8, item: CompletionItem| {
        let key = item.label.clone();
        items_by_label
            .entry(key)
            .and_modify(|entry| {
                if rank < entry.0 {
                    *entry = (rank, item.clone());
                }
            })
            .or_insert((rank, item));
    };

    // 1. Document symbols (highest priority).
    for sym in parse_cpp_symbols(content) {
        if sym.name.is_empty() || sym.name.starts_with('~') {
            continue;
        }
        if matches_prefix(&sym.name, &prefix, &prefix_lower) {
            let tier = match_tier(&sym.name, &prefix, &prefix_lower);
            insert(
                tier,
                CompletionItem {
                    label: sym.name.clone(),
                    kind: sym.kind,
                    detail: sym.scope,
                    insert_text: Some(sym.name),
                },
            );
        }
    }

    // 2. Document identifiers (excluding comments & strings).
    let mut dummy_macros = Vec::new();
    for tok in tokenize_cpp(content, &mut dummy_macros) {
        if let Some(ident) = tok.as_ident() {
            if ident.len() >= 2 && ident != prefix && matches_prefix(ident, &prefix, &prefix_lower)
            {
                let tier = match_tier(ident, &prefix, &prefix_lower) + 4;
                insert(
                    tier,
                    CompletionItem {
                        label: ident.to_string(),
                        kind: "identifier".to_string(),
                        detail: None,
                        insert_text: Some(ident.to_string()),
                    },
                );
            }
        }
    }

    // 3. Common C++20/23 keywords.
    for kw in CPP_KEYWORDS {
        if matches_prefix(kw, &prefix, &prefix_lower) {
            let tier = match_tier(kw, &prefix, &prefix_lower) + 8;
            insert(
                tier,
                CompletionItem {
                    label: (*kw).to_string(),
                    kind: "keyword".to_string(),
                    detail: Some("C++ keyword".to_string()),
                    insert_text: Some((*kw).to_string()),
                },
            );
        }
    }

    // 4. Common STL symbols.
    for stl in CPP_STL_SYMBOLS {
        if matches_prefix(stl, &prefix, &prefix_lower) {
            let tier = match_tier(stl, &prefix, &prefix_lower) + 6;
            insert(
                tier,
                CompletionItem {
                    label: (*stl).to_string(),
                    kind: "class".to_string(),
                    detail: Some("STL".to_string()),
                    insert_text: Some((*stl).to_string()),
                },
            );
        }
    }

    let mut ranked: Vec<(u8, CompletionItem)> = items_by_label.into_values().collect();
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.label.cmp(&b.1.label)));
    ranked.truncate(MAX_FALLBACK_COMPLETIONS);
    ranked.into_iter().map(|(_, item)| item).collect()
}

fn identifier_prefix_at(content: &str, line: u32, col: u32) -> String {
    if line == 0 || col <= 1 {
        return String::new();
    }
    let Some(line_str) = content.split('\n').nth((line - 1) as usize) else {
        return String::new();
    };
    let line_str = line_str.strip_suffix('\r').unwrap_or(line_str);
    let chars: Vec<char> = line_str.chars().collect();
    let cursor = ((col - 1) as usize).min(chars.len());
    let mut start = cursor;
    while start > 0 && is_ident_continue(chars[start - 1]) {
        start -= 1;
    }
    chars[start..cursor].iter().collect()
}

fn matches_prefix(candidate: &str, prefix: &str, prefix_lower: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }
    candidate.to_ascii_lowercase().contains(prefix_lower)
}

fn match_tier(candidate: &str, prefix: &str, prefix_lower: &str) -> u8 {
    if prefix.is_empty() {
        return 0;
    }
    if candidate.starts_with(prefix) {
        0
    } else if candidate.to_ascii_lowercase().starts_with(prefix_lower) {
        1
    } else {
        2
    }
}

/// Runs optional static analysis via `clang-tidy` (preferred) or `cppcheck`.
/// Validates target path containment and existence before checking linter availability.
pub fn run_lint(ws_root: &Path, rel_path: Option<&str>) -> Result<LintResponse> {
    let target_files: Vec<PathBuf> = if let Some(rel) = rel_path.filter(|s| !s.trim().is_empty()) {
        let abs = resolve_contained_path(ws_root, rel)?;
        if !abs.exists() {
            return Err(IdeError::not_found(
                "NOT_FOUND",
                format!("file not found: {rel}"),
            ));
        }
        if !abs.is_file() {
            return Err(IdeError::bad_request(
                "NOT_A_FILE",
                format!("lint target is not a file: {rel}"),
            ));
        }
        vec![abs]
    } else {
        collect_lint_targets(ws_root)
    };

    let (cfg, _) = RunnerService::load_config(ws_root).unwrap_or_default();

    if let Some(clang_tidy) = find_tool_path(CLANG_TIDY_CANDIDATES) {
        if target_files.is_empty() {
            return Ok(LintResponse {
                available: true,
                tool: "clang-tidy".to_string(),
                diagnostics: Vec::new(),
            });
        }
        let mut argv = vec![clang_tidy.to_string_lossy().into_owned()];
        let has_comp_db = ws_root.join("compile_commands.json").is_file();
        let has_flags_txt = ws_root.join("compile_flags.txt").is_file();
        if has_comp_db {
            argv.push("-p".to_string());
            argv.push(ws_root.to_string_lossy().into_owned());
        }
        for f in &target_files {
            argv.push(f.to_string_lossy().into_owned());
        }
        if !has_comp_db && !has_flags_txt {
            argv.push("--".to_string());
            argv.push(format!("-std={}", cfg.std));
            for inc in &cfg.include_dirs {
                if let Ok(inc_abs) = resolve_contained_path(ws_root, inc) {
                    if inc_abs.is_dir() {
                        argv.push(format!("-I{}", inc_abs.to_string_lossy()));
                    }
                }
            }
        }
        let opts = ProcessOptions {
            cwd: Some(ws_root.to_path_buf()),
            timeout: Some(LINT_TIMEOUT),
            max_output_bytes: Some(LINT_MAX_OUTPUT_BYTES),
            ..Default::default()
        };
        let out = run_command(&argv, &opts)
            .map_err(|e| IdeError::internal("LINT_FAILED", e.to_string()))?;
        let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
        if !out.stderr.is_empty() {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(&String::from_utf8_lossy(&out.stderr));
        }
        let diagnostics = parse_diagnostics(&combined, Some(ws_root));
        return Ok(LintResponse {
            available: true,
            tool: "clang-tidy".to_string(),
            diagnostics,
        });
    }

    if let Some(cppcheck) = find_tool_path(CPPCHECK_CANDIDATES) {
        if target_files.is_empty() {
            return Ok(LintResponse {
                available: true,
                tool: "cppcheck".to_string(),
                diagnostics: Vec::new(),
            });
        }
        let mut argv = vec![
            cppcheck.to_string_lossy().into_owned(),
            "--enable=warning,style,performance,portability".to_string(),
            "--template={file}:{line}:{column}: {severity}: {message} [{id}]".to_string(),
            "--quiet".to_string(),
        ];
        for f in &target_files {
            argv.push(f.to_string_lossy().into_owned());
        }
        let opts = ProcessOptions {
            cwd: Some(ws_root.to_path_buf()),
            timeout: Some(LINT_TIMEOUT),
            max_output_bytes: Some(LINT_MAX_OUTPUT_BYTES),
            ..Default::default()
        };
        let out = run_command(&argv, &opts)
            .map_err(|e| IdeError::internal("LINT_FAILED", e.to_string()))?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        let diagnostics = parse_cppcheck_output(&stderr, ws_root);
        return Ok(LintResponse {
            available: true,
            tool: "cppcheck".to_string(),
            diagnostics,
        });
    }

    Ok(LintResponse {
        available: false,
        tool: "none".to_string(),
        diagnostics: Vec::new(),
    })
}

fn collect_lint_targets(ws_root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let walker = WalkDir::new(ws_root).follow_links(false).into_iter();
    for entry_res in walker.filter_entry(|e| {
        if e.depth() == 0 {
            return true;
        }
        let name = e.file_name().to_string_lossy();
        !matches!(
            name.as_ref(),
            ".git" | ".codenova" | "build" | "dist" | "target" | "node_modules"
        )
    }) {
        let Ok(entry) = entry_res else {
            continue;
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if is_source_file(&name, "cpp") || is_source_file(&name, "c") {
            files.push(entry.into_path());
        }
        if files.len() >= MAX_LINT_FILES {
            break;
        }
    }
    files.sort();
    files
}

fn parse_cppcheck_output(stderr: &str, ws_root: &Path) -> Vec<Diagnostic> {
    let mut normalized = String::new();
    for line in stderr.lines() {
        let mapped = line
            .replace(": style: ", ": warning: ")
            .replace(": performance: ", ": warning: ")
            .replace(": portability: ", ": warning: ")
            .replace(": information: ", ": note: ");
        normalized.push_str(&mapped);
        normalized.push('\n');
    }
    parse_diagnostics(&normalized, Some(ws_root))
}

const CPP_KEYWORDS: &[&str] = &[
    "auto",
    "bool",
    "break",
    "case",
    "catch",
    "char",
    "class",
    "concept",
    "const",
    "consteval",
    "constexpr",
    "constinit",
    "continue",
    "default",
    "delete",
    "do",
    "double",
    "else",
    "enum",
    "explicit",
    "extern",
    "false",
    "float",
    "for",
    "friend",
    "if",
    "inline",
    "int",
    "long",
    "mutable",
    "namespace",
    "new",
    "noexcept",
    "nullptr",
    "operator",
    "private",
    "protected",
    "public",
    "requires",
    "return",
    "short",
    "signed",
    "sizeof",
    "static",
    "static_assert",
    "static_cast",
    "struct",
    "switch",
    "template",
    "this",
    "throw",
    "true",
    "try",
    "typedef",
    "typename",
    "union",
    "unsigned",
    "using",
    "virtual",
    "void",
    "volatile",
    "while",
];

const CPP_STL_SYMBOLS: &[&str] = &[
    "std",
    "cout",
    "cin",
    "cerr",
    "endl",
    "string",
    "string_view",
    "vector",
    "map",
    "unordered_map",
    "set",
    "unordered_set",
    "pair",
    "tuple",
    "optional",
    "variant",
    "unique_ptr",
    "shared_ptr",
    "make_unique",
    "make_shared",
    "array",
    "deque",
    "queue",
    "stack",
    "priority_queue",
    "sort",
    "find",
    "begin",
    "end",
    "size",
    "push_back",
    "emplace_back",
    "size_t",
    "int32_t",
    "int64_t",
    "uint32_t",
    "uint64_t",
    "move",
    "forward",
    "swap",
    "min",
    "max",
    "abs",
    "to_string",
    "getline",
];

#[cfg(test)]
mod tests {
    use std::fs;
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn parses_cpp_symbols_with_scopes_and_ignores_comments_and_strings() {
        let src = r#"
// class FakeComment { void nope() {} };
/* struct FakeBlock {
     int ignored() { return 0; }
   }; */
#define MAX_LEN 64
const char* s = "void fakeStr() {}";
const char* raw = R"TAG(
class FakeRaw { int insideRaw() { return 1; } };
)TAG";
using Score = int;
typedef unsigned long ulong_t;
namespace math {
enum class Mode { Fast, Exact };
struct Vec {
    int length() const { return 3; }
    ~Vec() {}
};
int helper(int a) {
    if (a > 0) { return a + 1; }
    for (int i = 0; i < a; ++i) {}
    return 0;
}
}
int math::Vec::dot(int b) { return b; }
int main() { return math::helper(1); }
"#;
        let syms = parse_cpp_symbols(src);
        let find = |name: &str| syms.iter().find(|s| s.name == name);

        assert_eq!(find("MAX_LEN").unwrap().kind, "macro");
        assert_eq!(find("MAX_LEN").unwrap().line, 6);
        assert_eq!(find("MAX_LEN").unwrap().col, 9);

        assert_eq!(find("Score").unwrap().kind, "using");
        assert_eq!(find("ulong_t").unwrap().kind, "typedef");

        let ns = find("math").unwrap();
        assert_eq!(ns.kind, "namespace");
        assert_eq!(ns.scope, None);

        let en = find("Mode").unwrap();
        assert_eq!(en.kind, "enum");
        assert_eq!(en.scope.as_deref(), Some("math"));

        let st = find("Vec").unwrap();
        assert_eq!(st.kind, "struct");
        assert_eq!(st.scope.as_deref(), Some("math"));

        let m = find("length").unwrap();
        assert_eq!(m.kind, "method");
        assert_eq!(m.scope.as_deref(), Some("math::Vec"));

        let dtor = find("~Vec").unwrap();
        assert_eq!(dtor.kind, "method");
        assert_eq!(dtor.scope.as_deref(), Some("math::Vec"));

        let helper = find("helper").unwrap();
        assert_eq!(helper.kind, "function");
        assert_eq!(helper.scope.as_deref(), Some("math"));

        let dot = find("dot").unwrap();
        assert_eq!(dot.kind, "method");
        assert_eq!(dot.scope.as_deref(), Some("math::Vec"));

        assert_eq!(find("main").unwrap().kind, "function");

        for bogus in [
            "FakeComment",
            "nope",
            "FakeBlock",
            "ignored",
            "fakeStr",
            "FakeRaw",
            "insideRaw",
            "if",
            "for",
        ] {
            assert!(
                find(bogus).is_none(),
                "unexpected symbol {bogus} in {syms:?}"
            );
        }
    }

    #[test]
    fn empty_source_returns_no_symbols_and_fallback_completion_works() {
        assert!(parse_cpp_symbols("").is_empty());

        let src = "int helperFn(int val) { return val; }\nint main() {\n  return hel\n}\n";
        let items = complete_fallback(src, 3, 13);
        let labels: std::collections::HashSet<&str> =
            items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains("helperFn"), "items={items:?}");
        assert!(items[0].label == "helperFn");

        let stl_items = complete_fallback("std::vec\n", 1, 9);
        assert!(stl_items.iter().any(|i| i.label == "vector"));

        // Out-of-bounds positions return gracefully without panicking.
        let _ = complete_fallback(src, 0, 0);
        let _ = complete_fallback(src, 999, 999);
    }

    #[test]
    fn run_lint_validates_missing_file_and_runs_linter() {
        let tmp = TempDir::new().unwrap();
        let err = run_lint(tmp.path(), Some("missing.cpp")).unwrap_err();
        assert_eq!(err.http_status(), 404);

        let esc = run_lint(tmp.path(), Some("../secret.cpp")).unwrap_err();
        assert!(matches!(esc.http_status(), 400 | 403));

        fs::write(
            tmp.path().join("lint.cpp"),
            "int main() { int unused = 1; return 0; }\n",
        )
        .unwrap();
        let res = run_lint(tmp.path(), Some("lint.cpp")).unwrap();
        // Either clang-tidy or cppcheck is installed on this devbox.
        assert!(res.available);
        assert!(matches!(res.tool.as_str(), "clang-tidy" | "cppcheck"));
    }
}
