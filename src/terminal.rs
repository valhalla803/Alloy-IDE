//! Multi-tab interactive Termux PTY shell management, TUI key forwarding, and 35ms UI streaming.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use slint::{ModelRc, SharedString, VecModel, Weak};

use crate::MainWindow;
use crate::state::{AppState, lock_unpoisoned};
use crate::terminal_buffer::{DEFAULT_PTY_COLS, DEFAULT_PTY_ROWS};
use crate::terminal_pty::{
    build_run_command, decode_raw_key, kill_process_group, resize_pty_fd, spawn_in_pty,
};
use crate::termux_env::TERMUX_HOME_GUEST;

const FLUSH_POLL_MS: u64 = 35;
const RUN_DONE_MARKER: &str = "__ALLOY_RUN_DONE__";

/// Runs first-boot Termux extraction (if needed) on a background thread, then starts Tab 1.
pub fn start_setup_and_shell(state: AppState, weak: Weak<MainWindow>) {
    sync_terminal_ui(&state, &weak);
    thread::spawn(move || {
        set_termux_status(&weak, false, "SETUP");
        let env = state.termux_env.clone();
        match env.ensure_installed(|msg| append_to_tab(&state, &weak, 1, msg)) {
            Ok(()) => {
                set_termux_status(&weak, true, "READY");
                spawn_shell_for_tab(state, weak, 1, None);
            }
            Err(err) => {
                append_to_tab(&state, &weak, 1, &format!("[Error] {err}\n"));
                set_termux_status(&weak, false, "ERROR");
            }
        }
    });
}

/// Opens a new Termux tab, selects it, and starts an independent PTY bash shell.
pub fn create_new_tab(state: AppState, weak: Weak<MainWindow>) {
    let new_id = lock_unpoisoned(&state.terminal).create_tab();
    sync_terminal_ui(&state, &weak);
    if state.termux_env.is_ready() {
        thread::spawn(move || spawn_shell_for_tab(state, weak, new_id, None));
    }
}

/// Switches the visible terminal tab.
pub fn select_tab(state: &AppState, weak: &Weak<MainWindow>, tab_id: i32) {
    {
        let mut mgr = lock_unpoisoned(&state.terminal);
        if mgr.tabs.iter().any(|t| t.id == tab_id) { mgr.active_tab_id = tab_id; }
    }
    sync_terminal_ui(state, weak);
}

/// Closes a terminal tab and terminates its process group; keeps at least one tab open.
pub fn close_tab(state: AppState, weak: Weak<MainWindow>, tab_id: i32) {
    let (killed_pid, respawn_id) = {
        let mut mgr = lock_unpoisoned(&state.terminal);
        let pid = mgr.by_id_mut(tab_id).and_then(|s| {
            s.stdin_tx = None;
            s.close_master_fd();
            s.active_pid.take()
        });
        if mgr.tabs.len() <= 1 {
            if let Some(s) = mgr.tabs.first_mut() { s.buffer.clear(); s.busy = false; }
            (pid, mgr.tabs.first().map(|s| s.id))
        } else {
            mgr.tabs.retain(|t| t.id != tab_id);
            if mgr.active_tab_id == tab_id {
                if let Some(last) = mgr.tabs.last() { mgr.active_tab_id = last.id; }
            }
            (pid, None)
        }
    };
    sync_terminal_ui(&state, &weak);
    thread::spawn(move || {
        if let Some(pid) = killed_pid { kill_process_group(pid); }
        if let Some(id) = respawn_id { spawn_shell_for_tab(state, weak, id, None); }
    });
}

/// Restarts the active Termux tab's PTY bash session.
pub fn restart_active_tab(state: AppState, weak: Weak<MainWindow>) {
    let (tab_id, old_pid) = {
        let mut mgr = lock_unpoisoned(&state.terminal);
        let id = mgr.active_tab_id;
        let pid = mgr.by_id_mut(id).and_then(|s| {
            s.stdin_tx = None;
            s.busy = false;
            s.close_master_fd();
            s.buffer.clear();
            s.active_pid.take()
        });
        (id, pid)
    };
    sync_terminal_ui(&state, &weak);
    thread::spawn(move || {
        if let Some(pid) = old_pid { kill_process_group(pid); }
        append_to_tab(&state, &weak, tab_id, "\n[Restarting Termux shell...]\n");
        spawn_shell_for_tab(state, weak, tab_id, None);
    });
}

