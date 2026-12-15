//! Alloy IDE entry point and Slint UI callback wiring (Rust Edition 2024 + Slint 1.19.1).

pub mod android_bg;
pub mod android_storage;
pub mod brackets;
pub mod editor_assist;
pub mod editor_cursor;
pub mod editor_tabs;
pub mod file_actions;
pub mod file_browser;
pub mod find_actions;
pub mod find_replace;
pub mod lsp_actions;
pub mod lsp_client;
pub mod lsp_local;
pub mod lsp_protocol;
pub mod lsp_tools;
pub mod state;
pub mod syntax;
pub mod terminal;
pub mod terminal_buffer;
pub mod terminal_pty;
pub mod termux_env;
pub mod theme_config;
pub mod ui_sync;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, SharedString};

use crate::editor_cursor::Direction;
use crate::state::AppState;
use crate::termux_env::TermuxEnv;
use crate::ui_sync::{
    SharedCache, UiModelCache, UiSnapshot, apply_cursor_and_highlights, apply_full_ui,
};

slint::include_modules!();

pub(crate) type SharedState = Rc<RefCell<AppState>>;
type CursorGuard = Rc<Cell<bool>>;

/// Android activity entry point for `backend-android-activity-06` and `cargo-apk2`.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub fn android_main(app: slint::android::AndroidApp) {
    android_storage::init_android_storage(&app);
    let base_dir = app.internal_data_path().unwrap_or_else(|| PathBuf::from("."));
    let termux_env = TermuxEnv::from_base_dir(&base_dir);
    let _ = termux_env.stage_assets_from_apk(&app);
    let workspace_root = termux_env.home_dir.clone();
    let theme_path = theme_config::theme_file_path(&workspace_root);
    if slint::android::init(app).is_err() {
        return;
    }
    let _ = run_ui(workspace_root, theme_path, termux_env);
}

/// UI entry helper shared between Android and host builds.
pub fn run_ui(
    workspace_root: PathBuf,
    theme_path: PathBuf,
    termux_env: TermuxEnv,
) -> Result<(), slint::PlatformError> {
    let window = MainWindow::new()?;
    let loaded_theme = theme_config::load_or_create_theme(&workspace_root);
    theme_config::apply_theme_to_window(&window, &loaded_theme);

    let state = Rc::new(RefCell::new(AppState::new(workspace_root, theme_path, termux_env)));
    let suppress_cursor = Rc::new(Cell::new(false));
    let cache: SharedCache = Rc::new(RefCell::new(UiModelCache::new()));

    window.set_editor_lines(ModelRc::from(cache.borrow().model.clone()));
    window.set_auto_save_enabled(state.borrow().auto_save_enabled);
    window.set_bg_run_enabled(state.borrow().bg_run_enabled);

    let initial_snap = { let mut g = state.borrow_mut(); UiSnapshot::from_state(&mut g, true) };
    apply_full_ui(&window, &initial_snap, true, &suppress_cursor, &cache);

    wire_editor_callbacks(&window, &state, &suppress_cursor, &cache);
    wire_navigation_and_clipboard(&window, &state, &suppress_cursor, &cache);
    wire_terminal_and_theme_callbacks(&window, &state, &suppress_cursor, &cache);
    file_actions::wire_file_manager_callbacks(&window, &state, &suppress_cursor, &cache);
    lsp_actions::wire_lsp_callbacks(&window, &state, &suppress_cursor, &cache);
    find_actions::wire_find_callbacks(&window, &state, &suppress_cursor, &cache);

    // Extract Termux (first boot only) and start Tab 1 in the background.
    terminal::start_setup_and_shell(state.borrow().clone(), window.as_weak());
    window.run()
}

