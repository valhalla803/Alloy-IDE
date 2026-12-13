//! Zero-latency local completions (imports, document symbols, builtins, keywords)
//! and fast-mode configuration for embedded Termux `pylsp`.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::lsp_protocol::ParsedCompletion;

const PY_STDLIB: &[&str] = &[
    "os", "sys", "json", "re", "math", "time", "datetime", "pathlib", "random", "subprocess",
    "threading", "asyncio", "collections", "itertools", "functools", "typing", "urllib", "http",
    "socket", "sqlite3", "csv", "logging", "argparse", "shutil", "glob", "hashlib", "base64",
    "requests", "flask", "numpy", "pandas",
];

const PY_BUILTINS: &[&str] = &[
    "print", "len", "range", "int", "str", "float", "bool", "list", "dict", "set", "tuple",
    "open", "input", "enumerate", "zip", "map", "filter", "sorted", "reversed", "sum", "min",
    "max", "abs", "round", "isinstance", "type", "hasattr", "getattr", "setattr", "super",
    "format", "repr", "chr", "ord", "any", "all", "next", "iter", "Exception", "ValueError",
    "TypeError", "KeyError", "IndexError", "FileNotFoundError", "RuntimeError", "__init__",
    "__name__", "__main__", "self",
];

const PY_KEYWORDS: &[&str] = &[
    "def", "class", "return", "import", "from", "as", "if", "elif", "else", "for", "while",
    "break", "continue", "pass", "try", "except", "finally", "raise", "with", "yield", "lambda",
    "async", "await", "True", "False", "None", "and", "or", "not", "in", "is", "global",
    "nonlocal", "assert", "del", "match", "case",
];

const C_BUILTINS: &[&str] = &[
    "printf", "scanf", "fprintf", "sprintf", "snprintf", "malloc", "calloc", "realloc", "free",
    "memcpy", "memset", "strlen", "strcmp", "strcpy", "strncpy", "fopen", "fclose", "fread",
    "fwrite", "exit", "NULL", "size_t", "uint8_t", "uint32_t", "int32_t", "int64_t", "stdbool",
    "std::cout", "std::cin", "std::endl", "std::string", "std::vector", "std::map", "std::pair",
    "std::unique_ptr", "std::shared_ptr", "std::move", "std::sort", "push_back", "emplace_back",
];

const C_KEYWORDS: &[&str] = &[
    "int", "void", "char", "float", "double", "long", "short", "unsigned", "signed", "bool",
    "const", "static", "extern", "struct", "enum", "union", "typedef", "sizeof", "return",
    "if", "else", "for", "while", "do", "switch", "case", "default", "break", "continue",
    "class", "public", "private", "protected", "namespace", "template", "typename", "auto",
    "nullptr", "true", "false", "include", "define",
];

const RS_BUILTINS: &[&str] = &[
    "println!", "print!", "format!", "vec!", "eprintln!", "dbg!", "Option", "Some", "None",
    "Result", "Ok", "Err", "String", "Vec", "HashMap", "HashSet", "Box", "Rc", "Arc", "Mutex",
    "PathBuf", "Path", "usize", "isize", "u8", "u32", "u64", "i32", "i64", "f32", "f64", "bool",
    "clone", "unwrap_or", "unwrap_or_else", "into_iter", "iter", "collect", "push", "len",
];

const RS_KEYWORDS: &[&str] = &[
    "fn", "let", "mut", "pub", "struct", "enum", "impl", "trait", "for", "while", "loop",
    "if", "else", "match", "return", "break", "continue", "use", "mod", "crate", "self",
    "Self", "super", "where", "type", "const", "static", "async", "await", "move", "ref",
    "true", "false", "as", "in",
];

/// Returns fast-mode `workspace/didChangeConfiguration` settings for `pylsp` on mobile.
pub fn pylsp_fast_config() -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "workspace/didChangeConfiguration",
        "params": {
            "settings": {
                "pylsp": {
                    "plugins": {
                        "jedi_completion": {
                            "enabled": true,
                            "fuzzy": false,
                            "include_params": false,
                            "eager": false,
                            "resolve_at_most": 10
                        },
                        "ruff": { "enabled": true },
                        "pyflakes": { "enabled": true },
                        "pycodestyle": { "enabled": false },
                        "mccabe": { "enabled": false },
                        "yapf": { "enabled": false },
                        "autopep8": { "enabled": false },
                        "flake8": { "enabled": false },
                        "pylint": { "enabled": false },
                        "preload": { "enabled": false },
                        "rope_autoimport": { "enabled": false },
                        "rope_completion": { "enabled": false }
                    }
                }
            }
        }
    })
}

