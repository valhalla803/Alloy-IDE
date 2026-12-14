//! Slint UI callback wiring, UI push helpers, inline error marks, hover, format, and lifecycle hooks.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};

use crate::editor_cursor::line_col_to_byte;
use crate::lsp_client;
use crate::lsp_local;
use crate::lsp_protocol::{
    ParsedCompletion, ParsedDiagnostic, extract_word_prefix, should_auto_trigger_completion,
};
use crate::lsp_tools;
use crate::state::AppState;
use crate::terminal;
use crate::ui_sync::{SharedCache, UiSnapshot, apply_cursor_and_highlights, apply_full_ui};
use crate::{LspCompletionItem, LspDiagnosticItem, MainWindow};

type SharedState = Rc<RefCell<AppState>>;
type CursorGuard = Rc<Cell<bool>>;

thread_local! {
    static UI_CACHE_HOOK: RefCell<Option<SharedCache>> = const { RefCell::new(None) };
}

/// Pushes LSP server status, readiness, and 1-tap install badge to the UI thread.
pub fn push_status_to_ui(weak: &Weak<MainWindow>, status: &str, ready: bool, missing: bool, install_label: &str) {
    let (w, s, lbl) = (weak.clone(), status.to_string(), install_label.to_string());
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(win) = w.upgrade() {
            win.set_lsp_status(SharedString::from(s));
            win.set_lsp_ready(ready);
            win.set_lsp_missing(missing);
            win.set_lsp_install_label(SharedString::from(lbl));
        }
    });
}

/// Pushes parsed completion items to the Slint autocomplete strip.
pub fn push_completions_to_ui(weak: &Weak<MainWindow>, items: Vec<ParsedCompletion>) {
    let w = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(win) = w.upgrade() { set_completions_now(&win, items); }
    });
}

/// Pushes hover documentation text to the Slint HoverCard.
pub fn push_hover_to_ui(weak: &Weak<MainWindow>, doc: String) {
    let w = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(win) = w.upgrade() { win.set_lsp_hover_text(SharedString::from(doc)); }
    });
}

fn set_completions_now(win: &MainWindow, items: Vec<ParsedCompletion>) {
    let ui_items: Vec<LspCompletionItem> = items
        .into_iter()
        .map(|c| LspCompletionItem {
            label: SharedString::from(c.label),
            insert_text: SharedString::from(c.insert_text),
            detail: SharedString::from(c.detail),
            kind_badge: SharedString::from(c.kind_badge),
            kind_color_id: c.kind_color_id,
        })
        .collect();
    win.set_lsp_completions(ModelRc::new(VecModel::from(ui_items)));
}

/// Pushes diagnostics list, counts, and live inline editor line severity highlights.
pub fn push_diagnostics_to_ui(weak: &Weak<MainWindow>, diags: Vec<ParsedDiagnostic>) {
    let w = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let mut line_sev: HashMap<i32, i32> = HashMap::new();
        for d in &diags {
            let entry = line_sev.entry(d.line).or_insert(d.severity);
            if d.severity == 1 { *entry = 1; }
        }
        UI_CACHE_HOOK.with(|slot| {
            if let Some(cache) = slot.borrow().as_ref() {
                cache.borrow_mut().apply_diagnostics(line_sev);
            }
        });
        if let Some(win) = w.upgrade() {
            let errors = diags.iter().filter(|d| d.severity == 1).count() as i32;
            let warnings = diags.iter().filter(|d| d.severity == 2).count() as i32;
            let ui_items: Vec<LspDiagnosticItem> = diags
                .into_iter()
                .map(|d| LspDiagnosticItem {
                    line: d.line, col: d.col, severity: d.severity,
                    message: SharedString::from(d.message),
                })
                .collect();
            win.set_lsp_error_count(errors);
            win.set_lsp_warning_count(warnings);
            win.set_lsp_diagnostics(ModelRc::new(VecModel::from(ui_items)));
        }
    });
}

/// Notifies LSP & built-in Python diagnostics when a file is opened, switched, or saved-as.
pub fn notify_open(state: &AppState, weak: &Weak<MainWindow>) {
    if state.is_theme_mode { return; }
    let badge = state.language_badge();
    lsp_client::sync_document_open(&state.termux_env, &state.active_path, badge, &state.code, weak.clone());
    if badge == "PY" {
        lsp_tools::schedule_python_diagnostics(state.termux_env.clone(), state.code.clone(), weak.clone());
    }
}

/// Shows 0ms local completions and schedules debounced LSP + Python AST error checks.
pub fn notify_edit(state: &AppState, weak: &Weak<MainWindow>) {
    if state.is_theme_mode { return; }
    let (line_0, col_0) = state.caret_line_col();
    let (_, prefix) = extract_word_prefix(&state.code, state.cursor.cursor_byte);
    let trigger = should_auto_trigger_completion(&state.code, state.cursor.cursor_byte);
    let badge = state.language_badge();

    if let Some(win) = weak.upgrade() {
        if !prefix.is_empty() {
            let instant = lsp_local::instant_completions(&state.code, state.cursor.cursor_byte, badge, &prefix);
            set_completions_now(&win, instant);
        } else if !trigger {
            set_completions_now(&win, Vec::new());
        }
    }

    let immediate = trigger && prefix.is_empty();
    lsp_client::notify_document_change(
        &state.termux_env, &state.active_path, badge, &state.code,
        line_0, col_0, prefix, trigger, immediate,
    );
    if badge == "PY" {
        lsp_tools::schedule_python_diagnostics(state.termux_env.clone(), state.code.clone(), weak.clone());
    }
}

