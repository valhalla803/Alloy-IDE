//! Cursor-aware smart editing: auto-indent, auto-close pairs, type-over, smart backspace, and symbol insertion.

use crate::editor_cursor::{clamp_char_boundary, prev_char_boundary};

/// Standard 4-space indentation unit used by Python and JSON editing.
pub const INDENT_UNIT: &str = "    ";

/// Result of a smart edit or symbol insertion operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditResult {
    pub text: String,
    pub cursor_byte: usize,
    pub anchor_byte: usize,
    /// True when smart-edit rewrote `next_raw` beyond the raw user input.
    pub transformed: bool,
}

/// Computes the exact char-boundary-aligned edit region between `prev` and `next`,
/// using `hint_cursor` so repeated characters (like typing `)` inside `()`) anchor correctly.
/// Returns `(prefix_end, prev_mid_end, next_mid_end)`.
pub fn diff_edit_at(prev: &str, next: &str, hint_cursor: Option<usize>) -> (usize, usize, usize) {
    let pb = prev.as_bytes();
    let nb = next.as_bytes();

    let mut max_prefix = pb.len().min(nb.len());
    if let Some(hint) = hint_cursor {
        let clamped_hint = clamp_char_boundary(prev, hint);
        if clamped_hint <= max_prefix {
            let tail_len = pb.len() - clamped_hint;
            if tail_len <= nb.len() - clamped_hint
                && pb[clamped_hint..] == nb[nb.len() - tail_len..]
            {
                max_prefix = clamped_hint;
            }
        }
    }

    let mut prefix = 0usize;
    while prefix < max_prefix && pb[prefix] == nb[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!prev.is_char_boundary(prefix) || !next.is_char_boundary(prefix)) {
        prefix -= 1;
    }

    let mut suffix = 0usize;
    let max_suffix = (pb.len() - prefix).min(nb.len() - prefix);
    while suffix < max_suffix && pb[pb.len() - 1 - suffix] == nb[nb.len() - 1 - suffix] {
        suffix += 1;
    }
    while suffix > 0
        && (!prev.is_char_boundary(pb.len() - suffix) || !next.is_char_boundary(nb.len() - suffix))
    {
        suffix -= 1;
    }

    (prefix, pb.len() - suffix, nb.len() - suffix)
}

/// Convenience wrapper for `diff_edit_at` without a cursor hint.
pub fn diff_edit(prev: &str, next: &str) -> (usize, usize, usize) {
    diff_edit_at(prev, next, None)
}

/// Applies cursor-aware auto-indent, auto-close, type-over, and smart backspace.
/// When `skip_smart_assist` is true (e.g. Paste or Cut), only line endings are normalized.
pub fn apply_smart_edit(
    prev: &str,
    next_raw: &str,
    prev_cursor: usize,
    skip_smart_assist: bool,
) -> EditResult {
    let normalized = normalize_line_endings(next_raw);
    let normalized_changed = normalized != next_raw;

    let (edit_start, prev_end, next_end) = diff_edit_at(prev, &normalized, Some(prev_cursor));
    let deleted = &prev[edit_start..prev_end];
    let inserted = &normalized[edit_start..next_end];
    let raw_cursor = next_end;

    if skip_smart_assist {
        return EditResult {
            text: normalized,
            cursor_byte: raw_cursor,
            anchor_byte: raw_cursor,
            transformed: normalized_changed,
        };
    }

    // 1. Smart Backspace: single-character deletion with no insertion.
    if inserted.is_empty() && deleted.chars().count() == 1 {
        if let Some(res) = try_smart_backspace(&normalized, edit_start, deleted) {
            return res;
        }
    }

    // 2. Single-character insertion (or replacement with single char).
    if inserted.chars().count() == 1 {
        if let Some(ch) = inserted.chars().next() {
            // 2a. Auto-indent on newline.
            if ch == '\n' {
                return apply_auto_indent(&normalized, edit_start, next_end, normalized_changed);
            }

            // 2b. Type-over closing delimiter if identical char already sits at cursor.
            if is_closing_delimiter(ch) && deleted.is_empty() {
                if let Some(after_ch) = normalized[next_end..].chars().next() {
                    if after_ch == ch {
                        let mut out = String::with_capacity(prev.len());
                        out.push_str(&normalized[..edit_start]);
                        out.push_str(&normalized[next_end..]);
                        let new_pos = edit_start + ch.len_utf8();
                        return EditResult {
                            text: out,
                            cursor_byte: new_pos,
                            anchor_byte: new_pos,
                            transformed: true,
                        };
                    }
                }
            }

            // 2c. Auto-close opening pairs when next char allows it.
            if let Some(closer) = matching_closer(ch) {
                let next_char = normalized[next_end..].chars().next();
                if should_auto_close(ch, &normalized, edit_start, next_char) {
                    let mut out = String::with_capacity(normalized.len() + closer.len_utf8());
                    out.push_str(&normalized[..next_end]);
                    out.push(closer);
                    out.push_str(&normalized[next_end..]);
                    return EditResult {
                        text: out,
                        cursor_byte: next_end,
                        anchor_byte: next_end,
                        transformed: true,
                    };
                }
            }
        }
    }

    EditResult {
        text: normalized,
        cursor_byte: raw_cursor,
        anchor_byte: raw_cursor,
        transformed: normalized_changed,
    }
}

