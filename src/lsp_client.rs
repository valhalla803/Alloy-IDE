//! Embedded Termux LSP client managing language server processes, diagnostics, hover, and completions.

use std::io::{BufReader, BufWriter};
use std::path::Path;
use std::process::Stdio;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::process::CommandExt;

use serde_json::{Value, json};
use slint::Weak;

use crate::lsp_actions::{push_completions_to_ui, push_diagnostics_to_ui, push_status_to_ui};
use crate::lsp_local::pylsp_fast_config;
use crate::lsp_protocol::{
    LspServerSpec, ParsedCompletion, build_initialize_request, guest_path_to_uri,
    is_server_installed, parse_completions, parse_diagnostics, read_lsp_message, spec_for_badge,
    write_lsp_message,
};
use crate::lsp_tools::{apply_text_edits, deliver_code_action_or_toast, deliver_hover_or_toast, parse_code_actions, parse_hover_result};
use crate::state::lock_unpoisoned;
use crate::termux_env::TermuxEnv;
use crate::MainWindow;

struct LspRuntime {
    generation: u64,
    edit_seq: u64,
    active_badge: String,
    active_binary: String,
    stdin_tx: Option<Sender<Value>>,
    child_pid: Option<u32>,
    next_id: i64,
    initialized: bool,
    pending_init_id: Option<i64>,
    pending_completion_id: Option<i64>,
    pending_hover_id: Option<i64>,
    pending_code_action_id: Option<i64>,
    pending_prefix: String,
    doc_uri: String,
    doc_lang_id: String,
    doc_version: i32,
    doc_text: String,
    raw_diagnostics: Vec<Value>,
}

impl LspRuntime {
    fn new() -> Self {
        Self {
            generation: 0, edit_seq: 0, active_badge: String::new(), active_binary: String::new(),
            stdin_tx: None, child_pid: None, next_id: 1, initialized: false,
            pending_init_id: None, pending_completion_id: None, pending_hover_id: None, pending_code_action_id: None,
            pending_prefix: String::new(), doc_uri: String::new(), doc_lang_id: String::new(),
            doc_version: 1, doc_text: String::new(), raw_diagnostics: Vec::new(),
        }
    }

    fn alloc_id(&mut self) -> i64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn send(&self, msg: Value) {
        if let Some(tx) = &self.stdin_tx { let _ = tx.send(msg); }
    }

    fn cancel_pending_completion(&mut self) {
        if let Some(old_id) = self.pending_completion_id.take() {
            self.send(json!({ "jsonrpc": "2.0", "method": "$/cancelRequest", "params": { "id": old_id } }));
        }
    }

    fn stop_server(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if self.initialized {
            let id = self.alloc_id();
            self.send(json!({ "jsonrpc": "2.0", "id": id, "method": "shutdown", "params": Value::Null }));
            self.send(json!({ "jsonrpc": "2.0", "method": "exit" }));
        }
        self.stdin_tx = None;
        if let Some(pid) = self.child_pid.take() { kill_process_group(pid); }
        self.active_badge.clear(); self.active_binary.clear();
        self.initialized = false; self.pending_init_id = None;
        self.pending_completion_id = None; self.pending_hover_id = None; self.pending_code_action_id = None; self.raw_diagnostics.clear();
    }
}

static LSP_RUNTIME: OnceLock<Arc<Mutex<LspRuntime>>> = OnceLock::new();

fn runtime() -> Arc<Mutex<LspRuntime>> {
    LSP_RUNTIME.get_or_init(|| Arc::new(Mutex::new(LspRuntime::new()))).clone()
}

pub fn install_command_for_badge(badge: &str) -> Option<(&'static str, &'static str)> {
    spec_for_badge(badge).map(|s| (s.install_label, s.install_cmd))
}

pub fn is_badge_installed(termux_env: &TermuxEnv, badge: &str) -> bool {
    spec_for_badge(badge).map(|s| is_server_installed(termux_env, s.binary)).unwrap_or(false)
}