/// Clears the active tab's output buffer.
pub fn clear_active_tab(state: &AppState, weak: &Weak<MainWindow>) {
    if let Some(s) = lock_unpoisoned(&state.terminal).active_mut() { s.buffer.clear(); }
    sync_terminal_ui(state, weak);
}

/// Sends raw bytes or named TUI key sequences (`ESC`, `TAB`, `UP`, `CTRL:X`, etc.) to the PTY.
pub fn send_raw_key(state: &AppState, key: &str) {
    let bytes = decode_raw_key(key);
    if bytes.is_empty() { return; }
    let tx = lock_unpoisoned(&state.terminal).active_mut().and_then(|s| s.stdin_tx.clone());
    if let Some(tx) = tx { let _ = tx.send(bytes); }
}

/// Resizes all tab PTYs and VT100 screens so TUI apps (`nano`, `htop`, `vim`) fit the viewport.
pub fn resize_terminal(state: &AppState, weak: &Weak<MainWindow>, rows: i32, cols: i32) {
    let (r, c) = (rows.clamp(6, 80) as u16, cols.clamp(20, 160) as u16);
    let mut changed = false;
    {
        let mut mgr = lock_unpoisoned(&state.terminal);
        for s in &mut mgr.tabs {
            if s.rows != r || s.cols != c {
                s.rows = r;
                s.cols = c;
                s.buffer.resize_vt(r, c);
                if let Some(fd) = s.pty_master_fd { resize_pty_fd(fd, r, c); }
                changed = true;
            }
        }
    }
    if changed { sync_terminal_ui(state, weak); }
}

/// Sends a command line to the active tab, or forwards live stdin/TUI text when a command is running.
pub fn send_command(state: AppState, weak: Weak<MainWindow>, raw_cmd: String) {
    let busy_info = {
        let mut mgr = lock_unpoisoned(&state.terminal);
        mgr.active_mut().filter(|s| s.busy).and_then(|s| {
            let is_tui = s.buffer.is_tui_mode();
            s.stdin_tx.clone().map(|tx| (tx, is_tui))
        })
    };
    if let Some((tx, is_tui)) = busy_info {
        let payload = if is_tui { format!("{raw_cmd}\r") } else { format!("{raw_cmd}\n") };
        let _ = tx.send(payload.into_bytes());
        return;
    }

    let cmd = raw_cmd.trim().to_string();
    if cmd.is_empty() { return; }
    if cmd == "clear" { clear_active_tab(&state, &weak); return; }

    let wrapped = format!(
        "stty echo 2>/dev/null; {{ {cmd}; }}; stty -echo 2>/dev/null; printf '\\n{RUN_DONE_MARKER}\\n'\n"
    );
    let (tab_id, tx_opt) = {
        let mut mgr = lock_unpoisoned(&state.terminal);
        let id = mgr.active_tab_id;
        let tx = mgr.by_id_mut(id).and_then(|s| {
            s.busy = true;
            s.buffer.push_str(&format!("$ {cmd}\n"));
            s.stdin_tx.clone()
        });
        (id, tx)
    };
    if state.bg_run_enabled {
        let _ = crate::android_bg::start_background_service(&format!("Running: {cmd}"));
    }
    sync_terminal_ui(&state, &weak);

    if let Some(tx) = tx_opt {
        if tx.send(wrapped.as_bytes().to_vec()).is_ok() { return; }
    }
    if !state.termux_env.is_ready() {
        {
            let mut mgr = lock_unpoisoned(&state.terminal);
            if let Some(s) = mgr.by_id_mut(tab_id) {
                s.busy = false;
                s.buffer.push_str("[Wait] Termux is still setting up...\n");
            }
        }
        sync_terminal_ui(&state, &weak);
        return;
    }
    thread::spawn(move || spawn_shell_for_tab(state, weak, tab_id, Some(wrapped)));
}

