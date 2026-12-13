//! LSP JSON-RPC 2.0 framing, server specs, URI encoding, and completion/diagnostic parsers.

use std::io::{self, BufRead, Write};

use serde_json::{Value, json};

/// Metadata describing an embedded Termux language server for a given Alloy language badge.
#[derive(Debug, Clone, Copy)]
pub struct LspServerSpec {
    pub badge: &'static str,
    pub lang_id: &'static str,
    pub binary: &'static str,
    pub args: &'static str,
    pub install_cmd: &'static str,
    pub install_label: &'static str,
}

/// Resolves the language server specification for a file's language badge.
pub fn spec_for_badge(badge: &str) -> Option<LspServerSpec> {
    match badge {
        "PY" => Some(LspServerSpec {
            badge: "PY",
            lang_id: "python",
            binary: "pylsp",
            args: "",
            install_cmd: "apt-get update && apt-get install -y ruff && pip install --no-cache-dir python-lsp-server pyflakes lsprotocol cattrs && pip install --no-cache-dir --no-deps python-lsp-ruff",
            install_label: "Install pylsp",
        }),
        "C" => Some(LspServerSpec {
            badge: "C",
            lang_id: "c",
            binary: "clangd",
            args: "--background-index=false --pch-storage=memory",
            install_cmd: "apt-get update && apt-get install -y clang",
            install_label: "Install clangd",
        }),
        "CPP" => Some(LspServerSpec {
            badge: "C++",
            lang_id: "cpp",
            binary: "clangd",
            args: "--background-index=false --pch-storage=memory",
            install_cmd: "apt-get update && apt-get install -y clang",
            install_label: "Install clangd",
        }),
        "RS" => Some(LspServerSpec {
            badge: "RS",
            lang_id: "rust",
            binary: "rust-analyzer",
            args: "",
            install_cmd: "apt-get update && apt-get install -y rust-analyzer",
            install_label: "Install rust-analyzer",
        }),
        _ => None,
    }
}

/// Converts a guest POSIX path into a valid `file://` URI.
pub fn guest_path_to_uri(guest_path: &str) -> String {
    let mut out = String::with_capacity(guest_path.len() + 16);
    out.push_str("file://");
    if !guest_path.starts_with('/') {
        out.push('/');
    }
    for b in guest_path.bytes() {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// Writes a single JSON-RPC 2.0 message using LSP `Content-Length` framing.
pub fn write_lsp_message<W: Write>(writer: &mut W, payload: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(payload)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    writer.write_all(header.as_bytes())?;
    writer.write_all(&body)?;
    writer.flush()
}

/// Reads a single JSON-RPC 2.0 message from a `BufRead` stream; returns `Ok(None)` on EOF.
pub fn read_lsp_message<R: BufRead>(reader: &mut R) -> io::Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    let mut header_line = String::new();

    loop {
        header_line.clear();
        let bytes_read = reader.read_line(&mut header_line)?;
        if bytes_read == 0 {
            return Ok(None);
        }
        let trimmed = header_line.trim();
        if trimmed.is_empty() {
            if content_length.is_some() {
                break;
            }
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("Content-Length") {
                content_length = v.trim().parse::<usize>().ok();
            }
        }
    }

    let len = match content_length {
        Some(n) if n > 0 && n <= 8 * 1024 * 1024 => n,
        _ => return Ok(None),
    };

    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    let parsed = serde_json::from_slice::<Value>(&body)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some(parsed))
}

/// Builds the LSP `initialize` request payload.
pub fn build_initialize_request(id: i64, root_uri: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "processId": std::process::id(),
            "rootUri": root_uri,
            "capabilities": {
                "textDocument": {
                    "synchronization": { "didSave": true },
                    "completion": {
                        "completionItem": {
                            "snippetSupport": false,
                            "documentationFormat": ["plaintext"]
                        }
                    },
                    "publishDiagnostics": { "relatedInformation": false }
                }
            }
        }
    })
}

/// Parsed LSP completion item ready for Slint UI display.
#[derive(Debug, Clone)]
pub struct ParsedCompletion {
    pub label: String,
    pub insert_text: String,
    pub detail: String,
    pub kind_badge: &'static str,
    pub kind_color_id: i32,
}

/// Parsed LSP diagnostic item ready for Slint UI display (1-based line and column).
#[derive(Debug, Clone)]
pub struct ParsedDiagnostic {
    pub line: i32,
    pub col: i32,
    pub severity: i32,
    pub message: String,
}

