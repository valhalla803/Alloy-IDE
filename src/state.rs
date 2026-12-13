//! Central editor state, multi-tab terminal reference, file management, theme.json mode, and undo/redo.

use std::fs;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::android_storage;
use crate::editor_assist::{apply_smart_edit, insert_symbol_at_cursor};
use crate::editor_cursor::{
    CursorState, Direction, LineSelectionSpan, UndoSnapshot, UndoStack, byte_to_line_col,
    compute_selection_spans, line_col_to_byte, move_cursor,
};
use crate::editor_tabs::{EditorTab, EditorTabManager};
use crate::find_replace::FindState;
use crate::syntax::VisualRowMeta;
use crate::terminal_buffer::TerminalManager;
use crate::termux_env::TermuxEnv;

pub const DEFAULT_FILE_NAME: &str = "main.py";

/// Acquires a `Mutex` guard even if a previous holder panicked (never panics on poison).
pub fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// Authoritative Rust-side app and editor state shared across UI callbacks and `terminal.rs`.
#[derive(Debug, Clone)]
pub struct AppState {
    pub workspace_root: PathBuf,
    pub termux_env: TermuxEnv,
    pub terminal: Arc<Mutex<TerminalManager>>,
    pub editor_tabs: EditorTabManager,
    pub theme_path: PathBuf,
    pub active_file: String,
    pub active_path: PathBuf,
    pub current_dir: PathBuf,
    pub jumped_to_external_once: bool,
    pub code: String,
    pub is_dirty: bool,
    pub auto_save_enabled: bool,
    pub bg_run_enabled: bool,
    pub is_theme_mode: bool,
    pub cursor: CursorState,
    pub rust_owned_selection: bool,
    pub undo_stack: UndoStack,
    pub edit_version: u64,
    pub suppress_smart_assist: bool,
    pub visual_map: Vec<VisualRowMeta>,
    pub find: FindState,
    saved_before_theme: Option<SavedEditorBuffer>,
}

#[derive(Debug, Clone)]
struct SavedEditorBuffer {
    file_name: String,
    file_path: PathBuf,
    code: String,
    cursor: CursorState,
    undo_stack: UndoStack,
    is_dirty: bool,
}

impl AppState {
    /// Initializes editor and multi-tab terminal state; defaults workspace to Termux `$HOME`.
    pub fn new(workspace_root: PathBuf, theme_path: PathBuf, termux_env: TermuxEnv) -> Self {
        let _ = fs::create_dir_all(&workspace_root);
        let initial_path = workspace_root.join(DEFAULT_FILE_NAME);
        let initial_code = fs::read_to_string(&initial_path).unwrap_or_else(|_| {
            "def greet(name):\n    print(f\"Hello from Alloy Termux, {name}!\")\n\ngreet(\"Ahmed\")\n"
                .to_string()
        });

        let has_ext = android_storage::has_all_files_access();
        let ext_root = android_storage::external_storage_root();
        let (start_dir, jumped) = if has_ext && ext_root.is_dir() {
            (ext_root, true)
        } else {
            (workspace_root.clone(), false)
        };

        let auto_save_enabled = fs::read_to_string(workspace_root.join(".alloy_autosave"))
            .map(|v| v.trim() != "0")
            .unwrap_or(true);
        let bg_run_enabled = fs::read_to_string(workspace_root.join(".alloy_bgrun"))
            .map(|v| v.trim() == "1").unwrap_or(false);
        let mut cursor = CursorState::default();
        cursor.set_collapsed(&initial_code, initial_code.len());
        let editor_tabs = EditorTabManager::new(EditorTab {
            id: 1, file_name: DEFAULT_FILE_NAME.to_string(), file_path: initial_path.clone(),
            code: initial_code.clone(), is_dirty: false, cursor: cursor.clone(), undo_stack: UndoStack::default(),
        });

        Self {
            workspace_root, termux_env, theme_path,
            terminal: Arc::new(Mutex::new(TerminalManager::new())),
            editor_tabs,
            active_file: DEFAULT_FILE_NAME.to_string(), active_path: initial_path,
            current_dir: start_dir, jumped_to_external_once: jumped, code: initial_code,
            is_dirty: false, auto_save_enabled, bg_run_enabled, is_theme_mode: false, cursor,
            rust_owned_selection: false, undo_stack: UndoStack::default(),
            edit_version: 0, suppress_smart_assist: false, visual_map: Vec::new(),
            find: FindState::default(),
            saved_before_theme: None,
        }
    }

