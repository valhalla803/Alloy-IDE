//! Multi-tab interactive Termux bash process management, Run sentinel tracking, and 35ms UI streaming.

use std::io::{Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::process::CommandExt;

use slint::{ModelRc, SharedString, VecModel, Weak};

use crate::MainWindow;
use crate::state::{AppState, lock_unpoisoned};
use crate::termux_env::TERMUX_HOME_GUEST;

const FLUSH_POLL_MS: u64 = 35;
const RUN_DONE_MARKER: &str = "__ALLOY_RUN_DONE__";

/// Runs first-boot Termux extraction (if needed) on a background thread, then starts Tab 1.
pub fn start_setup_and_shell(state: AppState, weak: Weak<MainWindow>) {
    sync_terminal_ui(&state, &weak);
    thread::spawn(move || {
        set_termux_status(&weak, false, "SETUP");
        let env = state.termux_env.clone();
        let setup_res = env.ensure_installed(|msg| append_to_tab(&state, &weak, 1, msg));
        match setup_res {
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

/// Opens a new Termux tab, selects it, and starts an independent bash shell.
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
        if mgr.tabs.iter().any(|t| t.id == tab_id) {
            mgr.active_tab_id = tab_id;
        }
    }
    sync_terminal_ui(state, weak);
}

/// Closes a terminal tab and terminates its process group; keeps at least one tab open.
pub fn close_tab(state: AppState, weak: Weak<MainWindow>, tab_id: i32) {
    let (killed_pid, respawn_id) = {
        let mut mgr = lock_unpoisoned(&state.terminal);
        let pid = mgr.by_id_mut(tab_id).and_then(|s| {
            s.stdin_tx = None;
            s.active_pid.take()
        });
        if mgr.tabs.len() <= 1 {
            if let Some(s) = mgr.tabs.first_mut() {
                s.buffer.clear();
                s.busy = false;
            }
            (pid, mgr.tabs.first().map(|s| s.id))
        } else {
            mgr.tabs.retain(|t| t.id != tab_id);
            if mgr.active_tab_id == tab_id {
                if let Some(last) = mgr.tabs.last() {
                    mgr.active_tab_id = last.id;
                }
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

/// Restarts the active Termux tab's bash session.
pub fn restart_active_tab(state: AppState, weak: Weak<MainWindow>) {
    let (tab_id, old_pid) = {
        let mut mgr = lock_unpoisoned(&state.terminal);
        let id = mgr.active_tab_id;
        let pid = mgr.by_id_mut(id).and_then(|s| {
            s.stdin_tx = None;
            s.busy = false;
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
    if let Some(s) = lock_unpoisoned(&state.terminal).active_mut() {
        s.buffer.clear();
    }
    sync_terminal_ui(state, weak);
}

/// Sends a command line to the active tab, or forwards raw stdin when a command is running.
pub fn send_command(state: AppState, weak: Weak<MainWindow>, raw_cmd: String) {
    let busy_tx = {
        let mut mgr = lock_unpoisoned(&state.terminal);
        mgr.active_mut().filter(|s| s.busy).and_then(|s| {
            s.buffer.push_str(&format!("{raw_cmd}\n"));
            s.stdin_tx.clone()
        })
    };
    if let Some(tx) = busy_tx {
        let _ = tx.send(format!("{raw_cmd}\n"));
        sync_terminal_ui(&state, &weak);
        return;
    }
    let cmd = raw_cmd.trim().to_string();
    if cmd.is_empty() { return; }
    if cmd == "clear" { clear_active_tab(&state, &weak); return; }
    let wrapped = format!("{{ {cmd}; }} 2>&1; printf '\\n{RUN_DONE_MARKER}\\n'");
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
        if tx.send(format!("{wrapped}\n")).is_ok() { return; }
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
    thread::spawn(move || spawn_shell_for_tab(state, weak, tab_id, Some(format!("{wrapped}\n"))));
}

/// Sends SIGINT (^C) to the active tab's process group and clears busy state.
pub fn send_ctrl_c(state: &AppState, weak: &Weak<MainWindow>) {
    let (pid, any_busy) = {
        let mut mgr = lock_unpoisoned(&state.terminal);
        let p = if let Some(s) = mgr.active_mut() {
            s.buffer.push_str("^C\n"); s.busy = false; s.active_pid
        } else { None };
        (p, mgr.tabs.iter().any(|t| t.busy))
    };
    if !any_busy { crate::android_bg::stop_background_service(); }
    sync_terminal_ui(state, weak);
    if let Some(pid) = pid {
        #[cfg(unix)]
        unsafe { libc::kill(-(pid as i32), libc::SIGINT); }
        #[cfg(not(unix))]
        let _ = pid;
    }
}

/// Runs the active editor file in the active tab, hiding the input bar until completion.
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
    let wrapped = format!("( {inner} ) 2>&1; printf '\\n{RUN_DONE_MARKER}\\n'");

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
        if tx.send(format!("{wrapped}\n")).is_ok() { return; }
    }
    thread::spawn(move || spawn_shell_for_tab(state, weak, tab_id, Some(format!("{wrapped}\n"))));
}

fn build_run_command(host_path: &Path, guest_dir: &str, guest_file: &str) -> String {
    let (q_dir, q_file) = (shell_quote(guest_dir), shell_quote(guest_file));
    let ext = host_path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "py" => format!("cd {q_dir} && if command -v python3 >/dev/null 2>&1; then python3 -u {q_file}; else echo 'Python is not installed yet. Tap +python below.'; fi"),
        "c" => format!("cd {q_dir} && if command -v clang >/dev/null 2>&1; then clang {q_file} -o \"$TMPDIR/alloy_out\" && \"$TMPDIR/alloy_out\"; else echo 'Clang is not installed yet. Tap +clang below.'; fi"),
        "cpp" | "cc" | "cxx" => format!("cd {q_dir} && if command -v clang++ >/dev/null 2>&1; then clang++ {q_file} -o \"$TMPDIR/alloy_out\" && \"$TMPDIR/alloy_out\"; else echo 'Clang++ is not installed yet. Tap +clang below.'; fi"),
        "rs" => format!("cd {q_dir} && if command -v rustc >/dev/null 2>&1; then rustc {q_file} -o \"$TMPDIR/alloy_out\" && \"$TMPDIR/alloy_out\"; else echo 'Rust is not installed yet. Tap +rust below.'; fi"),
        "sh" => format!("cd {q_dir} && bash {q_file}"),
        "js" | "mjs" => format!("cd {q_dir} && if command -v node >/dev/null 2>&1; then node {q_file}; else echo 'Node.js is not installed yet. Run: apt-get install -y nodejs'; fi"),
        _ => format!("cd {q_dir} && echo 'Unsupported file type for Run. Execute it manually here.'"),
    }
}

fn shell_quote(s: &str) -> String { format!("'{}'", s.replace('\'', "'\\''")) }

fn spawn_shell_for_tab(state: AppState, weak: Weak<MainWindow>, tab_id: i32, initial_cmd: Option<String>) {
    let guest_cwd = if cfg!(target_os = "android") {
        TERMUX_HOME_GUEST.to_string()
    } else {
        state.workspace_root.to_string_lossy().to_string()
    };

    let mut cmd = state.termux_env.build_shell_command(&guest_cwd);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    unsafe { cmd.pre_exec(|| { libc::setsid(); Ok(()) }); }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            append_to_tab(&state, &weak, tab_id, &format!("[Error] Failed to launch Termux shell: {err}\n"));
            return;
        }
    };

    let pid = child.id();
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (tx, rx) = mpsc::channel::<String>();
    {
        let mut mgr = lock_unpoisoned(&state.terminal);
        if let Some(s) = mgr.by_id_mut(tab_id) {
            s.active_pid = Some(pid);
            s.stdin_tx = Some(tx.clone());
        }
    }
    set_termux_status(&weak, true, "READY");

    if let Some(mut stdin_pipe) = stdin {
        thread::spawn(move || {
            while let Ok(line) = rx.recv() {
                if stdin_pipe.write_all(line.as_bytes()).is_err() { break; }
                let _ = stdin_pipe.flush();
            }
        });
    }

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

    if let Some(out) = stdout {
        let (st, d) = (state.clone(), Arc::clone(&dirty));
        thread::spawn(move || pump_stream(out, st, tab_id, d));
    }
    if let Some(err) = stderr {
        let (st, d) = (state.clone(), Arc::clone(&dirty));
        thread::spawn(move || pump_stream(err, st, tab_id, d));
    }

    append_to_tab(&state, &weak, tab_id, "Alloy Termux Shell ready.\n");
    if let Some(first) = initial_cmd { let _ = tx.send(first); }

    let status_msg = match child.wait() {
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
                let text = String::from_utf8_lossy(&buf[..n]);
                let mut mgr = lock_unpoisoned(&state.terminal);
                let mut finished = false;
                if let Some(s) = mgr.by_id_mut(tab_id) {
                    if text.contains(RUN_DONE_MARKER) {
                        let cleaned = text.replace(RUN_DONE_MARKER, "");
                        if !cleaned.is_empty() { s.buffer.push_str(&cleaned); }
                        s.busy = false;
                        finished = true;
                    } else {
                        s.buffer.push_str(&text);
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
    if let Some(s) = lock_unpoisoned(&state.terminal).by_id_mut(tab_id) {
        s.buffer.push_str(text);
    }
    sync_terminal_ui(state, weak);
}

pub fn sync_terminal_ui(state: &AppState, weak: &Weak<MainWindow>) {
    let (out, lines, busy, tabs) = lock_unpoisoned(&state.terminal).active_snapshot();
    let w = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(win) = w.upgrade() {
            win.set_terminal_output(SharedString::from(out));
            win.set_terminal_lines(ModelRc::new(VecModel::from(lines)));
            win.set_terminal_busy(busy);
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

fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    unsafe {
        let pgid = -(pid as i32);
        libc::kill(pgid, libc::SIGTERM);
        thread::sleep(Duration::from_millis(150));
        libc::kill(pgid, libc::SIGKILL);
    }
    #[cfg(not(unix))]
    let _ = pid;
}