/// Sends `^C` (`\x03`) to the PTY (preserving TUI apps like `nano` and interrupting normal commands).
pub fn send_ctrl_c(state: &AppState, weak: &Weak<MainWindow>) {
    let (tx_opt, is_tui, pid, any_busy) = {
        let mut mgr = lock_unpoisoned(&state.terminal);
        let info = if let Some(s) = mgr.active_mut() {
            let tui = s.buffer.is_tui_mode();
            if !tui { s.buffer.push_str("^C\n"); s.busy = false; }
            (s.stdin_tx.clone(), tui, s.active_pid)
        } else { (None, false, None) };
        (info.0, info.1, info.2, mgr.tabs.iter().any(|t| t.busy))
    };
    if let Some(tx) = tx_opt { let _ = tx.send(vec![0x03]); }
    if !is_tui {
        if !any_busy { crate::android_bg::stop_background_service(); }
        sync_terminal_ui(state, weak);
        if let Some(pid) = pid {
            #[cfg(unix)]
            unsafe { libc::kill(-(pid as i32), libc::SIGINT); }
            #[cfg(not(unix))]
            let _ = pid;
        }
    }
}

/// Runs the active editor file in the active tab.
pub fn run_active_file(state: AppState, weak: Weak<MainWindow>) {
    let tab_id = lock_unpoisoned(&state.terminal).active_tab_id;
    if !state.termux_env.is_ready() {
        append_to_tab(&state, &weak, tab_id, "[Wait] Termux is still setting up. Tap Run again once READY.\n");
        return;
    }
    let file_path = state.active_file_path();
    let work_dir = state.active_working_dir();
    let guest_dir = state.termux_env.map_host_path_to_guest(&work_dir);
    let guest_file = state.termux_env.map_host_path_to_guest(&file_path);
    let inner = build_run_command(&file_path, &guest_dir, &guest_file);
    let wrapped = format!(
        "stty echo 2>/dev/null; ( {inner} ); stty -echo 2>/dev/null; printf '\\n{RUN_DONE_MARKER}\\n'\n"
    );

    let tx_opt = {
        let mut mgr = lock_unpoisoned(&state.terminal);
        mgr.by_id_mut(tab_id).and_then(|s| {
            s.busy = true;
            s.buffer.push_str(&format!("\n[Running {}...]\n", state.active_file));
            s.stdin_tx.clone()
        })
    };
    if state.bg_run_enabled {
        let _ = crate::android_bg::start_background_service(&format!("Running {} in background", state.active_file));
    }
    sync_terminal_ui(&state, &weak);

    if let Some(tx) = tx_opt {
        if tx.send(wrapped.as_bytes().to_vec()).is_ok() { return; }
    }
    thread::spawn(move || spawn_shell_for_tab(state, weak, tab_id, Some(wrapped)));
}