/// Inserts a toolbar symbol or wraps the active selection at exact UTF-8 byte offsets.
pub fn insert_symbol_at_cursor(
    text: &str,
    cursor_byte: usize,
    anchor_byte: usize,
    symbol: &str,
) -> EditResult {
    let a = clamp_char_boundary(text, anchor_byte);
    let b = clamp_char_boundary(text, cursor_byte);
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    let has_selection = start != end;

    if symbol == "Tab" {
        let mut out = String::with_capacity(text.len() + INDENT_UNIT.len());
        out.push_str(&text[..start]);
        out.push_str(INDENT_UNIT);
        out.push_str(&text[end..]);
        let new_pos = start + INDENT_UNIT.len();
        return EditResult {
            text: out,
            cursor_byte: new_pos,
            anchor_byte: new_pos,
            transformed: true,
        };
    }

    if let Some((open, close)) = split_pair_symbol(symbol) {
        if has_selection {
            let selected = &text[start..end];
            let mut out = String::with_capacity(text.len() + open.len() + close.len());
            out.push_str(&text[..start]);
            out.push_str(open);
            out.push_str(selected);
            out.push_str(close);
            out.push_str(&text[end..]);
            let new_pos = start + open.len() + selected.len() + close.len();
            return EditResult {
                text: out,
                cursor_byte: new_pos,
                anchor_byte: new_pos,
                transformed: true,
            };
        }
        let mut out = String::with_capacity(text.len() + open.len() + close.len());
        out.push_str(&text[..start]);
        out.push_str(open);
        out.push_str(close);
        out.push_str(&text[end..]);
        let inside_pos = start + open.len();
        return EditResult {
            text: out,
            cursor_byte: inside_pos,
            anchor_byte: inside_pos,
            transformed: true,
        };
    }

    let mut out = String::with_capacity(text.len() + symbol.len());
    out.push_str(&text[..start]);
    out.push_str(symbol);
    out.push_str(&text[end..]);
    let new_pos = start + symbol.len();
    EditResult {
        text: out,
        cursor_byte: new_pos,
        anchor_byte: new_pos,
        transformed: true,
    }
}

fn normalize_line_endings(raw: &str) -> String {
    if raw.contains('\r') {
        raw.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        raw.to_string()
    }
}