/// Notifies the LSP client that the active document was saved to disk.
pub fn notify_save(state: &AppState) {
    if state.is_theme_mode { return; }
    lsp_client::notify_document_save(&state.termux_env, &state.active_path, &state.code);
}

/// Wires all LSP callbacks onto `MainWindow` and triggers initial LSP sync.
pub fn wire_lsp_callbacks(
    window: &MainWindow,
    state: &SharedState,
    sup_guard: &CursorGuard,
    cache: &SharedCache,
) {
    UI_CACHE_HOOK.with(|slot| *slot.borrow_mut() = Some(Rc::clone(cache)));
    notify_open(&state.borrow(), &window.as_weak());

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_apply_lsp_completion(move |insert_text| {
        let snap = {
            let mut guard = st.borrow_mut();
            let g = &mut *guard;
            let cursor = g.cursor.cursor_byte.min(g.code.len());
            let (word_start, _) = extract_word_prefix(&g.code, cursor);
            g.undo_stack.push(g.code.clone(), g.cursor.cursor_byte, g.cursor.anchor_byte);
            let mut next = String::with_capacity(g.code.len() + insert_text.len());
            next.push_str(&g.code[..word_start]);
            next.push_str(insert_text.as_str());
            next.push_str(&g.code[cursor..]);
            let next_cursor = word_start + insert_text.len();
            g.code = next;
            g.edit_version = g.edit_version.wrapping_add(1);
            g.cursor.set_collapsed(&g.code, next_cursor);
            g.cursor.select_mode = false;
            g.rust_owned_selection = false;
            g.is_dirty = true;
            let (line_0, col_0) = g.caret_line_col();
            lsp_client::notify_document_change(
                &g.termux_env, &g.active_path, g.language_badge(), &g.code,
                line_0, col_0, String::new(), false, true,
            );
            if g.language_badge() == "PY" {
                lsp_tools::schedule_python_diagnostics(g.termux_env.clone(), g.code.clone(), weak.clone());
            }
            UiSnapshot::from_state(g, true)
        };
        if let Some(win) = weak.upgrade() {
            win.set_lsp_completions(ModelRc::new(VecModel::<LspCompletionItem>::default()));
            apply_full_ui(&win, &snap, true, &sup, &ch);
            win.invoke_schedule_auto_save();
            win.invoke_focus_editor();
        }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_jump_to_diagnostic(move |line_1, col_1| {
        let snap = {
            let mut guard = st.borrow_mut();
            let g = &mut *guard;
            let line_0 = line_1.saturating_sub(1).max(0) as usize;
            let col_0 = col_1.saturating_sub(1).max(0) as usize;
            let byte_pos = line_col_to_byte(&g.code, line_0, col_0);
            g.cursor.set_collapsed(&g.code, byte_pos);
            g.cursor.select_mode = false;
            g.rust_owned_selection = false;
            UiSnapshot::from_state(g, false)
        };
        if let Some(win) = weak.upgrade() {
            win.set_lsp_problems_open(false);
            apply_cursor_and_highlights(&win, &snap, true, &sup, &ch);
            win.invoke_focus_editor();
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_trigger_lsp_completion(move || {
        let g = st.borrow();
        if g.is_theme_mode { return; }
        let (line_0, col_0) = g.caret_line_col();
        let (_, prefix) = extract_word_prefix(&g.code, g.cursor.cursor_byte);
        lsp_client::request_completion(line_0, col_0, prefix);
        if let Some(win) = weak.upgrade() { win.invoke_focus_editor(); }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_request_lsp_hover(move || {
        let g = st.borrow();
        if g.is_theme_mode { return; }
        let (line_0, col_0) = g.caret_line_col();
        if !lsp_client::request_hover(line_0, col_0) {
            if let Some(win) = weak.upgrade() { win.invoke_show_toast("LSP not ready".into()); }
        }
    });

    let weak = window.as_weak();
    window.on_dismiss_lsp_hover(move || {
        if let Some(win) = weak.upgrade() { win.set_lsp_hover_text(SharedString::new()); }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_request_lsp_code_action(move |line_1, col_1, msg| {
        let is_py = {
            let g = st.borrow();
            if g.is_theme_mode { return; }
            g.language_badge() == "PY"
        };
        if is_py {
            match run_python_syntax_fix(&st, &weak) {
                PyFixOutcome::Applied(snap, toast) => {
                    if let Some(win) = weak.upgrade() {
                        apply_full_ui(&win, &snap, true, &sup, &ch);
                        win.invoke_schedule_auto_save();
                        win.invoke_show_toast(SharedString::from(toast));
                    }
                    return;
                }
                PyFixOutcome::Hint(hint) => {
                    if let Some(win) = weak.upgrade() {
                        win.invoke_show_toast(SharedString::from(hint));
                    }
                    return;
                }
                PyFixOutcome::None => {}
            }
        }
        let g = st.borrow();
        let (line_0, col_0) = if line_1 > 0 {
            ((line_1 - 1) as usize, col_1.saturating_sub(1).max(0) as usize)
        } else {
            g.caret_line_col()
        };
        if !lsp_client::request_code_action(line_0, col_0, msg.as_str()) {
            let fallback = if is_py { "No Python syntax fixes needed" } else { "LSP not ready" };
            if let Some(win) = weak.upgrade() { win.invoke_show_toast(fallback.into()); }
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_format_code(move || {
        let g = st.borrow();
        let badge = g.language_badge();
        lsp_tools::format_document_async(g.termux_env.clone(), badge, g.code.clone(), weak.clone());
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_apply_formatted_code(move |formatted| {
        let snap = {
            let mut guard = st.borrow_mut();
            let g = &mut *guard;
            g.undo_stack.push(g.code.clone(), g.cursor.cursor_byte, g.cursor.anchor_byte);
            g.code = formatted.to_string();
            g.edit_version = g.edit_version.wrapping_add(1);
            g.cursor.clamp_to(&g.code);
            g.cursor.select_mode = false;
            g.rust_owned_selection = false;
            g.is_dirty = true;
            let (line_0, col_0) = g.caret_line_col();
            lsp_client::notify_document_change(
                &g.termux_env, &g.active_path, g.language_badge(), &g.code,
                line_0, col_0, String::new(), false, true,
            );
            if g.language_badge() == "PY" {
                lsp_tools::schedule_python_diagnostics(g.termux_env.clone(), g.code.clone(), weak.clone());
            }
            UiSnapshot::from_state(g, true)
        };
        if let Some(win) = weak.upgrade() {
            apply_full_ui(&win, &snap, true, &sup, &ch);
            win.invoke_schedule_auto_save();
            win.invoke_show_toast("Formatted".into());
        }
    });

    let weak = window.as_weak();
    window.on_dismiss_lsp_completions(move || {
        if let Some(win) = weak.upgrade() {
            win.set_lsp_completions(ModelRc::new(VecModel::<LspCompletionItem>::default()));
        }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_restart_lsp(move || {
        let g = st.borrow();
        if g.is_theme_mode { return; }
        lsp_client::restart_server(&g.termux_env, &g.active_path, g.language_badge(), &g.code, weak.clone());
        if let Some(win) = weak.upgrade() { win.invoke_show_toast("Starting LSP...".into()); }
    });

    let (weak, st) = (window.as_weak(), Rc::clone(state));
    window.on_install_lsp_server(move || {
        let g = st.borrow();
        let badge = g.language_badge();
        if lsp_client::is_badge_installed(&g.termux_env, badge) {
            lsp_client::restart_server(&g.termux_env, &g.active_path, badge, &g.code, weak.clone());
            if let Some(win) = weak.upgrade() { win.invoke_show_toast("Starting LSP...".into()); }
            return;
        }
        let state_clone = g.clone();
        drop(g);
        let Some((label, cmd)) = lsp_client::install_command_for_badge(badge) else { return; };
        if let Some(win) = weak.upgrade() {
            win.set_terminal_visible(true);
            win.invoke_show_toast(SharedString::from(format!("Running {label}...")));
            terminal::send_command(state_clone, weak.clone(), cmd.to_string());
        }
    });
}

enum PyFixOutcome {
    Applied(UiSnapshot, String),
    Hint(String),
    None,
}

fn run_python_syntax_fix(st: &SharedState, weak: &Weak<MainWindow>) -> PyFixOutcome {
    let mut guard = st.borrow_mut();
    let g = &mut *guard;
    let res = alloy_pyfix::fix_source(&g.code);
    if res.changed() {
        g.undo_stack.push(g.code.clone(), g.cursor.cursor_byte, g.cursor.anchor_byte);
        let summary = res.summary();
        g.code = res.source;
        g.edit_version = g.edit_version.wrapping_add(1);
        g.cursor.clamp_to(&g.code);
        g.cursor.select_mode = false;
        g.rust_owned_selection = false;
        g.is_dirty = true;
        let (line_0, col_0) = g.caret_line_col();
        lsp_client::notify_document_change(
            &g.termux_env, &g.active_path, g.language_badge(), &g.code,
            line_0, col_0, String::new(), false, true,
        );
        lsp_tools::schedule_python_diagnostics(g.termux_env.clone(), g.code.clone(), weak.clone());
        return PyFixOutcome::Applied(UiSnapshot::from_state(g, true), summary);
    }
    if let Some(hint) = res.suggestions().first() {
        return PyFixOutcome::Hint(format!("Hint (L{}): {}", hint.line, hint.message));
    }
    PyFixOutcome::None
}