fn spawn_shell_for_tab(state: AppState, weak: Weak<MainWindow>, tab_id: i32, initial_cmd: Option<String>) {
    let guest_cwd = if cfg!(target_os = "android") {
        TERMUX_HOME_GUEST.to_string()
    } else {
        state.workspace_root.to_string_lossy().to_string()
    };
    let (rows, cols) = lock_unpoisoned(&state.terminal)
        .by_id_mut(tab_id)
        .map(|s| (s.rows, s.cols))
        .unwrap_or((DEFAULT_PTY_ROWS, DEFAULT_PTY_COLS));

    let mut cmd = state.termux_env.build_shell_command(&guest_cwd);
    let mut pty = match spawn_in_pty(&mut cmd, rows, cols) {
        Ok(p) => p,
        Err(err) => {
            append_to_tab(&state, &weak, tab_id, &format!("[Error] Failed to launch Termux PTY: {err}\n"));
            return;
        }
    };

    let pid = pty.child.id();
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    {
        let mut mgr = lock_unpoisoned(&state.terminal);
        if let Some(s) = mgr.by_id_mut(tab_id) {
            s.close_master_fd();
            s.active_pid = Some(pid);
            s.pty_master_fd = pty.master_fd;
            s.stdin_tx = Some(tx.clone());
        }
    }
    set_termux_status(&weak, true, "READY");

    let mut writer = pty.writer;
    thread::spawn(move || {
        while let Ok(bytes) = rx.recv() {
            if writer.write_all(&bytes).is_err() { break; }
            let _ = writer.flush();
        }
    });

    let dirty = Arc::new(AtomicBool::new(false));
    let alive = Arc::new(AtomicBool::new(true));
    {
        let (st, w, d, a) = (state.clone(), weak.clone(), Arc::clone(&dirty), Arc::clone(&alive));
        thread::spawn(move || {
            while a.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(FLUSH_POLL_MS));
                if d.swap(false, Ordering::AcqRel) { sync_terminal_ui(&st, &w); }
            }
            if d.swap(false, Ordering::AcqRel) { sync_terminal_ui(&st, &w); }
        });
    }
    {
        let (st, d) = (state.clone(), Arc::clone(&dirty));
        let reader = pty.reader;
        thread::spawn(move || pump_stream(reader, st, tab_id, d));
    }

    append_to_tab(&state, &weak, tab_id, "Alloy Termux Shell (PTY) ready.\n");
    if let Some(first) = initial_cmd { let _ = tx.send(first.into_bytes()); }

    let status_msg = match pty.child.wait() {
        Ok(st) => format!("\n[Shell exited with status {}]\n", st.code().unwrap_or(-1)),
        Err(err) => format!("\n[Shell wait error: {err}]\n"),
    };
    alive.store(false, Ordering::Release);
    {
        let mut mgr = lock_unpoisoned(&state.terminal);
        if let Some(s) = mgr.by_id_mut(tab_id) {
            if s.active_pid == Some(pid) {
                s.active_pid = None;
                s.busy = false;
                s.stdin_tx = None;
                s.close_master_fd();
            }
        }
    }
    append_to_tab(&state, &weak, tab_id, &status_msg);
}

fn pump_stream<R: Read>(mut reader: R, state: AppState, tab_id: i32, dirty: Arc<AtomicBool>) {
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let slice = &buf[..n];
                let text = String::from_utf8_lossy(slice);
                let mut mgr = lock_unpoisoned(&state.terminal);
                let mut finished = false;
                if let Some(s) = mgr.by_id_mut(tab_id) {
                    if text.contains(RUN_DONE_MARKER) {
                        let cleaned = text.replace(RUN_DONE_MARKER, "");
                        if !cleaned.is_empty() { s.buffer.push_pty_bytes(cleaned.as_bytes()); }
                        s.busy = false;
                        finished = true;
                    } else {
                        s.buffer.push_pty_bytes(slice);
                    }
                }
                if finished && !mgr.tabs.iter().any(|t| t.busy) {
                    crate::android_bg::stop_background_service();
                }
                dirty.store(true, Ordering::Release);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn append_to_tab(state: &AppState, weak: &Weak<MainWindow>, tab_id: i32, text: &str) {
    if let Some(s) = lock_unpoisoned(&state.terminal).by_id_mut(tab_id) { s.buffer.push_str(text); }
    sync_terminal_ui(state, weak);
}

pub fn sync_terminal_ui(state: &AppState, weak: &Weak<MainWindow>) {
    let (out, lines, busy, tui_mode, tabs) = lock_unpoisoned(&state.terminal).active_snapshot();
    let w = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(win) = w.upgrade() {
            win.set_terminal_output(SharedString::from(out));
            win.set_terminal_lines(ModelRc::new(VecModel::from(lines)));
            win.set_terminal_busy(busy);
            win.set_terminal_tui_mode(tui_mode);
            win.set_terminal_tabs(ModelRc::new(VecModel::from(tabs)));
        }
    });
}

fn set_termux_status(weak: &Weak<MainWindow>, ready: bool, label: &'static str) {
    let w = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(win) = w.upgrade() {
            win.set_termux_ready(ready);
            win.set_termux_status(SharedString::from(label));
        }
    });
}
