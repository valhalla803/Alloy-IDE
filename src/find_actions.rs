//! Wires FindBar Slint UI callbacks to `FindState`, editor selection, undo stack, and auto-save.

use std::cell::Cell;
use std::rc::Rc;

use slint::{ComponentHandle, SharedString};

use crate::MainWindow;
use crate::SharedState;
use crate::find_replace::FindMatch;
use crate::ui_sync::{SharedCache, UiSnapshot, apply_cursor_and_highlights, apply_full_ui};

type CursorGuard = Rc<Cell<bool>>;

/// Connects all Find & Replace UI callbacks to `AppState` and `MainWindow`.
pub fn wire_find_callbacks(
    window: &MainWindow,
    state: &SharedState,
    sup_guard: &CursorGuard,
    cache: &SharedCache,
) {
    wire_query_and_case(window, state, sup_guard, cache);
    wire_navigation(window, state, sup_guard, cache);
    wire_replace_and_close(window, state, sup_guard, cache);
}

fn wire_query_and_case(
    window: &MainWindow,
    state: &SharedState,
    sup_guard: &CursorGuard,
    cache: &SharedCache,
) {
    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_find_query_changed(move |q| {
        let (snap, label, has_match) = {
            let mut guard = st.borrow_mut();
            let g = &mut *guard;
            g.find.is_open = true;
            g.find.query = q.to_string();
            let pos = g.cursor.cursor_byte;
            let code = g.code.clone();
            g.find.refresh(&code, pos);
            let cur = g.find.current();
            let matched = apply_match_selection(g, cur);
            (UiSnapshot::from_state(g, true), g.find.counter_label(), matched)
        };
        if let Some(win) = weak.upgrade() {
            win.set_find_match_label(SharedString::from(label.as_str()));
            apply_cursor_and_highlights(&win, &snap, has_match, &sup, &ch);
        }
    });

    let st = Rc::clone(state);
    window.on_find_replace_changed(move |r| {
        st.borrow_mut().find.replace_text = r.to_string();
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_find_toggle_case(move || {
        let (snap, label, case_on, has_match) = {
            let mut guard = st.borrow_mut();
            let g = &mut *guard;
            g.find.case_sensitive = !g.find.case_sensitive;
            let pos = g.cursor.cursor_byte;
            let code = g.code.clone();
            g.find.refresh(&code, pos);
            let cur = g.find.current();
            let matched = apply_match_selection(g, cur);
            (
                UiSnapshot::from_state(g, true),
                g.find.counter_label(),
                g.find.case_sensitive,
                matched,
            )
        };
        if let Some(win) = weak.upgrade() {
            win.set_find_case_sensitive(case_on);
            win.set_find_match_label(SharedString::from(label.as_str()));
            apply_cursor_and_highlights(&win, &snap, has_match, &sup, &ch);
        }
    });
}

fn wire_navigation(
    window: &MainWindow,
    state: &SharedState,
    sup_guard: &CursorGuard,
    cache: &SharedCache,
) {
    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_find_next(move || {
        step_match(&weak, &st, &sup, &ch, true);
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_find_prev(move || {
        step_match(&weak, &st, &sup, &ch, false);
    });
}

fn step_match(
    weak: &slint::Weak<MainWindow>,
    st: &SharedState,
    sup: &CursorGuard,
    ch: &SharedCache,
    forward: bool,
) {
    let (snap, label, has_match) = {
        let mut guard = st.borrow_mut();
        let g = &mut *guard;
        if g.find.matches.is_empty() && !g.find.query.is_empty() {
            let code = g.code.clone();
            let pos = g.cursor.cursor_byte;
            g.find.refresh(&code, pos);
        }
        let m = if forward { g.find.next_match() } else { g.find.prev_match() };
        let matched = apply_match_selection(g, m);
        (UiSnapshot::from_state(g, true), g.find.counter_label(), matched)
    };
    if let Some(win) = weak.upgrade() {
        win.set_find_match_label(SharedString::from(label.as_str()));
        apply_cursor_and_highlights(&win, &snap, has_match, sup, ch);
    }
}

fn wire_replace_and_close(
    window: &MainWindow,
    state: &SharedState,
    sup_guard: &CursorGuard,
    cache: &SharedCache,
) {
    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_find_replace_one(move || {
        let res = {
            let mut guard = st.borrow_mut();
            let g = &mut *guard;
            let code = g.code.clone();
            if g.find.matches.is_empty() && !g.find.query.is_empty() {
                let pos = g.cursor.cursor_byte;
                g.find.refresh(&code, pos);
            }
            if let Some((next_code, next_cursor)) = g.find.replace_current(&code) {
                let (prev_code, prev_cur, prev_anc) =
                    (g.code.clone(), g.cursor.cursor_byte, g.cursor.anchor_byte);
                g.undo_stack.push(prev_code, prev_cur, prev_anc);
                g.code = next_code;
                g.is_dirty = true;
                g.edit_version = g.edit_version.wrapping_add(1);
                let cur = g.find.current();
                if !apply_match_selection(g, cur) {
                    let code_ref = g.code.clone();
                    g.cursor.set_collapsed(&code_ref, next_cursor);
                    g.rust_owned_selection = false;
                }
                Some((UiSnapshot::from_state(g, true), g.find.counter_label()))
            } else {
                None
            }
        };
        if let Some(win) = weak.upgrade() {
            if let Some((snap, label)) = res {
                win.set_find_match_label(SharedString::from(label.as_str()));
                apply_full_ui(&win, &snap, true, &sup, &ch);
                win.invoke_schedule_auto_save();
            } else {
                win.invoke_show_toast(SharedString::from("No match to replace"));
            }
        }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_find_replace_all(move || {
        let res = {
            let mut guard = st.borrow_mut();
            let g = &mut *guard;
            let code = g.code.clone();
            let (next_code, count) = g.find.replace_all(&code);
            if count > 0 {
                let (prev_code, prev_cur, prev_anc) =
                    (g.code.clone(), g.cursor.cursor_byte, g.cursor.anchor_byte);
                g.undo_stack.push(prev_code, prev_cur, prev_anc);
                g.code = next_code;
                g.is_dirty = true;
                g.edit_version = g.edit_version.wrapping_add(1);
                let code_ref = g.code.clone();
                let pos = g.cursor.cursor_byte.min(code_ref.len());
                g.cursor.set_collapsed(&code_ref, pos);
                g.rust_owned_selection = false;
                Some((UiSnapshot::from_state(g, true), g.find.counter_label(), count))
            } else {
                None
            }
        };
        if let Some(win) = weak.upgrade() {
            if let Some((snap, label, count)) = res {
                win.set_find_match_label(SharedString::from(label.as_str()));
                apply_full_ui(&win, &snap, true, &sup, &ch);
                win.invoke_schedule_auto_save();
                win.invoke_show_toast(SharedString::from(format!("Replaced {count} matches").as_str()));
            } else {
                win.invoke_show_toast(SharedString::from("No matches to replace"));
            }
        }
    });

    let (weak, st, sup, ch) = (window.as_weak(), Rc::clone(state), Rc::clone(sup_guard), Rc::clone(cache));
    window.on_find_close(move || {
        let snap = {
            let mut guard = st.borrow_mut();
            let g = &mut *guard;
            g.find.is_open = false;
            if g.rust_owned_selection {
                let pos = g.cursor.cursor_byte;
                let code_ref = g.code.clone();
                g.cursor.set_collapsed(&code_ref, pos);
                g.rust_owned_selection = false;
            }
            UiSnapshot::from_state(g, true)
        };
        if let Some(win) = weak.upgrade() {
            apply_cursor_and_highlights(&win, &snap, true, &sup, &ch);
        }
    });
}

fn apply_match_selection(g: &mut crate::state::AppState, matched: Option<FindMatch>) -> bool {
    if let Some(m) = matched {
        let code_ref = g.code.clone();
        g.cursor.set_offsets(&code_ref, m.start, m.end);
        g.rust_owned_selection = true;
        true
    } else {
        false
    }
}
