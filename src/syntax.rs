//! Lightweight syntax highlighter with soft word-wrap support and per-row selection spans.

use crate::brackets::{BracketGuide, apply_rainbow_brackets_and_guides};
use crate::editor_cursor::LineSelectionSpan;

/// Semantic token category mapped to theme colors in Slint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum TokenKind {
    Plain = 0,
    Keyword = 1,
    String = 2,
    Number = 3,
    Comment = 4,
    Function = 5,
    Operator = 6,
    Key = 7,
    Builtin = 8,
    Bracket0 = 10, Bracket1 = 11, Bracket2 = 12, Bracket3 = 13, Bracket4 = 14,
    Bracket5 = 15, Bracket6 = 16, Bracket7 = 17, Bracket8 = 18, Bracket9 = 19,
    BracketError = 20,
}

/// Highlighted slice of text within a single visual row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightSpan {
    pub text: String,
    pub kind: TokenKind,
}

/// Complete render data for one visual row in the soft-wrapped code editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightedLine {
    pub line_number: i32,
    pub is_first_wrap: bool,
    pub spans: Vec<HighlightSpan>,
    pub selection: LineSelectionSpan,
    pub guides: Vec<BracketGuide>,
}

/// Maps a visual row back to its logical line and character range for accurate tap hit-testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisualRowMeta {
    pub logical_line: usize,
    pub start_col: usize,
    pub end_col: usize,
}

/// Returns a single 1:1 visual range per logical line (no-wrap) so overlay matches TextInput exactly.
pub fn compute_wrap_ranges(line: &str, _max_cols: usize) -> Vec<(usize, usize)> {
    vec![(0, line.chars().count())]
}

/// Highlights `code` for `lang_badge` and soft-wraps logical lines into visual rows of `wrap_cols`.
pub fn highlight_document_wrapped(
    code: &str,
    lang_badge: &str,
    selection_spans: &[LineSelectionSpan],
    wrap_cols: usize,
) -> (Vec<HighlightedLine>, Vec<VisualRowMeta>) {
    let max_cols = wrap_cols.max(8);
    let mut out = Vec::new();
    let mut meta = Vec::new();

    for (idx, line) in code.split('\n').enumerate() {
        let spans = match lang_badge {
            "JSON" => tokenize_json_line(line),
            "JS" => tokenize_js_line(line),
            "C" | "CPP" => tokenize_c_cpp_line(line),
            "RS" => tokenize_rust_line(line),
            _ => tokenize_python_line(line),
        };
        let sel = selection_spans.get(idx).copied().unwrap_or_default();
        let ranges = compute_wrap_ranges(line, max_cols);

        for (wrap_idx, (c_start, c_end)) in ranges.into_iter().enumerate() {
            let row_spans = slice_spans(&spans, c_start, c_end);
            let row_sel = clip_selection(sel, c_start, c_end);
            out.push(HighlightedLine {
                line_number: (idx + 1) as i32,
                is_first_wrap: wrap_idx == 0,
                spans: row_spans,
                selection: row_sel,
                guides: Vec::new(),
            });
            meta.push(VisualRowMeta {
                logical_line: idx,
                start_col: c_start,
                end_col: c_end,
            });
        }
    }

    if out.is_empty() {
        out.push(HighlightedLine {
            line_number: 1,
            is_first_wrap: true,
            spans: vec![HighlightSpan { text: String::new(), kind: TokenKind::Plain }],
            selection: LineSelectionSpan::default(),
            guides: Vec::new(),
        });
        meta.push(VisualRowMeta { logical_line: 0, start_col: 0, end_col: 0 });
    }

    apply_rainbow_brackets_and_guides(&mut out);
    (out, meta)
}