    pub fn language_badge(&self) -> &'static str {
        if self.is_theme_mode { return "JSON"; }
        language_badge_for_name(&self.active_file)
    }

    pub fn active_file_path(&self) -> PathBuf {
        if self.is_theme_mode { self.theme_path.clone() } else { self.active_path.clone() }
    }

    pub fn active_working_dir(&self) -> PathBuf {
        self.active_path
            .parent()
            .filter(|p| p.is_dir())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.workspace_root.clone())
    }

    pub fn sync_active_tab(&mut self) {
        if !self.is_theme_mode {
            self.editor_tabs.sync_active(
                &self.active_file, &self.active_path, &self.code,
                self.is_dirty, &self.cursor, &self.undo_stack,
            );
        }
    }

    fn load_editor_tab(&mut self, tab: EditorTab) {
        self.is_theme_mode = false; self.saved_before_theme = None;
        self.active_file = tab.file_name;
        if let Some(p) = tab.file_path.parent().filter(|p| p.is_dir()) { self.current_dir = p.to_path_buf(); }
        self.active_path = tab.file_path; self.code = tab.code; self.is_dirty = tab.is_dirty;
        self.cursor = tab.cursor; self.cursor.select_mode = false;
        self.rust_owned_selection = false; self.undo_stack = tab.undo_stack;
    }

    pub fn open_file(&mut self, path: PathBuf, content: String) {
        if !self.is_theme_mode {
            let _ = self.auto_save_workspace();
            self.sync_active_tab();
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or(DEFAULT_FILE_NAME).to_string();
        let mut cursor = CursorState::default();
        cursor.set_collapsed(&content, 0);
        let tab = self.editor_tabs.open_or_activate(name, path, content, cursor);
        self.load_editor_tab(tab);
    }

    pub fn select_editor_tab(&mut self, id: i32) -> bool {
        if !self.is_theme_mode {
            let _ = self.auto_save_workspace();
            self.sync_active_tab();
        }
        let Some(tab) = self.editor_tabs.select_tab(id) else { return false; };
        self.load_editor_tab(tab);
        true
    }

    pub fn close_editor_tab(&mut self, id: i32) -> bool {
        if !self.is_theme_mode { self.sync_active_tab(); }
        let Some((closed, next)) = self.editor_tabs.close_tab(id) else { return false; };
        if closed.is_dirty && self.auto_save_enabled {
            let _ = write_file_safely(&closed.file_path, &closed.code);
        }
        self.load_editor_tab(next);
        true
    }

    pub fn sync_renamed_path(&mut self, old_path: &Path, new_path: &Path) -> bool {
        if let Some(name) = new_path.file_name().and_then(|n| n.to_str()) {
            self.editor_tabs.notify_renamed(&old_path.to_path_buf(), &new_path.to_path_buf(), name);
        }
        if self.active_path == old_path {
            self.active_path = new_path.to_path_buf();
            if let Some(name) = new_path.file_name().and_then(|n| n.to_str()) {
                self.active_file = name.to_string();
            }
            return true;
        }
        if let Ok(rel) = self.active_path.strip_prefix(old_path) {
            self.active_path = new_path.join(rel);
            return true;
        }
        false
    }

    pub fn mark_deleted_if_affected(&mut self, deleted_path: &Path) {
        if self.active_path == deleted_path || self.active_path.starts_with(deleted_path) {
            self.is_dirty = true;
        }
    }

    pub fn logical_line_count(&self) -> i32 {
        (self.code.bytes().filter(|&b| b == b'\n').count() + 1) as i32
    }

    pub fn auto_save_workspace(&mut self) -> Result<(), String> {
        if !self.auto_save_enabled || self.is_theme_mode || !self.is_dirty { return Ok(()); }
        write_file_safely(&self.active_path, &self.code)?;
        self.is_dirty = false;
        Ok(())
    }

    pub fn save_now(&mut self) -> Result<String, String> {
        if self.is_theme_mode { return Err("Use top-bar Save for theme.json".to_string()); }
        write_file_safely(&self.active_path, &self.code)?;
        self.is_dirty = false;
        Ok(self.active_file.clone())
    }

    pub fn save_as(&mut self, dir: &Path, raw_name: &str) -> Result<String, String> {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() || trimmed == "." || trimmed == ".."
            || trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\0')
        {
            return Err("Enter a valid filename".to_string());
        }
        let target = dir.join(trimmed);
        write_file_safely(&target, &self.code)?;
        self.is_theme_mode = false;
        self.saved_before_theme = None;
        self.active_path = target;
        self.active_file = trimmed.to_string();
        self.current_dir = dir.to_path_buf();
        self.is_dirty = false;
        self.sync_active_tab();
        Ok(self.active_file.clone())
    }

    pub fn toggle_auto_save(&mut self) -> bool {
        self.auto_save_enabled = !self.auto_save_enabled;
        let _ = fs::write(
            self.workspace_root.join(".alloy_autosave"),
            if self.auto_save_enabled { "1" } else { "0" },
        );
        if self.auto_save_enabled && self.is_dirty { let _ = self.auto_save_workspace(); }
        self.auto_save_enabled
    }

    pub fn handle_user_edit(&mut self, next_raw: &str) -> bool {
        let skip_smart = self.suppress_smart_assist;
        self.suppress_smart_assist = false;
        let (prev_code, prev_cursor, prev_anchor) = (self.code.clone(), self.cursor.cursor_byte, self.cursor.anchor_byte);
        let result = apply_smart_edit(&prev_code, next_raw, prev_cursor, skip_smart);
        if result.text == prev_code && !result.transformed { return false; }

        self.undo_stack.push(prev_code, prev_cursor, prev_anchor);
        self.code = result.text;
        self.edit_version = self.edit_version.wrapping_add(1);
        self.cursor.set_offsets(&self.code, result.anchor_byte, result.cursor_byte);
        self.cursor.select_mode = false;
        self.rust_owned_selection = false;
        self.is_dirty = true;
        result.transformed
    }

    pub fn handle_insert_symbol(&mut self, symbol: &str) {
        self.undo_stack.push(self.code.clone(), self.cursor.cursor_byte, self.cursor.anchor_byte);
        let result = insert_symbol_at_cursor(&self.code, self.cursor.cursor_byte, self.cursor.anchor_byte, symbol);
        self.code = result.text;
        self.edit_version = self.edit_version.wrapping_add(1);
        self.cursor.set_offsets(&self.code, result.anchor_byte, result.cursor_byte);
        self.cursor.select_mode = false;
        self.rust_owned_selection = false;
        self.is_dirty = true;
    }

    pub fn handle_arrow_move(&mut self, dir: Direction) {
        move_cursor(&self.code, &mut self.cursor, dir);
        self.rust_owned_selection = self.cursor.has_selection();
    }

    pub fn sync_cursor_from_point(&mut self, x_px: f32, y_px: f32, char_width: f32, line_height: f32, has_selection: bool) {
        let safe_lh = if line_height > 1.0 { line_height } else { 20.0 };
        let safe_cw = if char_width > 1.0 { char_width } else { 7.8 };
        let v_row = (y_px.max(0.0) / safe_lh).floor() as usize;
        let col_in_row = (x_px.max(0.0) / safe_cw).round() as usize;

        let byte_pos = if let Some(meta) = self.visual_map.get(v_row).or_else(|| self.visual_map.last()) {
            let max_in_row = meta.end_col.saturating_sub(meta.start_col);
            line_col_to_byte(&self.code, meta.logical_line, meta.start_col + col_in_row.min(max_in_row))
        } else {
            line_col_to_byte(&self.code, v_row, col_in_row)
        };

        self.cursor.cursor_byte = byte_pos;
        if !has_selection && !self.cursor.select_mode { self.cursor.anchor_byte = byte_pos; }
        self.cursor.sticky_col = None;
        self.rust_owned_selection = false;
    }

    pub fn select_all(&mut self) {
        self.cursor.set_offsets(&self.code, 0, self.code.len());
        self.rust_owned_selection = true;
    }

    pub fn clear_selection(&mut self) {
        let pos = self.cursor.cursor_byte;
        self.cursor.set_collapsed(&self.code, pos);
        self.cursor.select_mode = false;
        self.rust_owned_selection = false;
    }

    pub fn handle_undo(&mut self) -> bool {
        let cur = UndoSnapshot { text: self.code.clone(), cursor_byte: self.cursor.cursor_byte, anchor_byte: self.cursor.anchor_byte };
        let Some(prev) = self.undo_stack.undo(cur) else { return false; };
        self.apply_history_snapshot(prev);
        true
    }

    pub fn handle_redo(&mut self) -> bool {
        let cur = UndoSnapshot { text: self.code.clone(), cursor_byte: self.cursor.cursor_byte, anchor_byte: self.cursor.anchor_byte };
        let Some(next) = self.undo_stack.redo(cur) else { return false; };
        self.apply_history_snapshot(next);
        true
    }

    fn apply_history_snapshot(&mut self, snap: UndoSnapshot) {
        self.code = snap.text;
        self.edit_version = self.edit_version.wrapping_add(1);
        self.cursor.set_offsets(&self.code, snap.anchor_byte, snap.cursor_byte);
        self.cursor.select_mode = false;
        self.rust_owned_selection = false;
        self.is_dirty = true;
    }

    pub fn enter_theme_mode(&mut self, theme_json: String) {
        let _ = self.auto_save_workspace();
        if !self.is_theme_mode {
            self.saved_before_theme = Some(SavedEditorBuffer {
                file_name: self.active_file.clone(),
                file_path: self.active_path.clone(),
                code: self.code.clone(),
                cursor: self.cursor.clone(),
                undo_stack: mem::take(&mut self.undo_stack),
                is_dirty: self.is_dirty,
            });
        }
        self.is_theme_mode = true;
        self.active_file = "theme.json".to_string();
        self.code = theme_json;
        self.cursor.set_collapsed(&self.code, 0);
        self.cursor.select_mode = false;
        self.rust_owned_selection = false;
        self.undo_stack.clear();
        self.is_dirty = false;
    }

    pub fn exit_theme_mode(&mut self) {
        self.is_theme_mode = false;
        if let Some(saved) = self.saved_before_theme.take() {
            self.active_file = saved.file_name;
            self.active_path = saved.file_path;
            self.code = saved.code;
            self.cursor = saved.cursor;
            self.cursor.clamp_to(&self.code);
            self.undo_stack = saved.undo_stack;
            self.is_dirty = saved.is_dirty;
        } else {
            self.undo_stack.clear();
        }
        self.rust_owned_selection = false;
    }

    pub fn caret_line_col(&self) -> (usize, usize) { byte_to_line_col(&self.code, self.cursor.cursor_byte) }

    pub fn selection_spans(&self) -> Vec<LineSelectionSpan> {
        compute_selection_spans(&self.code, self.cursor.anchor_byte, self.cursor.cursor_byte)
    }
}

pub fn language_badge_for_name(file_name: &str) -> &'static str {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".json") { "JSON" }
    else if lower.ends_with(".c") || lower.ends_with(".h") { "C" }
    else if lower.ends_with(".cpp") || lower.ends_with(".cc") || lower.ends_with(".cxx") || lower.ends_with(".hpp") { "CPP" }
    else if lower.ends_with(".rs") { "RS" }
    else if lower.ends_with(".js") || lower.ends_with(".mjs") { "JS" }
    else if lower.ends_with(".sh") { "SH" }
    else if lower.ends_with(".py") { "PY" }
    else { "TXT" }
}

fn write_file_safely(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create directory: {e}"))?;
    }
    fs::write(path, content).map_err(|e| format!("Failed to save {}: {e}", path.display()))
}
