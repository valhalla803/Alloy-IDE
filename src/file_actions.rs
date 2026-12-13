//! Slint callback wiring for the full-storage File Manager and Android All Files Access permission.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::lsp_actions;
use crate::state::AppState;
use crate::ui_sync::{SharedCache, UiSnapshot, apply_full_ui};
use crate::{FileEntryItem, MainWindow, android_storage, file_browser};

type SharedState = Rc<RefCell<AppState>>;
type CursorGuard = Rc<Cell<bool>>;

/// Pushes current directory entries, active path, and Android storage permission status to the UI.
pub fn refresh_file_manager(window: &MainWindow, state: &mut AppState) {
    let has_perm = android_storage::has_all_files_access();
    window.set_has_storage_permission(has_perm);

    let ext_root = android_storage::external_storage_root();
    if has_perm && !state.jumped_to_external_once && state.current_dir == state.workspace_root && ext_root.is_dir() {
        state.current_dir = ext_root;
        state.jumped_to_external_once = true;
    }

    let entries = match file_browser::list_directory(&state.current_dir) {
        Ok(list) => list,
        Err(err) => {
            window.invoke_show_toast(SharedString::from(err));
            Vec::new()
        }
    };

    let ui_items: Vec<FileEntryItem> = entries
        .into_iter()
        .map(|e| FileEntryItem {
            name: SharedString::from(e.name),
            path: SharedString::from(e.path),
            is_dir: e.is_dir,
            subtitle: SharedString::from(e.subtitle),
            badge: SharedString::from(e.badge),
        })
        .collect();

    window.set_file_browser_path(SharedString::from(state.current_dir.to_string_lossy().as_ref()));
    window.set_active_file_path_str(SharedString::from(state.active_path.to_string_lossy().as_ref()));
    window.set_file_entries(ModelRc::new(VecModel::from(ui_items)));
}

fn close_other_modals(win: &MainWindow) {
    win.set_drawer_open(false);
    win.set_terminal_visible(false);
}

fn clear_inline_input(win: &MainWindow) {
    win.set_file_manager_input_mode(SharedString::new());
    win.set_file_manager_initial_name(SharedString::new());
}

