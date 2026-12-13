//! Incremental Slint VecModel diffing and detached UI snapshots for zero-lag editing.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use slint::{Model, ModelRc, SharedString, VecModel};

use crate::state::AppState;
use crate::syntax::{HighlightedLine, highlight_document_wrapped};
use crate::{BracketGuideItem, EditorLine, EditorTabItem, MainWindow, SyntaxSpan};

pub type SharedCache = Rc<RefCell<UiModelCache>>;

/// Persistent Slint VecModel cache so edits only touch changed rows and cursor moves do zero rebuilds.
pub struct UiModelCache {
    pub model: Rc<VecModel<EditorLine>>,
    prev_rows: Vec<HighlightedLine>,
    diag_by_line: HashMap<i32, i32>,
    pub had_selection: bool,
}

impl UiModelCache {
    pub fn new() -> Self {
        Self {
            model: Rc::new(VecModel::default()),
            prev_rows: Vec::new(),
            diag_by_line: HashMap::new(),
            had_selection: false,
        }
    }

    pub fn sync_rows(&mut self, next_rows: Vec<HighlightedLine>) {
        let common = self.prev_rows.len().min(next_rows.len());
        for i in 0..common {
            if self.prev_rows[i] != next_rows[i] {
                let sev = self.diag_by_line.get(&next_rows[i].line_number).copied().unwrap_or(0);
                self.model.set_row_data(i, to_slint_row(&next_rows[i], sev));
            }
        }
        if next_rows.len() > self.prev_rows.len() {
            for row in &next_rows[self.prev_rows.len()..] {
                let sev = self.diag_by_line.get(&row.line_number).copied().unwrap_or(0);
                self.model.push(to_slint_row(row, sev));
            }
        } else if next_rows.len() < self.prev_rows.len() {
            while self.model.row_count() > next_rows.len() {
                self.model.remove(self.model.row_count() - 1);
            }
        }
        self.prev_rows = next_rows;
    }

    /// Updates inline diagnostic severity marks on affected rows without re-tokenizing syntax.
    pub fn apply_diagnostics(&mut self, next_map: HashMap<i32, i32>) {
        if self.diag_by_line == next_map {
            return;
        }
        for i in 0..self.prev_rows.len() {
            let ln = self.prev_rows[i].line_number;
            let old_sev = self.diag_by_line.get(&ln).copied().unwrap_or(0);
            let new_sev = next_map.get(&ln).copied().unwrap_or(0);
            if old_sev != new_sev {
                self.model.set_row_data(i, to_slint_row(&self.prev_rows[i], new_sev));
            }
        }
        self.diag_by_line = next_map;
    }
}

fn to_slint_row(row: &HighlightedLine, diag_severity: i32) -> EditorLine {
    let ui_spans: Vec<SyntaxSpan> = row
        .spans
        .iter()
        .filter(|sp| !sp.text.is_empty())
        .map(|sp| SyntaxSpan {
            text: SharedString::from(sp.text.as_str()),
            kind: sp.kind as i32,
        })
        .collect();
    let spans = if ui_spans.is_empty() {
        ModelRc::default()
    } else {
        ModelRc::new(VecModel::from(ui_spans))
    };
    let guides = if row.guides.is_empty() {
        ModelRc::default()
    } else {
        let items: Vec<BracketGuideItem> = row.guides.iter().map(|g| BracketGuideItem { col: g.col, color_id: g.color_id }).collect();
        ModelRc::new(VecModel::from(items))
    };
    EditorLine {
        line_number: row.line_number,
        is_first_wrap: row.is_first_wrap,
        spans,
        has_sel: row.selection.has_selection,
        sel_start_col: row.selection.start_col,
        sel_end_col: row.selection.end_col,
        diag_severity,
        guides,
    }
}

