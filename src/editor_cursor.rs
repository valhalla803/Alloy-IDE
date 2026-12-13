//! Cursor navigation, UTF-8 byte-offset math, selection spans, and bounded undo/redo.

/// Maximum number of undo snapshots retained per editing session.
pub const MAX_UNDO_SNAPSHOTS: usize = 100;

/// Cardinal cursor movement direction from the accessory bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    /// Parses a UI direction string (`"left"`, `"right"`, `"up"`, `"down"`).
    pub fn from_str_name(name: &str) -> Option<Self> {
        match name {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            _ => None,
        }
    }
}

/// Authoritative UTF-8 byte-offset cursor and selection state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CursorState {
    /// Active caret (focus/head) UTF-8 byte offset.
    pub cursor_byte: usize,
    /// Selection anchor UTF-8 byte offset. Equals `cursor_byte` when no selection exists.
    pub anchor_byte: usize,
    /// Preserved horizontal character column during consecutive vertical moves.
    pub sticky_col: Option<usize>,
    /// True when the `Sel` toggle is active on the bottom accessory bar.
    pub select_mode: bool,
}

impl CursorState {
    /// Clamps both offsets to valid UTF-8 char boundaries within `text`.
    pub fn clamp_to(&mut self, text: &str) {
        self.cursor_byte = clamp_char_boundary(text, self.cursor_byte);
        self.anchor_byte = clamp_char_boundary(text, self.anchor_byte);
    }

    /// Returns true if a non-empty selection range is active.
    pub fn has_selection(&self) -> bool {
        self.cursor_byte != self.anchor_byte
    }

    /// Returns ordered `(start_byte, end_byte)` selection bounds clamped to `text`.
    pub fn selection_bounds(&self, text: &str) -> (usize, usize) {
        let a = clamp_char_boundary(text, self.anchor_byte);
        let b = clamp_char_boundary(text, self.cursor_byte);
        if a <= b { (a, b) } else { (b, a) }
    }

    /// Places a collapsed caret at `byte_offset` and clears sticky column.
    pub fn set_collapsed(&mut self, text: &str, byte_offset: usize) {
        let clamped = clamp_char_boundary(text, byte_offset);
        self.cursor_byte = clamped;
        self.anchor_byte = clamped;
        self.sticky_col = None;
    }

    /// Sets explicit `(anchor, focus)` offsets clamped to `text`.
    pub fn set_offsets(&mut self, text: &str, anchor: usize, focus: usize) {
        self.anchor_byte = clamp_char_boundary(text, anchor);
        self.cursor_byte = clamp_char_boundary(text, focus);
        self.sticky_col = None;
    }
}

/// Snapshot stored in the bounded undo/redo stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoSnapshot {
    pub text: String,
    pub cursor_byte: usize,
    pub anchor_byte: usize,
}

/// Bounded undo/redo history preserving both text and cursor/selection offsets.
#[derive(Debug, Clone, Default)]
pub struct UndoStack {
    undo: Vec<UndoSnapshot>,
    redo: Vec<UndoSnapshot>,
}

impl UndoStack {
    /// Pushes a pre-edit snapshot onto the undo stack and clears redo history.
    pub fn push(&mut self, text: String, cursor_byte: usize, anchor_byte: usize) {
        if let Some(last) = self.undo.last() {
            if last.text == text && last.cursor_byte == cursor_byte && last.anchor_byte == anchor_byte {
                return;
            }
        }
        if self.undo.len() >= MAX_UNDO_SNAPSHOTS {
            self.undo.remove(0);
        }
        self.undo.push(UndoSnapshot { text, cursor_byte, anchor_byte });
        self.redo.clear();
    }

    /// Pops the previous snapshot and pushes the current state onto the redo stack.
    pub fn undo(&mut self, current: UndoSnapshot) -> Option<UndoSnapshot> {
        let prev = self.undo.pop()?;
        if self.redo.len() >= MAX_UNDO_SNAPSHOTS {
            self.redo.remove(0);
        }
        self.redo.push(current);
        Some(prev)
    }