fn slice_spans(spans: &[HighlightSpan], c_start: usize, c_end: usize) -> Vec<HighlightSpan> {
    if c_start == 0 && spans.iter().map(|s| s.text.chars().count()).sum::<usize>() <= c_end {
        return spans.to_vec();
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    for sp in spans {
        let len = sp.text.chars().count();
        let sp_end = pos + len;
        if sp_end <= c_start {
            pos = sp_end;
            continue;
        }
        if pos >= c_end {
            break;
        }
        let take_start = c_start.saturating_sub(pos);
        let take_end = (c_end - pos).min(len);
        let sub: String = sp.text.chars().skip(take_start).take(take_end - take_start).collect();
        if !sub.is_empty() {
            out.push(HighlightSpan { text: sub, kind: sp.kind });
        }
        pos = sp_end;
    }
    if out.is_empty() {
        out.push(HighlightSpan { text: String::new(), kind: TokenKind::Plain });
    }
    out
}

fn clip_selection(sel: LineSelectionSpan, c_start: usize, c_end: usize) -> LineSelectionSpan {
    if !sel.has_selection {
        return LineSelectionSpan::default();
    }
    let s0 = sel.start_col.max(0) as usize;
    let s1 = sel.end_col.max(0) as usize;
    let lo = s0.max(c_start);
    let hi = s1.min(c_end);
    if hi > lo {
        LineSelectionSpan {
            has_selection: true,
            start_col: (lo - c_start) as i32,
            end_col: (hi - c_start) as i32,
        }
    } else {
        LineSelectionSpan::default()
    }
}

fn tokenize_python_line(line: &str) -> Vec<HighlightSpan> {
    tokenize_generic(
        line,
        "#",
        &[
            "def", "class", "return", "if", "elif", "else", "for", "while", "in", "not", "and",
            "or", "import", "from", "as", "try", "except", "finally", "with", "yield", "lambda",
            "pass", "break", "continue", "True", "False", "None", "async", "await", "raise",
        ],
        &[
            "print", "len", "range", "int", "str", "float", "list", "dict", "set", "tuple",
            "bool", "open", "input", "type", "enumerate", "zip", "map", "filter", "sum", "min",
            "max", "abs", "round", "sorted", "isinstance", "super", "Exception",
        ],
    )
}

fn tokenize_js_line(line: &str) -> Vec<HighlightSpan> {
    tokenize_generic(
        line,
        "//",
        &[
            "function", "const", "let", "var", "return", "if", "else", "for", "while", "switch",
            "case", "break", "continue", "import", "export", "from", "class", "new", "try",
            "catch", "finally", "async", "await", "true", "false", "null", "undefined",
        ],
        &["console", "Math", "JSON", "Promise", "Array", "Object", "String", "Number"],
    )
}

fn tokenize_c_cpp_line(line: &str) -> Vec<HighlightSpan> {
    tokenize_generic(
        line,
        "//",
        &[
            "int", "char", "float", "double", "void", "bool", "long", "short", "unsigned", "signed",
            "const", "static", "extern", "struct", "enum", "union", "typedef", "return", "if", "else",
            "for", "while", "do", "switch", "case", "break", "continue", "sizeof", "auto", "class",
            "public", "private", "protected", "namespace", "using", "template", "typename", "new",
            "delete", "nullptr", "true", "false", "try", "catch", "throw", "include", "define",
        ],
        &["printf", "scanf", "malloc", "free", "std", "cout", "cin", "endl", "string", "vector", "size_t"],
    )
}

fn tokenize_rust_line(line: &str) -> Vec<HighlightSpan> {
    tokenize_generic(
        line,
        "//",
        &[
            "fn", "let", "mut", "const", "static", "pub", "mod", "use", "struct", "enum", "impl",
            "trait", "for", "while", "loop", "if", "else", "match", "return", "break", "continue",
            "in", "as", "ref", "move", "async", "await", "where", "type", "unsafe", "extern",
            "crate", "self", "Self", "super", "true", "false",
        ],
        &["i32", "i64", "u32", "u64", "usize", "f32", "f64", "bool", "char", "str", "String", "Vec", "Option", "Result", "Some", "None", "Ok", "Err", "println"],
    )
}

fn tokenize_json_line(line: &str) -> Vec<HighlightSpan> {
    let mut spans = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let rest = &line[i..];
        let Some(ch) = rest.chars().next() else { break; };
        if ch == '"' {
            let end = scan_quoted(line, i, '"');
            let kind = if line[end..].trim_start().starts_with(':') {
                TokenKind::Key
            } else {
                TokenKind::String
            };
            push_span(&mut spans, &line[i..end], kind);
            i = end;
        } else if ch.is_ascii_digit()
            || (ch == '-' && rest[1..].starts_with(|c: char| c.is_ascii_digit()))
        {
            let end = scan_number(line, i);
            push_span(&mut spans, &line[i..end], TokenKind::Number);
            i = end;
        } else if rest.starts_with("true") || rest.starts_with("false") || rest.starts_with("null") {
            let kw_len = if rest.starts_with("false") { 5 } else { 4 };
            let next_ok = line[i + kw_len..].chars().next().map(|c| !c.is_alphanumeric()).unwrap_or(true);
            if next_ok {
                push_span(&mut spans, &line[i..i + kw_len], TokenKind::Keyword);
                i += kw_len;
            } else {
                let n = i + ch.len_utf8();
                push_span(&mut spans, &line[i..n], TokenKind::Plain);
                i = n;
            }
        } else if matches!(ch, '{' | '}' | '[' | ']' | ':' | ',') {
            push_span(&mut spans, &line[i..i + 1], TokenKind::Operator);
            i += 1;
        } else {
            let n = i + ch.len_utf8();
            push_span(&mut spans, &line[i..n], TokenKind::Plain);
            i = n;
        }
    }

    if spans.is_empty() {
        spans.push(HighlightSpan { text: String::new(), kind: TokenKind::Plain });
    }
    spans
}