/// Detached UI snapshot so `RefCell<AppState>` is never borrowed while Slint callbacks can re-enter.
pub struct UiSnapshot {
    pub file_name: String,
    pub lang_badge: &'static str,
    pub is_dirty: bool,
    pub is_theme_mode: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub code: String,
    pub logical_line_count: i32,
    pub visual_line_count: i32,
    pub active_line: i32,
    pub caret_line: i32,
    pub caret_col: i32,
    pub has_selection: bool,
    pub select_mode: bool,
    pub anchor_byte: i32,
    pub cursor_byte: i32,
    pub rows: Option<Vec<HighlightedLine>>,
    pub editor_tabs: Vec<EditorTabItem>,
}

impl UiSnapshot {
    pub fn from_state(s: &mut AppState, include_rows: bool) -> Self {
        let (line_idx, col_idx) = s.caret_line_col();
        let rows = if include_rows {
            let sel_spans = s.selection_spans();
            let (wrapped, meta) =
                highlight_document_wrapped(&s.code, s.language_badge(), &sel_spans, usize::MAX);
            s.visual_map = meta;
            Some(wrapped)
        } else {
            None
        };
        let visual_count = rows
            .as_ref()
            .map(|r| r.len())
            .unwrap_or_else(|| s.visual_map.len())
            .max(1) as i32;

        Self {
            file_name: s.active_file.clone(),
            lang_badge: s.language_badge(),
            is_dirty: s.is_dirty,
            is_theme_mode: s.is_theme_mode,
            can_undo: s.undo_stack.can_undo(),
            can_redo: s.undo_stack.can_redo(),
            code: s.code.clone(),
            logical_line_count: s.logical_line_count(),
            visual_line_count: visual_count,
            active_line: (line_idx + 1) as i32,
            caret_line: line_idx as i32,
            caret_col: col_idx as i32,
            has_selection: s.cursor.has_selection(),
            select_mode: s.cursor.select_mode,
            anchor_byte: s.cursor.anchor_byte as i32,
            cursor_byte: s.cursor.cursor_byte as i32,
            rows,
            editor_tabs: s.editor_tabs.ui_items(if s.is_theme_mode { None } else { Some(s.is_dirty) }),
        }
    }
}

pub fn apply_full_ui(
    window: &MainWindow,
    snap: &UiSnapshot,
    push_code: bool,
    sup: &Cell<bool>,
    cache: &SharedCache,
) {
    window.set_file_name(SharedString::from(snap.file_name.as_str()));
    window.set_lang_badge(SharedString::from(snap.lang_badge));
    window.set_is_dirty(snap.is_dirty);
    window.set_is_theme_mode(snap.is_theme_mode);
    window.set_can_undo(snap.can_undo);
    window.set_can_redo(snap.can_redo);
    window.set_editor_tabs(ModelRc::new(VecModel::from(snap.editor_tabs.clone())));
    if push_code {
        sup.set(true);
        window.set_code(SharedString::from(snap.code.as_str()));
        sup.set(false);
    }
    apply_cursor_and_highlights(window, snap, push_code, sup, cache);
}

pub fn apply_cursor_and_highlights(
    window: &MainWindow,
    snap: &UiSnapshot,
    push_offsets: bool,
    sup: &Cell<bool>,
    cache: &SharedCache,
) {
    window.set_active_line(snap.active_line);
    window.set_caret_line(snap.caret_line);
    window.set_caret_col(snap.caret_col);
    window.set_has_selection(snap.has_selection);
    window.set_select_mode(snap.select_mode);
    window.set_line_count(snap.logical_line_count);
    window.set_visual_line_count(snap.visual_line_count);

    if let Some(rows) = &snap.rows {
        let mut c = cache.borrow_mut();
        c.sync_rows(rows.clone());
        c.had_selection = snap.has_selection;
    } else {
        cache.borrow_mut().had_selection = snap.has_selection;
    }

    if push_offsets {
        sup.set(true);
        window.invoke_apply_selection_offsets(snap.anchor_byte, snap.cursor_byte);
        sup.set(false);
    }
}