/// Wires all File Manager callbacks onto `MainWindow`.
pub fn wire_file_manager_callbacks(
    window: &MainWindow,
    state: &SharedState,
    sup_guard: &CursorGuard,
    cache: &SharedCache,
) {
    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_open_file_manager(move |start_new_file| {
        if let Some(win) = weak.upgrade() {
            close_other_modals(&win);
            let mut g = st.borrow_mut();
            refresh_file_manager(&win, &mut g);
            win.set_file_manager_initial_name(SharedString::new());
            win.set_file_manager_input_mode(if start_new_file { "file".into() } else { "".into() });
            win.set_files_visible(true);
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_request_storage_permission(move || {
        match android_storage::request_all_files_access() {
            Ok(()) => {
                if let Some(win) = weak.upgrade() {
                    let mut g = st.borrow_mut();
                    refresh_file_manager(&win, &mut g);
                }
            }
            Err(err) => {
                if let Some(win) = weak.upgrade() {
                    win.invoke_show_toast(SharedString::from(err));
                }
            }
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_refresh_file_manager(move || {
        if let Some(win) = weak.upgrade() {
            let mut g = st.borrow_mut();
            refresh_file_manager(&win, &mut g);
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_file_manager_go_up(move || {
        if let Some(win) = weak.upgrade() {
            let mut g = st.borrow_mut();
            if let Some(parent) = g.current_dir.parent() {
                let next = parent.to_path_buf();
                if fs::read_dir(&next).is_ok() {
                    g.current_dir = next;
                } else {
                    win.invoke_show_toast("Cannot access parent folder".into());
                }
            }
            refresh_file_manager(&win, &mut g);
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_file_manager_jump(move |key| {
        if let Some(win) = weak.upgrade() {
            let mut g = st.borrow_mut();
            let ext = android_storage::external_storage_root();
            let target = match key.as_str() {
                "storage" => ext,
                "download" => ext.join("Download"),
                "documents" => ext.join("Documents"),
                _ => {
                    g.jumped_to_external_once = true;
                    g.workspace_root.clone()
                }
            };
            if target.is_dir() && fs::read_dir(&target).is_ok() {
                g.current_dir = target;
            } else {
                win.invoke_show_toast(SharedString::from(format!("Cannot open {}", target.display())));
            }
            refresh_file_manager(&win, &mut g);
        }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_file_manager_open(move |path_str, is_dir| {
        let path = PathBuf::from(path_str.as_str());
        let Some(win) = weak.upgrade() else { return; };
        if is_dir {
            if fs::read_dir(&path).is_err() {
                win.invoke_show_toast("Permission denied for this folder".into());
                return;
            }
            let mut g = st.borrow_mut();
            g.current_dir = path;
            refresh_file_manager(&win, &mut g);
            return;
        }
        match file_browser::read_text_file(&path) {
            Ok(content) => {
                let snap = {
                    let mut g = st.borrow_mut();
                    g.open_file(path, content);
                    lsp_actions::notify_open(&g, &weak);
                    UiSnapshot::from_state(&mut g, true)
                };
                clear_inline_input(&win);
                win.set_files_visible(false);
                apply_full_ui(&win, &snap, true, &sup, &ch);
                win.invoke_focus_editor();
            }
            Err(err) => win.invoke_show_toast(SharedString::from(err)),
        }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_file_manager_create_file(move |name| {
        let Some(win) = weak.upgrade() else { return; };
        let dir = st.borrow().current_dir.clone();
        match file_browser::create_file_in(&dir, name.as_str()) {
            Ok(created_path) => {
                let snap = {
                    let mut g = st.borrow_mut();
                    g.open_file(created_path, String::new());
                    lsp_actions::notify_open(&g, &weak);
                    UiSnapshot::from_state(&mut g, true)
                };
                clear_inline_input(&win);
                win.set_files_visible(false);
                apply_full_ui(&win, &snap, true, &sup, &ch);
                win.invoke_show_toast(SharedString::from(format!("Created {}", name.as_str())));
                win.invoke_focus_editor();
            }
            Err(err) => win.invoke_show_toast(SharedString::from(err)),
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_file_manager_create_folder(move |name| {
        let Some(win) = weak.upgrade() else { return; };
        let dir = st.borrow().current_dir.clone();
        match file_browser::create_folder_in(&dir, name.as_str()) {
            Ok(_) => {
                clear_inline_input(&win);
                let mut g = st.borrow_mut();
                refresh_file_manager(&win, &mut g);
                win.invoke_show_toast(SharedString::from(format!("Created folder {}", name.as_str())));
            }
            Err(err) => win.invoke_show_toast(SharedString::from(err)),
        }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_file_manager_rename(move |old_str, new_name| {
        let Some(win) = weak.upgrade() else { return; };
        let old_path = Path::new(old_str.as_str());
        match file_browser::rename_entry(old_path, new_name.as_str()) {
            Ok(new_path) => {
                clear_inline_input(&win);
                let snap = {
                    let mut g = st.borrow_mut();
                    let affected = g.sync_renamed_path(old_path, &new_path);
                    if affected { lsp_actions::notify_open(&g, &weak); }
                    refresh_file_manager(&win, &mut g);
                    affected.then(|| UiSnapshot::from_state(&mut g, true))
                };
                if let Some(s) = snap {
                    apply_full_ui(&win, &s, false, &sup, &ch);
                }
                win.invoke_show_toast("Renamed".into());
            }
            Err(err) => win.invoke_show_toast(SharedString::from(err)),
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_file_manager_delete(move |path_str| {
        let Some(win) = weak.upgrade() else { return; };
        let target = Path::new(path_str.as_str());
        match file_browser::delete_entry(target) {
            Ok(name) => {
                let mut g = st.borrow_mut();
                g.mark_deleted_if_affected(target);
                win.set_is_dirty(g.is_dirty);
                refresh_file_manager(&win, &mut g);
                win.invoke_show_toast(SharedString::from(format!("Deleted {name}")));
            }
            Err(err) => win.invoke_show_toast(SharedString::from(err)),
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_save_now_requested(move || {
        let res = {
            let mut g = st.borrow_mut();
            let r = g.save_now();
            if r.is_ok() { lsp_actions::notify_save(&g); }
            r
        };
        if let Some(win) = weak.upgrade() {
            match res {
                Ok(name) => {
                    win.set_is_dirty(false);
                    win.invoke_show_toast(SharedString::from(format!("Saved {name}")));
                }
                Err(err) => win.invoke_show_toast(SharedString::from(err)),
            }
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_open_save_as(move || {
        if let Some(win) = weak.upgrade() {
            close_other_modals(&win);
            let mut g = st.borrow_mut();
            let cur_name = g.active_file.clone();
            refresh_file_manager(&win, &mut g);
            win.set_file_manager_initial_name(SharedString::from(cur_name));
            win.set_file_manager_input_mode("save-as".into());
            win.set_files_visible(true);
        }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_file_manager_save_as(move |name| {
        let Some(win) = weak.upgrade() else { return; };
        let dir = st.borrow().current_dir.clone();
        let res = {
            let mut g = st.borrow_mut();
            g.save_as(&dir, name.as_str()).map(|saved_name| {
                lsp_actions::notify_open(&g, &weak);
                (saved_name, UiSnapshot::from_state(&mut g, true))
            })
        };
        match res {
            Ok((saved_name, snap)) => {
                clear_inline_input(&win);
                win.set_files_visible(false);
                apply_full_ui(&win, &snap, false, &sup, &ch);
                win.invoke_show_toast(SharedString::from(format!("Saved as {saved_name}")));
            }
            Err(err) => win.invoke_show_toast(SharedString::from(err)),
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_toggle_auto_save(move || {
        let (enabled, dirty) = {
            let mut g = st.borrow_mut();
            let on = g.toggle_auto_save();
            (on, g.is_dirty)
        };
        if let Some(win) = weak.upgrade() {
            win.set_auto_save_enabled(enabled);
            win.set_is_dirty(dirty);
            win.invoke_show_toast(if enabled { "Auto Save: ON".into() } else { "Auto Save: OFF".into() });
        }
    });
}