    /// Pops the next redo snapshot and pushes the current state back onto undo.
    pub fn redo(&mut self, current: UndoSnapshot) -> Option<UndoSnapshot> {
        let next = self.redo.pop()?;
        if self.undo.len() >= MAX_UNDO_SNAPSHOTS {
            self.undo.remove(0);
        }
        self.undo.push(current);
        Some(next)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

/// Per-line selection highlight span in 0-based character columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LineSelectionSpan {
    pub has_selection: bool,
    pub start_col: i32,
    pub end_col: i32,
}

/// Snaps `byte_idx` down to the nearest valid UTF-8 character boundary within `text`.
pub fn clamp_char_boundary(text: &str, byte_idx: usize) -> usize {
    let mut idx = byte_idx.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Returns the UTF-8 byte offset of the previous Unicode scalar before `byte_idx`.
pub fn prev_char_boundary(text: &str, byte_idx: usize) -> usize {
    let idx = clamp_char_boundary(text, byte_idx);
    if idx == 0 {
        return 0;
    }
    text[..idx]
        .char_indices()
        .next_back()
        .map(|(pos, _)| pos)
        .unwrap_or(0)
}

/// Returns the UTF-8 byte offset immediately after the Unicode scalar at `byte_idx`.
pub fn next_char_boundary(text: &str, byte_idx: usize) -> usize {
    let idx = clamp_char_boundary(text, byte_idx);
    if idx >= text.len() {
        return text.len();
    }
    match text[idx..].chars().next() {
        Some(ch) => idx + ch.len_utf8(),
        None => text.len(),
    }
}

/// Converts a UTF-8 byte offset into `(line_idx, char_col)` (both 0-based).
pub fn byte_to_line_col(text: &str, byte_idx: usize) -> (usize, usize) {
    let clamped = clamp_char_boundary(text, byte_idx);
    let prefix = &text[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count();
    let line_start = prefix.rfind('\n').map(|p| p + 1).unwrap_or(0);
    let col = text[line_start..clamped].chars().count();
    (line, col)
}

/// Converts a 0-based `(target_line, target_col)` into a UTF-8 byte offset.
pub fn line_col_to_byte(text: &str, target_line: usize, target_col: usize) -> usize {
    let mut cur_line = 0usize;
    let mut line_start = 0usize;

    for (idx, b) in text.bytes().enumerate() {
        if cur_line == target_line {
            break;
        }
        if b == b'\n' {
            cur_line += 1;
            line_start = idx + 1;
        }
    }

    if cur_line < target_line {
        return text.len();
    }

    let rest = &text[line_start..];
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let line_str = &rest[..line_end];

    let mut col = 0usize;
    for (rel_byte, _) in line_str.char_indices() {
        if col == target_col {
            return line_start + rel_byte;
        }
        col += 1;
    }
    line_start + line_end
}

/// Maps a logical pixel `(x_px, y_px)` point inside `TextInput` to a UTF-8 byte offset.
pub fn point_to_byte_offset(
    text: &str,
    x_px: f32,
    y_px: f32,
    char_width: f32,
    line_height: f32,
) -> usize {
    let safe_lh = if line_height.is_finite() && line_height > 1.0 { line_height } else { 22.0 };
    let safe_cw = if char_width.is_finite() && char_width > 1.0 { char_width } else { 8.4 };
    let line = if !y_px.is_finite() || y_px <= 0.0 {
        0usize
    } else {
        (y_px / safe_lh).floor().max(0.0) as usize
    };
    let col = if !x_px.is_finite() || x_px <= 0.0 {
        0usize
    } else {
        (x_px / safe_cw).round().max(0.0) as usize
    };
    line_col_to_byte(text, line, col)
}

/// Moves the cursor or extends selection in `dir`, honoring sticky columns and `select_mode`.
pub fn move_cursor(text: &str, state: &mut CursorState, dir: Direction) {
    state.clamp_to(text);
    let has_sel = state.has_selection();
    let (sel_start, sel_end) = state.selection_bounds(text);
    let line_count = text.bytes().filter(|&b| b == b'\n').count() + 1;

    if !state.select_mode {
        match dir {
            Direction::Left => {
                let target = if has_sel {
                    sel_start
                } else {
                    prev_char_boundary(text, state.cursor_byte)
                };
                state.set_collapsed(text, target);
            }
            Direction::Right => {
                let target = if has_sel {
                    sel_end
                } else {
                    next_char_boundary(text, state.cursor_byte)
                };
                state.set_collapsed(text, target);
            }
            Direction::Up => {
                let base = if has_sel { sel_start } else { state.cursor_byte };
                let (line, col) = byte_to_line_col(text, base);
                let target_col = state.sticky_col.unwrap_or(col);
                let target = if line > 0 {
                    line_col_to_byte(text, line - 1, target_col)
                } else {
                    0
                };
                state.cursor_byte = target;
                state.anchor_byte = target;
                state.sticky_col = Some(target_col);
            }
            Direction::Down => {
                let base = if has_sel { sel_end } else { state.cursor_byte };
                let (line, col) = byte_to_line_col(text, base);
                let target_col = state.sticky_col.unwrap_or(col);
                let target = if line + 1 < line_count {
                    line_col_to_byte(text, line + 1, target_col)
                } else {
                    text.len()
                };
                state.cursor_byte = target;
                state.anchor_byte = target;
                state.sticky_col = Some(target_col);
            }
        }
        return;
    }

    // Selection-extension mode: anchor stays fixed; only cursor_byte (focus) moves.
    match dir {
        Direction::Left => {
            state.cursor_byte = prev_char_boundary(text, state.cursor_byte);
            state.sticky_col = None;
        }
        Direction::Right => {
            state.cursor_byte = next_char_boundary(text, state.cursor_byte);
            state.sticky_col = None;
        }
        Direction::Up => {
            let (line, col) = byte_to_line_col(text, state.cursor_byte);
            let target_col = state.sticky_col.unwrap_or(col);
            state.cursor_byte = if line > 0 {
                line_col_to_byte(text, line - 1, target_col)
            } else {
                0
            };
            state.sticky_col = Some(target_col);
        }
        Direction::Down => {
            let (line, col) = byte_to_line_col(text, state.cursor_byte);
            let target_col = state.sticky_col.unwrap_or(col);
            state.cursor_byte = if line + 1 < line_count {
                line_col_to_byte(text, line + 1, target_col)
            } else {
                text.len()
            };
            state.sticky_col = Some(target_col);
        }
    }
}

/// Computes per-line selection highlight spans for underlay rendering behind syntax text.
pub fn compute_selection_spans(
    text: &str,
    anchor_byte: usize,
    cursor_byte: usize,
) -> Vec<LineSelectionSpan> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut spans = vec![LineSelectionSpan::default(); lines.len().max(1)];
    let a = clamp_char_boundary(text, anchor_byte);
    let b = clamp_char_boundary(text, cursor_byte);
    if a == b {
        return spans;
    }

    let (start_b, end_b) = if a < b { (a, b) } else { (b, a) };
    let (start_line, start_col) = byte_to_line_col(text, start_b);
    let (end_line, end_col) = byte_to_line_col(text, end_b);

    for (line_idx, line_text) in lines.iter().enumerate() {
        if line_idx < start_line || line_idx > end_line {
            continue;
        }
        let line_len_chars = line_text.chars().count();
        let col_from = if line_idx == start_line { start_col } else { 0 };
        let col_to = if line_idx == end_line {
            end_col
        } else {
            line_len_chars + 1
        };
        let visual_to = if col_to > col_from {
            col_to
        } else if line_idx < end_line {
            col_from + 1
        } else {
            col_to
        };
        if visual_to > col_from {
            spans[line_idx] = LineSelectionSpan {
                has_selection: true,
                start_col: col_from as i32,
                end_col: visual_to as i32,
            };
        }
    }

    spans
}