/// Computes instant (<1ms) local completions for any symbol (imports, vars, defs, builtins, keywords).
pub fn instant_completions(
    code: &str,
    cursor_byte: usize,
    lang_badge: &str,
    prefix: &str,
) -> Vec<ParsedCompletion> {
    if prefix.is_empty() {
        return Vec::new();
    }
    let pref_low = prefix.to_ascii_lowercase();
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(20);

    // 0. If typing after `import ` or `from ` in Python, suggest modules first.
    if lang_badge == "PY" && is_in_import_line(code, cursor_byte) {
        for &m in PY_STDLIB {
            if m.to_ascii_lowercase().starts_with(&pref_low) && seen.insert(m.to_string()) {
                push_item(&mut out, m, "mod", 4);
                if out.len() >= 16 { return out; }
            }
        }
    }

    // 1. Imported modules & aliases in the current file (e.g. `import os` -> typing `o` gives `os`).
    if lang_badge == "PY" {
        for imp in collect_python_imports(code) {
            if imp.eq_ignore_ascii_case(prefix) { continue; }
            if imp.to_ascii_lowercase().starts_with(&pref_low) && seen.insert(imp.clone()) {
                push_item(&mut out, &imp, "mod", 4);
                if out.len() >= 12 { break; }
            }
        }
    }

    // 2. All identifiers already defined/used in the current file (vars, functions, classes).
    for ident in collect_document_identifiers(code, prefix) {
        if ident.to_ascii_lowercase().starts_with(&pref_low) && seen.insert(ident.clone()) {
            push_item(&mut out, &ident, "var", 2);
            if out.len() >= 14 { break; }
        }
    }

    // 3. Language builtins and keywords.
    let (builtins, keywords) = match lang_badge {
        "PY" => (PY_BUILTINS, PY_KEYWORDS),
        "C" | "CPP" => (C_BUILTINS, C_KEYWORDS),
        "RS" => (RS_BUILTINS, RS_KEYWORDS),
        _ => return out,
    };

    for &b in builtins {
        if b.eq_ignore_ascii_case(prefix) { continue; }
        if b.to_ascii_lowercase().starts_with(&pref_low) && seen.insert(b.to_string()) {
            push_item(&mut out, b, "fn", 1);
            if out.len() >= 18 { return out; }
        }
    }

    for &kw in keywords {
        if kw.eq_ignore_ascii_case(prefix) { continue; }
        if kw.to_ascii_lowercase().starts_with(&pref_low) && seen.insert(kw.to_string()) {
            push_item(&mut out, kw, "kw", 5);
            if out.len() >= 18 { break; }
        }
    }

    out
}

fn push_item(out: &mut Vec<ParsedCompletion>, text: &str, badge: &'static str, color_id: i32) {
    out.push(ParsedCompletion {
        label: text.to_string(),
        insert_text: text.to_string(),
        detail: String::new(),
        kind_badge: badge,
        kind_color_id: color_id,
    });
}

fn is_in_import_line(code: &str, cursor_byte: usize) -> bool {
    let mut end = cursor_byte.min(code.len());
    while end > 0 && !code.is_char_boundary(end) { end -= 1; }
    let line = code[..end].rsplit('\n').next().unwrap_or("").trim_start();
    line.starts_with("import ") || line.starts_with("from ")
}

fn collect_python_imports(code: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in code.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("import ") {
            for part in rest.split(',') {
                let p = part.trim();
                let name = if let Some((_, alias)) = p.split_once(" as ") {
                    alias.trim()
                } else {
                    p.split('.').next().unwrap_or("").trim()
                };
                if !name.is_empty() { out.push(name.to_string()); }
            }
        } else if let Some(rest) = line.strip_prefix("from ") {
            if let Some((_, imported)) = rest.split_once(" import ") {
                for part in imported.split(',') {
                    let p = part.trim();
                    let name = if let Some((_, alias)) = p.split_once(" as ") {
                        alias.trim()
                    } else {
                        p
                    };
                    if !name.is_empty() && name != "*" { out.push(name.to_string()); }
                }
            }
        }
    }
    out
}

fn collect_document_identifiers(code: &str, active_prefix: &str) -> Vec<String> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    let mut idx_map = HashMap::<String, usize>::new();

    for token in code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        if token.len() < 2 || token.len() > 40 { continue; }
        if token.as_bytes().first().map(|b| b.is_ascii_digit()).unwrap_or(true) { continue; }
        if let Some(&pos) = idx_map.get(token) {
            counts[pos].1 += 1;
        } else {
            idx_map.insert(token.to_string(), counts.len());
            counts.push((token.to_string(), 1));
        }
    }

    counts
        .into_iter()
        .filter(|(word, cnt)| word != active_prefix || *cnt > 1)
        .map(|(word, _)| word)
        .collect()
}