fn tokenize_generic(
    line: &str,
    comment_prefix: &str,
    keywords: &[&str],
    builtins: &[&str],
) -> Vec<HighlightSpan> {
    let mut spans = Vec::new();
    let mut i = 0usize;

    while i < line.len() {
        let rest = &line[i..];
        if rest.starts_with(comment_prefix) {
            push_span(&mut spans, rest, TokenKind::Comment);
            break;
        }
        let Some(ch) = rest.chars().next() else { break; };

        if ch == '"' || ch == '\'' {
            let end = scan_quoted(line, i, ch);
            push_span(&mut spans, &line[i..end], TokenKind::String);
            i = end;
        } else if ch.is_ascii_digit() {
            let end = scan_number(line, i);
            push_span(&mut spans, &line[i..end], TokenKind::Number);
            i = end;
        } else if ch.is_alphabetic() || ch == '_' {
            let end = scan_ident(line, i);
            let word = &line[i..end];
            let kind = if keywords.contains(&word) {
                TokenKind::Keyword
            } else if builtins.contains(&word) {
                TokenKind::Builtin
            } else if line[end..].starts_with('(') {
                TokenKind::Function
            } else {
                TokenKind::Plain
            };
            push_span(&mut spans, word, kind);
            i = end;
        } else if matches!(
            ch,
            '+' | '-' | '*' | '/' | '%' | '=' | '!' | '<' | '>' | ':' | '(' | ')' | '[' | ']' | '{' | '}' | ','
        ) {
            push_span(&mut spans, &line[i..i + 1], TokenKind::Operator);
            i += 1;
        } else {
            let n = i + ch.len_utf8();
            push_span(&mut spans, &line[i..n], TokenKind::Plain);
            i = n;
        }
    }

    if spans.is_empty() {
        spans.push(HighlightSpan { text: String::new(), kind: TokenKind::Plain });
    }
    spans
}

fn scan_quoted(line: &str, start: usize, quote: char) -> usize {
    let i = start + quote.len_utf8();
    let mut escaped = false;
    for (rel, ch) in line[i..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            return i + rel + ch.len_utf8();
        }
    }
    line.len()
}

fn scan_number(line: &str, start: usize) -> usize {
    let mut end = start;
    for (rel, ch) in line[start..].char_indices() {
        if ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || (rel == 0 && ch == '-') {
            end = start + rel + ch.len_utf8();
        } else {
            break;
        }
    }
    end
}

fn scan_ident(line: &str, start: usize) -> usize {
    let mut end = start;
    for (rel, ch) in line[start..].char_indices() {
        if ch.is_alphanumeric() || ch == '_' {
            end = start + rel + ch.len_utf8();
        } else {
            break;
        }
    }
    end
}

fn push_span(spans: &mut Vec<HighlightSpan>, text: &str, kind: TokenKind) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.kind == kind {
            last.text.push_str(text);
            return;
        }
    }
    spans.push(HighlightSpan { text: text.to_string(), kind });
}