fn wire_editor_callbacks(
    window: &MainWindow,
    state: &SharedState,
    sup_guard: &CursorGuard,
    cache: &SharedCache,
) {
    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_code_edited(move |new_text| {
        if sup.get() { return; }
        let (snap, transformed) = {
            let mut g = st.borrow_mut();
            if g.code == new_text.as_str() { return; }
            let t = g.handle_user_edit(new_text.as_str());
            lsp_actions::notify_edit(&g, &weak);
            (UiSnapshot::from_state(&mut g, true), t)
        };
        if let Some(win) = weak.upgrade() {
            apply_full_ui(&win, &snap, transformed, &sup, &ch);
            win.invoke_schedule_auto_save();
        }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_cursor_moved(move |x_px, y_px, char_w, line_h, has_sel| {
        if sup.get() { return; }
        let need_rows = has_sel || ch.borrow().had_selection;
        let snap = {
            let mut g = st.borrow_mut();
            g.sync_cursor_from_point(x_px, y_px, char_w, line_h, has_sel);
            if g.cursor.select_mode { g.cursor.select_mode = false; }
            UiSnapshot::from_state(&mut g, need_rows)
        };
        if let Some(win) = weak.upgrade() {
            apply_cursor_and_highlights(&win, &snap, false, &sup, &ch);
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_auto_save_requested(move || {
        let dirty = {
            let mut g = st.borrow_mut();
            if g.auto_save_workspace().is_ok() { lsp_actions::notify_save(&g); }
            g.is_dirty
        };
        if let Some(win) = weak.upgrade() { win.set_is_dirty(dirty); }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_insert_symbol(move |symbol| {
        let snap = {
            let mut g = st.borrow_mut();
            g.handle_insert_symbol(symbol.as_str());
            lsp_actions::notify_edit(&g, &weak);
            UiSnapshot::from_state(&mut g, true)
        };
        if let Some(win) = weak.upgrade() {
            apply_full_ui(&win, &snap, true, &sup, &ch);
            win.invoke_schedule_auto_save();
            win.invoke_focus_editor();
        }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_undo_requested(move || {
        let snap = {
            let mut g = st.borrow_mut();
            g.handle_undo().then(|| {
                lsp_actions::notify_edit(&g, &weak);
                UiSnapshot::from_state(&mut g, true)
            })
        };
        if let (Some(snap), Some(win)) = (snap, weak.upgrade()) {
            apply_full_ui(&win, &snap, true, &sup, &ch);
            win.invoke_schedule_auto_save();
            win.invoke_focus_editor();
        }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_redo_requested(move || {
        let snap = {
            let mut g = st.borrow_mut();
            g.handle_redo().then(|| {
                lsp_actions::notify_edit(&g, &weak);
                UiSnapshot::from_state(&mut g, true)
            })
        };
        if let (Some(snap), Some(win)) = (snap, weak.upgrade()) {
            apply_full_ui(&win, &snap, true, &sup, &ch);
            win.invoke_schedule_auto_save();
            win.invoke_focus_editor();
        }
    });
}

fn wire_navigation_and_clipboard(
    window: &MainWindow,
    state: &SharedState,
    sup_guard: &CursorGuard,
    cache: &SharedCache,
) {
    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_arrow_move(move |dir_name| {
        let Some(dir) = Direction::from_str_name(dir_name.as_str()) else { return; };
        let snap = {
            let mut g = st.borrow_mut();
            let had_sel = g.cursor.has_selection() || g.cursor.select_mode;
            g.handle_arrow_move(dir);
            let need_rows = had_sel || g.cursor.has_selection();
            UiSnapshot::from_state(&mut g, need_rows)
        };
        if let Some(win) = weak.upgrade() {
            apply_cursor_and_highlights(&win, &snap, true, &sup, &ch);
            win.invoke_focus_editor();
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_toggle_select_mode(move || {
        let sel = { let mut g = st.borrow_mut(); g.cursor.select_mode = !g.cursor.select_mode; g.cursor.select_mode };
        if let Some(win) = weak.upgrade() { win.set_select_mode(sel); win.invoke_focus_editor(); }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_select_all_requested(move || {
        let snap = { let mut g = st.borrow_mut(); g.select_all(); UiSnapshot::from_state(&mut g, true) };
        if let Some(win) = weak.upgrade() { apply_cursor_and_highlights(&win, &snap, true, &sup, &ch); win.invoke_focus_editor(); }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_clear_selection_requested(move || {
        let snap = { let mut g = st.borrow_mut(); g.clear_selection(); UiSnapshot::from_state(&mut g, true) };
        if let Some(win) = weak.upgrade() {
            sup.set(true); win.invoke_trigger_clear_selection(); sup.set(false);
            apply_cursor_and_highlights(&win, &snap, true, &sup, &ch);
            win.invoke_focus_editor();
        }
    });

    let (weak, st, sup) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard));
    window.on_clipboard_action(move |action| {
        let act = action.as_str();
        let (anchor, focus, rust_sel, version_before) = {
            let mut g = st.borrow_mut();
            g.cursor.select_mode = false;
            if act == "cut" || act == "paste" { g.suppress_smart_assist = true; }
            (g.cursor.anchor_byte as i32, g.cursor.cursor_byte as i32, g.rust_owned_selection, g.edit_version)
        };
        if let Some(win) = weak.upgrade() {
            win.set_select_mode(false);
            if rust_sel {
                sup.set(true); win.invoke_apply_selection_offsets(anchor, focus); sup.set(false);
            }
            match act {
                "copy" => { win.invoke_trigger_copy(); win.invoke_show_toast("Copied".into()); }
                "cut" => { win.invoke_trigger_cut(); st.borrow_mut().suppress_smart_assist = false; win.invoke_show_toast("Cut".into()); }
                "paste" => {
                    win.invoke_trigger_paste();
                    let changed = { let mut g = st.borrow_mut(); g.suppress_smart_assist = false; g.edit_version != version_before };
                    win.invoke_show_toast(if changed { "Pasted".into() } else { "Clipboard empty".into() });
                }
                _ => {}
            }
            win.invoke_focus_editor();
        }
    });
}

fn wire_terminal_and_theme_callbacks(
    window: &MainWindow,
    state: &SharedState,
    sup_guard: &CursorGuard,
    cache: &SharedCache,
) {
    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_toggle_bg_run(move || {
        let (enabled, any_busy, active_file) = {
            let mut g = st.borrow_mut();
            g.bg_run_enabled = !g.bg_run_enabled;
            let _ = std::fs::write(g.workspace_root.join(".alloy_bgrun"), if g.bg_run_enabled { "1" } else { "0" });
            let busy = g.terminal.lock().map(|m| m.tabs.iter().any(|t| t.busy)).unwrap_or(false);
            (g.bg_run_enabled, busy, g.active_file.clone())
        };
        let toast = if enabled {
            if any_busy {
                let _ = android_bg::start_background_service(&format!("Running {active_file} in background"));
            }
            android_bg::request_notification_permission()
        } else {
            android_bg::stop_background_service();
            "Background Run: OFF".to_string()
        };
        if let Some(win) = weak.upgrade() {
            win.set_bg_run_enabled(enabled);
            win.invoke_show_toast(SharedString::from(toast));
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_run_code(move || {
        let (is_dirty, state_clone) = {
            let mut g = st.borrow_mut();
            if !g.is_theme_mode { let _ = g.save_now(); lsp_actions::notify_save(&g); }
            (g.is_dirty, g.clone())
        };
        if let Some(win) = weak.upgrade() {
            win.set_is_dirty(is_dirty);
            win.set_terminal_visible(true);
            terminal::run_active_file(state_clone, win.as_weak());
        }
    });

    let (w, s) = (window.as_weak(), Rc::clone(state));
    window.on_send_terminal_command(move |cmd| { terminal::send_command(s.borrow().clone(), w.clone(), cmd.to_string()); });
    let s = Rc::clone(state); window.on_send_terminal_raw_key(move |k| { terminal::send_raw_key(&s.borrow(), k.as_str()); });
    let (w, s) = (window.as_weak(), Rc::clone(state)); window.on_resize_terminal(move |r, c| { terminal::resize_terminal(&s.borrow(), &w, r, c); });
    let (w, s) = (window.as_weak(), Rc::clone(state));
    window.on_send_terminal_ctrl_c(move || { terminal::send_ctrl_c(&s.borrow(), &w); });
    let (w, s) = (window.as_weak(), Rc::clone(state));
    window.on_restart_terminal(move || { terminal::restart_active_tab(s.borrow().clone(), w.clone()); });
    let (w, s) = (window.as_weak(), Rc::clone(state));
    window.on_clear_terminal(move || { terminal::clear_active_tab(&s.borrow(), &w); });
    let (w, s) = (window.as_weak(), Rc::clone(state));
    window.on_new_terminal_tab(move || { terminal::create_new_tab(s.borrow().clone(), w.clone()); });
    let (w, s) = (window.as_weak(), Rc::clone(state));
    window.on_select_terminal_tab(move |id| { terminal::select_tab(&s.borrow(), &w, id); });
    let (w, s) = (window.as_weak(), Rc::clone(state));
    window.on_close_terminal_tab(move |id| { terminal::close_tab(s.borrow().clone(), w.clone(), id); });

    let (w, s, sg, c) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_select_editor_tab(move |id| {
        let snap = {
            let mut g = s.borrow_mut();
            if !g.select_editor_tab(id) { return; }
            lsp_actions::notify_open(&g, &w);
            UiSnapshot::from_state(&mut g, true)
        };
        if let Some(win) = w.upgrade() { apply_full_ui(&win, &snap, true, &sg, &c); }
    });
    let (w, s, sg, c) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_close_editor_tab(move |id| {
        let snap = {
            let mut g = s.borrow_mut();
            if !g.close_editor_tab(id) { return; }
            lsp_actions::notify_open(&g, &w);
            UiSnapshot::from_state(&mut g, true)
        };
        if let Some(win) = w.upgrade() { apply_full_ui(&win, &snap, true, &sg, &c); }
    });
    let wn = window.as_weak();
    window.on_new_editor_tab(move || { if let Some(win) = wn.upgrade() { win.invoke_open_file_manager(true); } });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_open_theme_editor(move || {
        let snap = {
            let mut g = st.borrow_mut();
            let json = theme_config::load_theme_json(&g.theme_path);
            g.enter_theme_mode(json);
            UiSnapshot::from_state(&mut g, true)
        };
        if let Some(win) = weak.upgrade() {
            win.set_drawer_open(false); win.set_files_visible(false); win.set_terminal_visible(false);
            apply_full_ui(&win, &snap, true, &sup, &ch);
            win.invoke_focus_editor();
        }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_cancel_theme_edit(move || {
        let snap = { let mut g = st.borrow_mut(); g.exit_theme_mode(); UiSnapshot::from_state(&mut g, true) };
        if let Some(win) = weak.upgrade() {
            apply_full_ui(&win, &snap, true, &sup, &ch);
            win.invoke_show_toast("Theme edit cancelled".into());
        }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_save_theme_edit(move || {
        let res = {
            let mut g = st.borrow_mut();
            theme_config::save_theme(&g.theme_path, &g.code).map(|theme| {
                g.exit_theme_mode();
                (theme, UiSnapshot::from_state(&mut g, true))
            })
        };
        if let Some(win) = weak.upgrade() {
            match res {
                Ok((theme, snap)) => {
                    theme_config::apply_theme_to_window(&win, &theme);
                    apply_full_ui(&win, &snap, true, &sup, &ch);
                    win.invoke_show_toast("Theme saved".into());
                }
                Err(err) => win.invoke_show_toast(SharedString::from(err)),
            }
        }
    });
}
