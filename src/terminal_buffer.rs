//! Multi-tab terminal ring buffer with ANSI & semantic line colorization.

use std::sync::mpsc::Sender;

use slint::SharedString;

use crate::{TerminalLineItem, TerminalTabItem};

const MAX_TERMINAL_LINES: usize = 450;

pub const TERM_PLAIN: i32 = 0;
pub const TERM_CMD: i32 = 1;
pub const TERM_SUCCESS: i32 = 2;
pub const TERM_ERROR: i32 = 3;
pub const TERM_WARN: i32 = 4;
pub const TERM_STATUS: i32 = 5;
pub const TERM_DIM: i32 = 6;

#[derive(Debug, Clone)]
struct StyledLine {
    text: String,
    ansi_kind: Option<i32>,
}

/// Bounded UTF-8-safe terminal buffer storing styled lines for colorized rendering & plain Copy.
#[derive(Debug, Clone, Default)]
pub struct TerminalBuffer {
    lines: Vec<StyledLine>,
    active_ansi: Option<i32>,
}

impl TerminalBuffer {
    pub fn push_str(&mut self, text: &str) {
        if self.lines.is_empty() {
            self.lines.push(StyledLine { text: String::new(), ansi_kind: self.active_ansi });
        }
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\x1b' {
                if chars.peek() == Some(&'[') {
                    chars.next();
                    let mut seq = String::new();
                    while let Some(c) = chars.next() {
                        if ('@'..='~').contains(&c) {
                            if c == 'm' {
                                self.apply_sgr(&seq);
                            }
                            break;
                        }
                        seq.push(c);
                    }
                }
                continue;
            }
            match ch {
                '\r' if chars.peek() != Some(&'\n') => {
                    if let Some(last) = self.lines.last_mut() {
                        last.text.clear();
                    }
                }
                '\r' => {}
                '\n' => {
                    self.lines.push(StyledLine { text: String::new(), ansi_kind: self.active_ansi });
                }
                '\t' => {
                    if let Some(last) = self.lines.last_mut() {
                        last.text.push_str("    ");
                    }
                }
                c if !c.is_control() => {
                    if let Some(last) = self.lines.last_mut() {
                        if last.ansi_kind.is_none() && self.active_ansi.is_some() {
                            last.ansi_kind = self.active_ansi;
                        }
                        last.text.push(c);
                    }
                }
                _ => {}
            }
        }
        if self.lines.len() > MAX_TERMINAL_LINES {
            let excess = self.lines.len() - MAX_TERMINAL_LINES;
            self.lines.drain(..excess);
        }
    }

    fn apply_sgr(&mut self, seq: &str) {
        if seq.is_empty() || seq == "0" {
            self.active_ansi = None;
            return;
        }
        for part in seq.split(';') {
            match part {
                "0" | "39" => self.active_ansi = None,
                "31" | "91" => self.active_ansi = Some(TERM_ERROR),
                "32" | "92" => self.active_ansi = Some(TERM_SUCCESS),
                "33" | "93" => self.active_ansi = Some(TERM_WARN),
                "34" | "36" | "94" | "96" => self.active_ansi = Some(TERM_CMD),
                "35" | "95" => self.active_ansi = Some(TERM_STATUS),
                "2" | "90" => self.active_ansi = Some(TERM_DIM),
                _ => {}
            }
        }
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.active_ansi = None;
    }

    pub fn snapshot(&self) -> String {
        self.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
    }

    pub fn styled_lines(&self) -> Vec<TerminalLineItem> {
        self.lines
            .iter()
            .map(|l| TerminalLineItem {
                text: SharedString::from(l.text.as_str()),
                kind: classify_line(&l.text, l.ansi_kind),
            })
            .collect()
    }
}

fn classify_line(line: &str, ansi_kind: Option<i32>) -> i32 {
    let t = line.trim_start();
    if t.starts_with("$ ") || t == "$" {
        return TERM_CMD;
    }
    if t.starts_with("[Running ") || t.starts_with("[Exit") || t.starts_with("[Wait]")
        || t.starts_with("Alloy Termux Shell")
    {
        return TERM_STATUS;
    }
    if t == "^C" || t.starts_with("E:") || t.starts_with("Err:") || t.starts_with("[Error]")
        || t.contains("command not found") || t.contains("Permission denied")
        || t.contains("Traceback ") || t.contains("SyntaxError:") || t.contains("NameError:")
        || t.contains("TypeError:") || t.contains("error:") || t.contains("fatal:")
    {
        return TERM_ERROR;
    }
    if t.starts_with("W:") || t.starts_with("WARNING:") || t.contains("warning:") {
        return TERM_WARN;
    }
    if t.starts_with("Hit:") || t.starts_with("Get:") || t.starts_with("Fetched ")
        || t.starts_with("Setting up ") || t.starts_with("Unpacking ")
        || t.contains("is already the newest") || t.ends_with("... Done")
    {
        return TERM_SUCCESS;
    }
    if t.starts_with("Reading ") || t.starts_with("Building ") || t.starts_with("total ") {
        return TERM_DIM;
    }
    ansi_kind.unwrap_or(TERM_PLAIN)
}

/// Single Termux shell tab session.
#[derive(Debug)]
pub struct TerminalSession {
    pub id: i32,
    pub title: String,
    pub active_pid: Option<u32>,
    pub busy: bool,
    pub buffer: TerminalBuffer,
    pub stdin_tx: Option<Sender<String>>,
}

impl TerminalSession {
    pub fn new(id: i32) -> Self {
        Self {
            id,
            title: format!("Tab {id}"),
            active_pid: None,
            busy: false,
            buffer: TerminalBuffer::default(),
            stdin_tx: None,
        }
    }
}

/// Manages multiple concurrent Termux bash tabs.
#[derive(Debug)]
pub struct TerminalManager {
    pub tabs: Vec<TerminalSession>,
    pub active_tab_id: i32,
    next_tab_id: i32,
}

impl TerminalManager {
    pub fn new() -> Self {
        Self {
            tabs: vec![TerminalSession::new(1)],
            active_tab_id: 1,
            next_tab_id: 2,
        }
    }

    pub fn create_tab(&mut self) -> i32 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(TerminalSession::new(id));
        self.active_tab_id = id;
        id
    }

    pub fn active_mut(&mut self) -> Option<&mut TerminalSession> {
        self.tabs.iter_mut().find(|t| t.id == self.active_tab_id)
    }

    pub fn by_id_mut(&mut self, id: i32) -> Option<&mut TerminalSession> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn active_snapshot(&self) -> (String, Vec<TerminalLineItem>, bool, Vec<TerminalTabItem>) {
        let mut out = String::new();
        let mut lines = Vec::new();
        let mut busy = false;
        let items = self
            .tabs
            .iter()
            .map(|t| {
                let active = t.id == self.active_tab_id;
                if active {
                    out = t.buffer.snapshot();
                    lines = t.buffer.styled_lines();
                    busy = t.busy;
                }
                TerminalTabItem {
                    id: t.id,
                    title: SharedString::from(t.title.as_str()),
                    active,
                    busy: t.busy,
                }
            })
            .collect();
        (out, lines, busy, items)
    }
}