fn apply_auto_indent(
    text: &str,
    newline_start: usize,
    after_newline: usize,
    already_transformed: bool,
) -> EditResult {
    let prev_line_start = text[..newline_start]
        .rfind('\n')
        .map(|pos| pos + 1)
        .unwrap_or(0);
    let prev_line = &text[prev_line_start..newline_start];

    let leading_ws: String = prev_line
        .chars()
        .take_while(|&c| c == ' ' || c == '\t')
        .collect();
    let trimmed = prev_line.trim_end();
    let extra_indent = matches!(trimmed.chars().last(), Some(':' | '{' | '['));

    let mut indent = leading_ws;
    if extra_indent {
        indent.push_str(INDENT_UNIT);
    }

    if indent.is_empty() {
        return EditResult {
            text: text.to_string(),
            cursor_byte: after_newline,
            anchor_byte: after_newline,
            transformed: already_transformed,
        };
    }

    let mut out = String::with_capacity(text.len() + indent.len());
    out.push_str(&text[..after_newline]);
    out.push_str(&indent);
    out.push_str(&text[after_newline..]);
    let new_pos = after_newline + indent.len();
    EditResult {
        text: out,
        cursor_byte: new_pos,
        anchor_byte: new_pos,
        transformed: true,
    }
}

fn try_smart_backspace(normalized: &str, edit_start: usize, deleted: &str) -> Option<EditResult> {
    let deleted_ch = deleted.chars().next()?;

    // Case A: deleting the opener of an empty auto-closed pair removes its closer too.
    if let Some(expected_closer) = matching_closer(deleted_ch) {
        if let Some(next_ch) = normalized[edit_start..].chars().next() {
            if next_ch == expected_closer {
                let after_closer = edit_start + next_ch.len_utf8();
                let mut out = String::with_capacity(normalized.len());
                out.push_str(&normalized[..edit_start]);
                out.push_str(&normalized[after_closer..]);
                return Some(EditResult {
                    text: out,
                    cursor_byte: edit_start,
                    anchor_byte: edit_start,
                    transformed: true,
                });
            }
        }
    }

    // Case B: backspacing leading indentation spaces dedents to a 4-space boundary.
    if deleted_ch == ' ' {
        let line_start = normalized[..edit_start]
            .rfind('\n')
            .map(|p| p + 1)
            .unwrap_or(0);
        let before_cursor = &normalized[line_start..edit_start];
        if !before_cursor.is_empty() && before_cursor.bytes().all(|b| b == b' ') {
            let rem = before_cursor.len() % 4;
            let extra_remove = if rem == 0 { 0 } else { rem.min(3) };
            if extra_remove > 0 {
                let new_pos = edit_start - extra_remove;
                let mut out = String::with_capacity(normalized.len());
                out.push_str(&normalized[..new_pos]);
                out.push_str(&normalized[edit_start..]);
                return Some(EditResult {
                    text: out,
                    cursor_byte: new_pos,
                    anchor_byte: new_pos,
                    transformed: true,
                });
            }
        }
    }

    None
}

fn matching_closer(ch: char) -> Option<char> {
    match ch {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '"' => Some('"'),
        '\'' => Some('\''),
        _ => None,
    }
}

fn is_closing_delimiter(ch: char) -> bool {
    matches!(ch, ')' | ']' | '}' | '"' | '\'')
}

fn should_auto_close(ch: char, text: &str, edit_start: usize, next_char: Option<char>) -> bool {
    let next_ok = match next_char {
        None => true,
        Some(c) => c.is_whitespace() || matches!(c, ')' | ']' | '}' | ',' | ':'),
    };
    if !next_ok {
        return false;
    }
    if ch == '"' || ch == '\'' {
        if edit_start > 0 {
            let prev_idx = prev_char_boundary(text, edit_start);
            if let Some(prev_ch) = text[prev_idx..edit_start].chars().next() {
                if prev_ch.is_alphanumeric() || prev_ch == '\\' || prev_ch == ch {
                    return false;
                }
            }
        }
    }
    true
}

fn split_pair_symbol(symbol: &str) -> Option<(&'static str, &'static str)> {
    match symbol {
        "()" => Some(("(", ")")),
        "[]" => Some(("[", "]")),
        "{}" => Some(("{", "}")),
        "\"\"" => Some(("\"", "\"")),
        "''" => Some(("'", "'")),
        _ => None,
    }
}