pub fn sync_document_open(termux_env: &TermuxEnv, file_path: &Path, lang_badge: &str, text: &str, weak: Weak<MainWindow>) {
    let Some(spec) = spec_for_badge(lang_badge) else {
        lock_unpoisoned(&runtime()).stop_server();
        push_status_to_ui(&weak, "OFF", false, false, "");
        push_completions_to_ui(&weak, Vec::new());
        push_diagnostics_to_ui(&weak, Vec::new());
        return;
    };

    if !is_server_installed(termux_env, spec.binary) {
        lock_unpoisoned(&runtime()).stop_server();
        push_status_to_ui(&weak, spec.badge, false, true, spec.install_label);
        push_completions_to_ui(&weak, Vec::new());
        push_diagnostics_to_ui(&weak, Vec::new());
        return;
    }

    let uri = guest_path_to_uri(&termux_env.map_host_path_to_guest(file_path));
    let guest_root = termux_env.map_host_path_to_guest(file_path.parent().unwrap_or(file_path));
    let root_uri = guest_path_to_uri(&guest_root);

    let rt = runtime();
    let need_spawn = {
        let mut g = lock_unpoisoned(&rt);
        let same_server = g.stdin_tx.is_some() && g.active_binary == spec.binary;
        let prev_uri = g.doc_uri.clone();
        g.doc_uri = uri.clone(); g.doc_lang_id = spec.lang_id.to_string();
        g.doc_version = 1; g.doc_text = text.to_string();
        g.cancel_pending_completion(); g.pending_hover_id = None;

        if same_server && g.initialized {
            if !prev_uri.is_empty() && prev_uri != uri {
                g.send(json!({ "jsonrpc": "2.0", "method": "textDocument/didClose", "params": { "textDocument": { "uri": prev_uri } } }));
            }
            send_did_open(&g);
            false
        } else if same_server {
            false
        } else {
            g.stop_server();
            true
        }
    };

    push_completions_to_ui(&weak, Vec::new());
    push_diagnostics_to_ui(&weak, Vec::new());
    if need_spawn { spawn_server(termux_env.clone(), spec, guest_root, root_uri, weak); }
    else { push_status_to_ui(&weak, spec.badge, true, false, ""); }
}

pub fn notify_document_change(
    termux_env: &TermuxEnv, file_path: &Path, lang_badge: &str, text: &str,
    line_0: usize, col_0: usize, prefix: String, request_cmp: bool, immediate: bool,
) {
    let Some(spec) = spec_for_badge(lang_badge) else { return; };
    let uri = guest_path_to_uri(&termux_env.map_host_path_to_guest(file_path));
    let owned_text = text.to_string();

    let rt = runtime();
    let seq = {
        let mut g = lock_unpoisoned(&rt);
        if !g.initialized || g.active_binary != spec.binary { return; }
        g.edit_seq = g.edit_seq.wrapping_add(1);
        g.cancel_pending_completion();
        if immediate {
            flush_change_locked(&mut g, spec, &uri, &owned_text, line_0, col_0, prefix, request_cmp);
            return;
        }
        g.edit_seq
    };

    thread::spawn(move || {
        thread::sleep(Duration::from_millis(120));
        let mut g = lock_unpoisoned(&rt);
        if g.edit_seq != seq || !g.initialized || g.active_binary != spec.binary { return; }
        flush_change_locked(&mut g, spec, &uri, &owned_text, line_0, col_0, prefix, request_cmp);
    });
}

fn flush_change_locked(
    g: &mut LspRuntime, spec: LspServerSpec, uri: &str, text: &str,
    line_0: usize, col_0: usize, prefix: String, request_cmp: bool,
) {
    if g.doc_uri != uri {
        g.doc_uri = uri.to_string(); g.doc_lang_id = spec.lang_id.to_string();
        g.doc_version = 1; g.doc_text = text.to_string();
        send_did_open(g);
    } else {
        g.doc_version = g.doc_version.saturating_add(1);
        g.doc_text = text.to_string();
        g.send(json!({
            "jsonrpc": "2.0", "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": g.doc_uri, "version": g.doc_version },
                "contentChanges": [{ "text": g.doc_text }]
            }
        }));
    }
    if request_cmp { send_completion_request(g, line_0, col_0, prefix); }
}

pub fn notify_document_save(termux_env: &TermuxEnv, file_path: &Path, text: &str) {
    let uri = guest_path_to_uri(&termux_env.map_host_path_to_guest(file_path));
    let rt = runtime();
    let g = lock_unpoisoned(&rt);
    if !g.initialized || g.doc_uri != uri { return; }
    g.send(json!({
        "jsonrpc": "2.0", "method": "textDocument/didSave",
        "params": { "textDocument": { "uri": uri }, "text": text }
    }));
}

