//! Built-in Python AST/scope diagnostics, hover doc parser, LSP codeAction Quick Fix applier,
//! and native code formatting (`black`, `clang-format`, `rustfmt`, JSON) inside Termux proot.

use std::io::Write;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::Value;
use slint::{SharedString, Weak};

use crate::editor_cursor::line_col_to_byte;
use crate::lsp_actions::{push_diagnostics_to_ui, push_hover_to_ui};
use crate::lsp_protocol::ParsedDiagnostic;
use crate::termux_env::TermuxEnv;
use crate::MainWindow;

static PY_CHECK_SEQ: AtomicU64 = AtomicU64::new(0);

const PY_AST_CHECK_SCRIPT: &str = r#"
import ast, builtins, json, sys
src = sys.stdin.read()
diags = []
try:
    tree = ast.parse(src)
except SyntaxError as e:
    diags.append({
        "line": max(1, e.lineno or 1),
        "col": max(1, e.offset or 1),
        "severity": 1,
        "message": f"SyntaxError: {e.msg}"
    })
    print(json.dumps(diags))
    sys.exit(0)

defined = set(dir(builtins)) | {"__file__", "__name__", "__doc__", "__package__"}
for node in ast.walk(tree):
    if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
        defined.add(node.name)
        if hasattr(node, "args"):
            for a in (node.args.posonlyargs + node.args.args + node.args.kwonlyargs):
                defined.add(a.arg)
            if node.args.vararg: defined.add(node.args.vararg.arg)
            if node.args.kwarg: defined.add(node.args.kwarg.arg)
    elif isinstance(node, ast.Import):
        for alias in node.names:
            defined.add(alias.asname or alias.name.split(".")[0])
    elif isinstance(node, ast.ImportFrom):
        for alias in node.names:
            if alias.name != "*":
                defined.add(alias.asname or alias.name)
    elif isinstance(node, ast.Name) and isinstance(node.ctx, (ast.Store, ast.Del)):
        defined.add(node.id)
    elif isinstance(node, ast.ExceptHandler) and node.name:
        defined.add(node.name)
    elif isinstance(node, ast.arg):
        defined.add(node.arg)

seen = set()
for node in ast.walk(tree):
    if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Load):
        if node.id not in defined:
            key = (node.lineno, node.id)
            if key not in seen:
                seen.add(key)
                diags.append({
                    "line": max(1, node.lineno),
                    "col": max(1, node.col_offset + 1),
                    "severity": 1,
                    "message": f"Undefined name '{node.id}'"
                })
diags.sort(key=lambda d: (d["line"], d["col"]))
print(json.dumps(diags[:50]))
"#;

/// Single LSP `TextEdit` range and replacement string.
#[derive(Debug, Clone)]
pub struct ParsedTextEdit {
    pub start_line: usize,
    pub start_col: usize,
    pub end_line: usize,
    pub end_col: usize,
    pub new_text: String,
}

/// First applicable LSP `CodeAction` Quick Fix returned by the language server.
#[derive(Debug, Clone)]
pub struct ParsedCodeAction {
    pub title: String,
    pub edits: Vec<ParsedTextEdit>,
}

/// Parses an LSP `textDocument/codeAction` response and extracts the first real quick fix for `active_uri`.
/// Skips lint-suppression actions (such as Ruff's `Disable for this line` / `# noqa`).
pub fn parse_code_actions(result: &Value, active_uri: &str) -> Option<ParsedCodeAction> {
    let arr = result.as_array()?;
    for action in arr {
        let title = action.get("title").and_then(Value::as_str).unwrap_or("Quick Fix").to_string();
        let Some(edit) = action.get("edit") else { continue; };
        let mut edits = Vec::new();
        if let Some(changes) = edit.get("changes").and_then(Value::as_object) {
            if let Some(list) = changes.get(active_uri).and_then(Value::as_array) {
                collect_text_edits(list, &mut edits);
            }
        }
        if edits.is_empty() {
            if let Some(doc_changes) = edit.get("documentChanges").and_then(Value::as_array) {
                for dc in doc_changes {
                    let uri = dc.get("textDocument").and_then(|t| t.get("uri")).and_then(Value::as_str);
                    if uri == Some(active_uri) {
                        if let Some(list) = dc.get("edits").and_then(Value::as_array) {
                            collect_text_edits(list, &mut edits);
                        }
                    }
                }
            }
        }
        if !edits.is_empty() && !is_suppression_action(&title, &edits) {
            return Some(ParsedCodeAction { title, edits });
        }
    }
    None
}