/// Parses an LSP `textDocument/completion` result into up to 20 ranked items.
pub fn parse_completions(result: &Value, prefix: &str) -> Vec<ParsedCompletion> {
    let raw_items = if let Some(arr) = result.as_array() {
        arr
    } else if let Some(arr) = result.get("items").and_then(Value::as_array) {
        arr
    } else {
        return Vec::new();
    };

    let pref_lower = prefix.to_ascii_lowercase();
    let mut exact_prefix = Vec::new();
    let mut contains_match = Vec::new();

    for item in raw_items {
        let Some(label) = item.get("label").and_then(Value::as_str) else { continue; };
        if label.is_empty() { continue; }

        let raw_insert = item
            .get("insertText")
            .and_then(Value::as_str)
            .or_else(|| item.get("textEdit").and_then(|t| t.get("newText")).and_then(Value::as_str))
            .unwrap_or(label);
        let insert_text = strip_snippet_markers(raw_insert);
        if insert_text.is_empty() { continue; }

        let detail = item
            .get("detail")
            .and_then(Value::as_str)
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(36)
            .collect::<String>();

        let kind_num = item.get("kind").and_then(Value::as_i64).unwrap_or(0);
        let (kind_badge, kind_color_id) = map_completion_kind(kind_num);

        let entry = ParsedCompletion {
            label: label.chars().take(40).collect(),
            insert_text,
            detail,
            kind_badge,
            kind_color_id,
        };

        if pref_lower.is_empty() {
            exact_prefix.push(entry);
        } else {
            let low = label.to_ascii_lowercase();
            if low.starts_with(&pref_lower) {
                exact_prefix.push(entry);
            } else if low.contains(&pref_lower) {
                contains_match.push(entry);
            }
        }
    }

    exact_prefix.extend(contains_match);
    exact_prefix.truncate(20);
    exact_prefix
}

/// Parses an LSP `textDocument/publishDiagnostics` notification params object.
pub fn parse_diagnostics(params: &Value) -> (String, Vec<ParsedDiagnostic>) {
    let uri = params
        .get("uri")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let Some(arr) = params.get("diagnostics").and_then(Value::as_array) else {
        return (uri, Vec::new());
    };

    let mut out = Vec::new();
    for d in arr.iter().take(50) {
        let start = d.get("range").and_then(|r| r.get("start"));
        let line = start.and_then(|s| s.get("line")).and_then(Value::as_i64).unwrap_or(0) as i32 + 1;
        let col = start.and_then(|s| s.get("character")).and_then(Value::as_i64).unwrap_or(0) as i32 + 1;
        let severity = d.get("severity").and_then(Value::as_i64).unwrap_or(1) as i32;
        let message = d
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Diagnostic")
            .lines()
            .next()
            .unwrap_or("Diagnostic")
            .chars()
            .take(140)
            .collect();
        out.push(ParsedDiagnostic { line, col, severity, message });
    }
    (uri, out)
}

/// Finds the start byte offset and text of the identifier prefix immediately preceding `cursor_byte`.
pub fn extract_word_prefix(code: &str, cursor_byte: usize) -> (usize, String) {
    let clamped = cursor_byte.min(code.len());
    let mut start = clamped;
    while start > 0 && !code.is_char_boundary(start) {
        start -= 1;
    }
    let slice = &code[..start];
    let mut word_start = start;
    for (idx, ch) in slice.char_indices().rev() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            word_start = idx;
        } else {
            break;
        }
    }
    (word_start, code[word_start..start].to_string())
}

/// Returns true if the character right before the cursor should trigger LSP autocomplete.
pub fn should_auto_trigger_completion(code: &str, cursor_byte: usize) -> bool {
    let clamped = cursor_byte.min(code.len());
    let mut end = clamped;
    while end > 0 && !code.is_char_boundary(end) {
        end -= 1;
    }
    let before = &code[..end];
    let Some(ch) = before.chars().next_back() else { return false; };
    if ch == '.' || ch == ':' || ch == '>' {
        return true;
    }
    if ch.is_ascii_alphanumeric() || ch == '_' {
        let (_, prefix) = extract_word_prefix(code, end);
        return !prefix.is_empty();
    }
    false
}

fn map_completion_kind(kind: i64) -> (&'static str, i32) {
    match kind {
        2 | 3 | 4 => ("fn", 1),
        5 | 6 | 10 | 21 => ("var", 2),
        7 | 8 | 22 | 13 => ("cls", 3),
        9 => ("mod", 4),
        14 => ("kw", 5),
        _ => ("sym", 0),
    }
}

fn strip_snippet_markers(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                i += 2;
                while i < bytes.len() && bytes[i] != b':' && bytes[i] != b'}' {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b':' {
                    i += 1;
                    while i < bytes.len() && bytes[i] != b'}' {
                        out.push(bytes[i] as char);
                        i += 1;
                    }
                }
                if i < bytes.len() && bytes[i] == b'}' {
                    i += 1;
                }
                continue;
            }
            if i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                i += 2;
                continue;
            }
        }
        if let Some(ch) = raw[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Checks whether an LSP server binary or Python module is installed inside Termux.
pub fn is_server_installed(termux_env: &crate::termux_env::TermuxEnv, binary: &str) -> bool {
    #[cfg(target_os = "android")]
    {
        if termux_env.usr_dir.join("bin").join(binary).symlink_metadata().is_ok()
            || termux_env.home_dir.join(".local/bin").join(binary).symlink_metadata().is_ok()
        {
            return true;
        }
        if binary == "pylsp" {
            if let Ok(entries) = std::fs::read_dir(termux_env.usr_dir.join("lib")) {
                for ent in entries.flatten() {
                    if ent.file_name().to_string_lossy().starts_with("python")
                        && ent.path().join("site-packages/pylsp").is_dir()
                    {
                        return true;
                    }
                }
            }
        }
        false
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = termux_env;
        std::process::Command::new("which")
            .arg(binary)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}