pub fn request_completion(line_0: usize, col_0: usize, prefix: String) {
    let rt = runtime();
    let mut g = lock_unpoisoned(&rt);
    if g.initialized && !g.doc_uri.is_empty() {
        g.cancel_pending_completion();
        send_completion_request(&mut g, line_0, col_0, prefix);
    }
}

/// Sends `textDocument/hover` at the given 0-based cursor position.
pub fn request_hover(line_0: usize, col_0: usize) -> bool {
    let rt = runtime();
    let mut g = lock_unpoisoned(&rt);
    if !g.initialized || g.doc_uri.is_empty() { return false; }
    let req_id = g.alloc_id();
    g.pending_hover_id = Some(req_id);
    g.send(json!({
        "jsonrpc": "2.0", "id": req_id, "method": "textDocument/hover",
        "params": { "textDocument": { "uri": g.doc_uri }, "position": { "line": line_0, "character": col_0 } }
    }));
    true
}

/// Requests built-in LSP `textDocument/codeAction` quick fixes for a given 0-based position.
pub fn request_code_action(line_0: usize, _col_0: usize, _message: &str) -> bool {
    let rt = runtime();
    let mut g = lock_unpoisoned(&rt);
    if !g.initialized || g.doc_uri.is_empty() { return false; }
    let req_id = g.alloc_id();
    g.pending_code_action_id = Some(req_id);
    let range = json!({ "start": { "line": line_0, "character": 0 }, "end": { "line": line_0, "character": 999 } });
    let matching: Vec<Value> = g.raw_diagnostics.iter().filter(|d| {
        let s_ln = d.get("range").and_then(|r| r.get("start")).and_then(|p| p.get("line")).and_then(Value::as_u64).unwrap_or(0) as usize;
        let e_ln = d.get("range").and_then(|r| r.get("end")).and_then(|p| p.get("line")).and_then(Value::as_u64).unwrap_or(s_ln as u64) as usize;
        s_ln <= line_0 && line_0 <= e_ln
    }).cloned().collect();
    g.send(json!({
        "jsonrpc": "2.0", "id": req_id, "method": "textDocument/codeAction",
        "params": { "textDocument": { "uri": g.doc_uri }, "range": range, "context": { "diagnostics": matching } }
    }));
    true
}

pub fn restart_server(termux_env: &TermuxEnv, file_path: &Path, lang_badge: &str, text: &str, weak: Weak<MainWindow>) {
    lock_unpoisoned(&runtime()).stop_server();
    sync_document_open(termux_env, file_path, lang_badge, text, weak);
}

fn send_completion_request(g: &mut LspRuntime, line_0: usize, col_0: usize, prefix: String) {
    let req_id = g.alloc_id();
    g.pending_completion_id = Some(req_id);
    g.pending_prefix = prefix;
    g.send(json!({
        "jsonrpc": "2.0", "id": req_id, "method": "textDocument/completion",
        "params": { "textDocument": { "uri": g.doc_uri }, "position": { "line": line_0, "character": col_0 } }
    }));
}

fn spawn_server(termux_env: TermuxEnv, spec: LspServerSpec, guest_root: String, root_uri: String, weak: Weak<MainWindow>) {
    push_status_to_ui(&weak, &format!("{}...", spec.badge), false, false, "");
    thread::spawn(move || {
        let mut cmd = termux_env.build_shell_command(&guest_root);
        let launch = if spec.binary == "pylsp" {
            "if command -v pylsp >/dev/null 2>&1; then exec pylsp; else exec python3 -m pylsp; fi".to_string()
        } else if spec.args.is_empty() { format!("exec {}", spec.binary) } else { format!("exec {} {}", spec.binary, spec.args) };
        cmd.arg("-c").arg(launch).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(unix)]
        unsafe { cmd.pre_exec(|| { let _ = libc::setsid(); Ok(()) }); }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(_) => { push_status_to_ui(&weak, spec.badge, false, true, spec.install_label); return; }
        };
        let pid = child.id();
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { return; };
        let (tx, rx) = mpsc::channel::<Value>();
        let rt = runtime();

        let (server_gen, init_id) = {
            let mut g = lock_unpoisoned(&rt);
            g.active_badge = spec.badge.to_string(); g.active_binary = spec.binary.to_string();
            g.stdin_tx = Some(tx); g.child_pid = Some(pid); g.initialized = false;
            let id = g.alloc_id(); g.pending_init_id = Some(id);
            (g.generation, id)
        };

        thread::spawn(move || {
            let mut writer = BufWriter::new(stdin);
            while let Ok(msg) = rx.recv() {
                if write_lsp_message(&mut writer, &msg).is_err() { break; }
            }
        });

        lock_unpoisoned(&rt).send(build_initialize_request(init_id, &root_uri));

        let mut reader = BufReader::new(stdout);
        while let Ok(Some(msg)) = read_lsp_message(&mut reader) {
            handle_incoming_message(&rt, server_gen, spec, msg, &weak);
        }

        let _ = child.wait();
        let should_clear = {
            let mut g = lock_unpoisoned(&rt);
            if g.generation == server_gen { g.stdin_tx = None; g.child_pid = None; g.initialized = false; true } else { false }
        };
        if should_clear { push_status_to_ui(&weak, "OFF", false, false, ""); }
    });
}