fn is_suppression_action(title: &str, edits: &[ParsedTextEdit]) -> bool {
    let lower = title.to_ascii_lowercase();
    if lower.contains("disable for this")
        || lower.contains("disable rule")
        || lower.contains("suppress ")
        || lower.contains("noqa")
        || lower.contains("ignore this")
    {
        return true;
    }
    edits.iter().all(|e| {
        let t = e.new_text.trim().to_ascii_lowercase();
        t.starts_with("# noqa")
            || t.starts_with("# type: ignore")
            || t.starts_with("// eslint-disable")
    })
}

fn collect_text_edits(list: &[Value], out: &mut Vec<ParsedTextEdit>) {
    for te in list {
        let Some(range) = te.get("range") else { continue; };
        let Some(start) = range.get("start") else { continue; };
        let Some(end) = range.get("end") else { continue; };
        let Some(new_text) = te.get("newText").and_then(Value::as_str) else { continue; };
        out.push(ParsedTextEdit {
            start_line: start.get("line").and_then(Value::as_u64).unwrap_or(0) as usize,
            start_col: start.get("character").and_then(Value::as_u64).unwrap_or(0) as usize,
            end_line: end.get("line").and_then(Value::as_u64).unwrap_or(0) as usize,
            end_col: end.get("character").and_then(Value::as_u64).unwrap_or(0) as usize,
            new_text: new_text.to_string(),
        });
    }
}

/// Applies LSP `TextEdit`s in reverse offset order so earlier splices never invalidate later ranges.
pub fn apply_text_edits(code: &str, edits: &[ParsedTextEdit]) -> String {
    let mut byte_edits: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|e| {
            let s = line_col_to_byte(code, e.start_line, e.start_col);
            let t = line_col_to_byte(code, e.end_line, e.end_col).max(s);
            (s, t, e.new_text.as_str())
        })
        .collect();
    byte_edits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    let mut out = code.to_string();
    for (s, e, rep) in byte_edits {
        if s <= e && e <= out.len() && out.is_char_boundary(s) && out.is_char_boundary(e) {
            out.replace_range(s..e, rep);
        }
    }
    out
}

/// Delivers an LSP Quick Fix result to the UI thread or reports when the server offers no fix.
pub fn deliver_code_action_or_toast(weak: &Weak<MainWindow>, fixed: Option<(String, String)>) {
    match fixed {
        Some((title, next_code)) => {
            invoke_apply_format(weak, next_code);
            invoke_toast(weak, &format!("Fix: {title}"));
        }
        None => invoke_toast(weak, "No quick fix for this line"),
    }
}

/// Schedules a debounced Python AST + undefined-name diagnostic check via Termux `python3`.
pub fn schedule_python_diagnostics(termux_env: TermuxEnv, code: String, weak: Weak<MainWindow>) {
    let seq = PY_CHECK_SEQ.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(220));
        if PY_CHECK_SEQ.load(Ordering::SeqCst) != seq { return; }
        if let Some(diags) = run_python_ast_check(&termux_env, &code) {
            if PY_CHECK_SEQ.load(Ordering::SeqCst) == seq {
                push_diagnostics_to_ui(&weak, diags);
            }
        }
    });
}

