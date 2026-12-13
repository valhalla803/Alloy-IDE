//! Rainbow bracket pair colorization (10 nesting levels) and vertical colored bracket guides.

use crate::syntax::{HighlightSpan, HighlightedLine, TokenKind};

/// A single vertical colored bracket-pair guide segment rendered on a visual row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BracketGuide {
    pub col: i32,
    pub color_id: i32,
}

#[derive(Debug, Clone, Copy)]
struct OpenBracket {
    ch: char,
    depth: usize,
    line_idx: usize,
    indent_col: usize,
}

/// Applies 10-level rainbow colors to `()`, `{}`, `[]` (ignoring strings/comments)
/// and attaches vertical colored guide lines connecting multi-line bracket pairs.
pub fn apply_rainbow_brackets_and_guides(rows: &mut [HighlightedLine]) {
    let mut stack: Vec<OpenBracket> = Vec::new();
    let mut vertical_guides: Vec<(usize, usize, i32, i32)> = Vec::new();

    for (line_idx, row) in rows.iter_mut().enumerate() {
        let indent_col = compute_leading_indent(&row.spans);
        let mut next_spans: Vec<HighlightSpan> = Vec::with_capacity(row.spans.len() + 4);

        for span in &row.spans {
            if matches!(span.kind, TokenKind::String | TokenKind::Comment)
                || !span.text.bytes().any(|b| matches!(b, b'(' | b')' | b'{' | b'}' | b'[' | b']'))
            {
                next_spans.push(span.clone());
                continue;
            }

            let mut buf = String::new();
            for ch in span.text.chars() {
                if matches!(ch, '(' | '{' | '[') {
                    flush_buf(&mut next_spans, &mut buf, span.kind);
                    let depth = stack.len();
                    let kind = bracket_kind_for_depth(depth);
                    next_spans.push(HighlightSpan { text: ch.to_string(), kind });
                    stack.push(OpenBracket { ch, depth, line_idx, indent_col });
                } else if matches!(ch, ')' | '}' | ']') {
                    flush_buf(&mut next_spans, &mut buf, span.kind);
                    let expected = matching_open(ch);
                    let matched = pop_matching(&mut stack, expected);
                    match matched {
                        Some(open) => {
                            let kind = bracket_kind_for_depth(open.depth);
                            next_spans.push(HighlightSpan { text: ch.to_string(), kind });
                            if line_idx > open.line_idx + 1 {
                                let guide_col = open.indent_col.min(indent_col) as i32;
                                let color_id = (open.depth % 10) as i32;
                                vertical_guides.push((open.line_idx + 1, line_idx - 1, guide_col, color_id));
                            }
                        }
                        None => {
                            next_spans.push(HighlightSpan {
                                text: ch.to_string(),
                                kind: TokenKind::BracketError,
                            });
                        }
                    }
                } else {
                    buf.push(ch);
                }
            }
            flush_buf(&mut next_spans, &mut buf, span.kind);
        }

        row.spans = next_spans;
    }

    // Attach vertical guide lines to every intermediate row between opener and closer.
    let total_rows = rows.len();
    for (start_line, end_line, col, color_id) in vertical_guides {
        let hi = end_line.min(total_rows.saturating_sub(1));
        for row in rows.iter_mut().take(hi + 1).skip(start_line) {
            if row.guides.len() < 10 && !row.guides.iter().any(|g| g.col == col) {
                row.guides.push(BracketGuide { col, color_id });
            }
        }
    }
}

fn flush_buf(out: &mut Vec<HighlightSpan>, buf: &mut String, kind: TokenKind) {
    if !buf.is_empty() {
        out.push(HighlightSpan {
            text: std::mem::take(buf),
            kind,
        });
    }
}

fn matching_open(close: char) -> char {
    match close {
        ')' => '(',
        '}' => '{',
        ']' => '[',
        _ => '\0',
    }
}

fn pop_matching(stack: &mut Vec<OpenBracket>, expected: char) -> Option<OpenBracket> {
    if stack.last().map(|b| b.ch == expected).unwrap_or(false) {
        return stack.pop();
    }
    let pos = stack.iter().rposition(|b| b.ch == expected)?;
    let found = stack[pos];
    stack.truncate(pos);
    Some(found)
}

fn compute_leading_indent(spans: &[HighlightSpan]) -> usize {
    let mut cols = 0usize;
    for sp in spans {
        for ch in sp.text.chars() {
            match ch {
                ' ' => cols += 1,
                '\t' => cols += 4,
                _ => return cols,
            }
        }
    }
    cols
}

fn bracket_kind_for_depth(depth: usize) -> TokenKind {
    match depth % 10 {
        0 => TokenKind::Bracket0,
        1 => TokenKind::Bracket1,
        2 => TokenKind::Bracket2,
        3 => TokenKind::Bracket3,
        4 => TokenKind::Bracket4,
        5 => TokenKind::Bracket5,
        6 => TokenKind::Bracket6,
        7 => TokenKind::Bracket7,
        8 => TokenKind::Bracket8,
        _ => TokenKind::Bracket9,
    }
}