fn handle_incoming_message(rt: &Arc<Mutex<LspRuntime>>, server_gen: u64, spec: LspServerSpec, msg: Value, weak: &Weak<MainWindow>) {
    if let Some(id) = msg.get("id").and_then(Value::as_i64) {
        let mut init_done = false;
        let mut completion_res: Option<(Vec<ParsedCompletion>, bool)> = None;
        let mut hover_res: Option<Option<String>> = None;
        let mut action_res: Option<Option<(String, String)>> = None;
        {
            let mut g = lock_unpoisoned(rt);
            if g.generation != server_gen { return; }
            if g.pending_init_id == Some(id) {
                g.pending_init_id = None; g.initialized = true;
                g.send(json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }));
                if spec.binary == "pylsp" { g.send(pylsp_fast_config()); }
                send_did_open(&g);
                init_done = true;
            } else if g.pending_completion_id == Some(id) {
                g.pending_completion_id = None;
                if let Some(result) = msg.get("result") {
                    completion_res = Some((parse_completions(result, &g.pending_prefix), g.pending_prefix.is_empty()));
                }
            } else if g.pending_hover_id == Some(id) {
                g.pending_hover_id = None;
                hover_res = Some(msg.get("result").and_then(parse_hover_result));
            } else if g.pending_code_action_id == Some(id) {
                g.pending_code_action_id = None;
                let fixed = msg.get("result").and_then(|r| parse_code_actions(r, &g.doc_uri))
                    .map(|a| (a.title, apply_text_edits(&g.doc_text, &a.edits)));
                action_res = Some(fixed);
            }
        }
        if init_done { push_status_to_ui(weak, spec.badge, true, false, ""); }
        if let Some((items, allow_empty)) = completion_res {
            if !items.is_empty() || allow_empty { push_completions_to_ui(weak, items); }
        }
        if let Some(doc) = hover_res { deliver_hover_or_toast(weak, doc); }
        if let Some(act) = action_res { deliver_code_action_or_toast(weak, act); }
        return;
    }

    if msg.get("method").and_then(Value::as_str) == Some("textDocument/publishDiagnostics") {
        if let Some(params) = msg.get("params") {
            let (uri, diags) = parse_diagnostics(params);
            let active = {
                let mut g = lock_unpoisoned(rt);
                if g.generation == server_gen && g.doc_uri == uri {
                    g.raw_diagnostics = params.get("diagnostics").and_then(Value::as_array).cloned().unwrap_or_default();
                    true
                } else { false }
            };
            if active && (!diags.is_empty() || spec.binary != "pylsp") {
                push_diagnostics_to_ui(weak, diags);
            }
        }
    }
}

fn send_did_open(g: &LspRuntime) {
    if g.doc_uri.is_empty() { return; }
    g.send(json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": { "textDocument": { "uri": g.doc_uri, "languageId": g.doc_lang_id, "version": g.doc_version, "text": g.doc_text } }
    }));
}

#[cfg(unix)]
fn kill_process_group(pid: u32) {
    unsafe { let _ = libc::kill(-(pid as libc::pid_t), libc::SIGTERM); }
}

#[cfg(not(unix))]
fn kill_process_group(_pid: u32) {}