fn run_python_ast_check(termux_env: &TermuxEnv, code: &str) -> Option<Vec<ParsedDiagnostic>> {
    let guest_cwd = termux_env.map_host_path_to_guest(&termux_env.home_dir);
    let mut cmd = termux_env.build_shell_command(&guest_cwd);
    cmd.arg("-c").arg("python3 -c \"$1\"").arg("--").arg(PY_AST_CHECK_SCRIPT)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());

    let mut child = cmd.spawn().ok()?;
    if let Some(mut stdin) = child.stdin.take() { let _ = stdin.write_all(code.as_bytes()); }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() { return None; }
    let parsed: Value = serde_json::from_slice(&output.stdout).ok()?;
    let arr = parsed.as_array()?;
    Some(arr.iter().map(|item| ParsedDiagnostic {
        line: item.get("line").and_then(Value::as_i64).unwrap_or(1) as i32,
        col: item.get("col").and_then(Value::as_i64).unwrap_or(1) as i32,
        severity: item.get("severity").and_then(Value::as_i64).unwrap_or(1) as i32,
        message: item.get("message").and_then(Value::as_str).unwrap_or("Error").to_string(),
    }).collect())
}

/// Extracts clean plain-text documentation from an LSP `textDocument/hover` result.
pub fn parse_hover_result(result: &Value) -> Option<String> {
    let contents = result.get("contents")?;
    let raw = if let Some(s) = contents.as_str() {
        s.to_string()
    } else if let Some(v) = contents.get("value").and_then(Value::as_str) {
        v.to_string()
    } else if let Some(arr) = contents.as_array() {
        arr.iter().filter_map(|el| {
            el.as_str().map(String::from).or_else(|| el.get("value").and_then(Value::as_str).map(String::from))
        }).collect::<Vec<_>>().join("\n")
    } else { return None; };

    let joined = raw.lines().filter(|l| !l.trim().starts_with("```")).map(str::trim_end).collect::<Vec<_>>().join("\n").trim().to_string();
    if joined.is_empty() { None } else { Some(joined.chars().take(700).collect()) }
}

/// Formats the active buffer asynchronously using `black`, `clang-format`, `rustfmt`, or JSON.
pub fn format_document_async(termux_env: TermuxEnv, lang_badge: &'static str, code: String, weak: Weak<MainWindow>) {
    if lang_badge == "JSON" {
        match serde_json::from_str::<Value>(&code).ok().and_then(|v| serde_json::to_string_pretty(&v).ok()) {
            Some(pretty) => invoke_apply_format(&weak, pretty),
            None => invoke_toast(&weak, "Invalid JSON syntax"),
        }
        return;
    }

    let (tool_name, shell_cmd) = match lang_badge {
        "PY" => ("black", "python3 -m black -q -"),
        "C" | "CPP" => ("clang-format", "clang-format"),
        "RS" => ("rustfmt", "rustfmt"),
        _ => { invoke_toast(&weak, "No formatter for this file type"); return; }
    };

    thread::spawn(move || {
        let guest_cwd = termux_env.map_host_path_to_guest(&termux_env.home_dir);
        let mut cmd = termux_env.build_shell_command(&guest_cwd);
        cmd.arg("-c").arg(shell_cmd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(_) => { invoke_toast(&weak, &format!("Failed to launch {tool_name}")); return; }
        };
        if let Some(mut stdin) = child.stdin.take() { let _ = stdin.write_all(code.as_bytes()); }
        match child.wait_with_output() {
            Ok(out) if out.status.success() => {
                let formatted = String::from_utf8_lossy(&out.stdout).to_string();
                if formatted == code { invoke_toast(&weak, "Already formatted"); }
                else if !formatted.is_empty() { invoke_apply_format(&weak, formatted); }
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr);
                let first = err.lines().next().unwrap_or("Format failed").chars().take(64).collect::<String>();
                invoke_toast(&weak, &format!("{tool_name}: {first}"));
            }
            Err(_) => invoke_toast(&weak, &format!("{tool_name} failed")),
        }
    });
}

pub fn deliver_hover_or_toast(weak: &Weak<MainWindow>, doc: Option<String>) {
    match doc {
        Some(text) => push_hover_to_ui(weak, text),
        None => invoke_toast(weak, "No docs at cursor"),
    }
}

fn invoke_apply_format(weak: &Weak<MainWindow>, formatted: String) {
    let w = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(win) = w.upgrade() { win.invoke_apply_formatted_code(SharedString::from(formatted)); }
    });
}

fn invoke_toast(weak: &Weak<MainWindow>, msg: &str) {
    let (w, m) = (weak.clone(), msg.to_string());
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(win) = w.upgrade() { win.invoke_show_toast(SharedString::from(m)); }
    });
}
