//! Multi-tab editor buffer manager preserving per-file code, dirty state, cursor, and undo history.

use std::path::PathBuf;

use slint::SharedString;

use crate::EditorTabItem;
use crate::editor_cursor::{CursorState, UndoStack};

/// Single open file tab in the code editor.
#[derive(Debug, Clone)]
pub struct EditorTab {
    pub id: i32,
    pub file_name: String,
    pub file_path: PathBuf,
    pub code: String,
    pub is_dirty: bool,
    pub cursor: CursorState,
    pub undo_stack: UndoStack,
}

/// Manages open editor file tabs with instant switching and safe closing.
#[derive(Debug, Clone)]
pub struct EditorTabManager {
    pub tabs: Vec<EditorTab>,
    pub active_tab_id: i32,
    next_id: i32,
}

impl EditorTabManager {
    pub fn new(initial: EditorTab) -> Self {
        let id = initial.id;
        Self {
            tabs: vec![initial],
            active_tab_id: id,
            next_id: id + 1,
        }
    }

    pub fn active_mut(&mut self) -> Option<&mut EditorTab> {
        self.tabs.iter_mut().find(|t| t.id == self.active_tab_id)
    }

    pub fn find_by_path(&self, path: &PathBuf) -> Option<i32> {
        self.tabs.iter().find(|t| &t.file_path == path).map(|t| t.id)
    }

    /// Saves the live editor fields back into the active tab slot.
    pub fn sync_active(
        &mut self,
        file_name: &str,
        file_path: &PathBuf,
        code: &str,
        is_dirty: bool,
        cursor: &CursorState,
        undo_stack: &UndoStack,
    ) {
        if let Some(tab) = self.active_mut() {
            tab.file_name = file_name.to_string();
            tab.file_path = file_path.clone();
            tab.code = code.to_string();
            tab.is_dirty = is_dirty;
            tab.cursor = cursor.clone();
            tab.undo_stack = undo_stack.clone();
        }
    }

    /// Opens `path` in an existing tab or appends a new tab, returning the activated tab clone.
    pub fn open_or_activate(
        &mut self,
        file_name: String,
        file_path: PathBuf,
        code: String,
        cursor: CursorState,
    ) -> EditorTab {
        if let Some(existing_id) = self.find_by_path(&file_path) {
            self.active_tab_id = existing_id;
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == existing_id) {
                if !tab.is_dirty {
                    tab.code = code;
                    tab.cursor = cursor;
                }
                return tab.clone();
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        let tab = EditorTab {
            id,
            file_name,
            file_path,
            code,
            is_dirty: false,
            cursor,
            undo_stack: UndoStack::default(),
        };
        self.tabs.push(tab.clone());
        self.active_tab_id = id;
        tab
    }

    /// Switches active tab by ID and returns a clone of the newly active tab.
    pub fn select_tab(&mut self, id: i32) -> Option<EditorTab> {
        let found = self.tabs.iter().find(|t| t.id == id)?.clone();
        self.active_tab_id = id;
        Some(found)
    }

    /// Closes a tab if more than one tab is open; returns `(closed_tab, new_active_tab)`.
    pub fn close_tab(&mut self, id: i32) -> Option<(EditorTab, EditorTab)> {
        if self.tabs.len() <= 1 {
            return None;
        }
        let idx = self.tabs.iter().position(|t| t.id == id)?;
        let closed = self.tabs.remove(idx);
        if self.active_tab_id == id {
            let next_idx = idx.min(self.tabs.len() - 1);
            self.active_tab_id = self.tabs[next_idx].id;
        }
        let active = self.tabs.iter().find(|t| t.id == self.active_tab_id)?.clone();
        Some((closed, active))
    }

    /// Updates path/name if an open tab was renamed in FileManager.
    pub fn notify_renamed(&mut self, old_path: &PathBuf, new_path: &PathBuf, new_name: &str) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| &t.file_path == old_path) {
            tab.file_path = new_path.clone();
            tab.file_name = new_name.to_string();
        }
    }

    pub fn ui_items(&self, active_override_dirty: Option<bool>) -> Vec<EditorTabItem> {
        self.tabs
            .iter()
            .map(|t| {
                let active = t.id == self.active_tab_id;
                let dirty = if active {
                    active_override_dirty.unwrap_or(t.is_dirty)
                } else {
                    t.is_dirty
                };
                EditorTabItem {
                    id: t.id,
                    title: SharedString::from(t.file_name.as_str()),
                    dirty,
                    active,
                }
            })
            .collect()
    }
}
