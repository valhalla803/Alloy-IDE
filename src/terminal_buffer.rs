//! Multi-tab terminal ring buffer with ANSI scrollback and VT100 alternate-screen TUI emulation.

use std::sync::mpsc::Sender;

use slint::SharedString;

use crate::terminal_pty::close_pty_fd;
use crate::{TerminalLineItem, TerminalTabItem};

const MAX_TERMINAL_LINES: usize = 450;
pub const DEFAULT_PTY_ROWS: u16 = 24;
pub const DEFAULT_PTY_COLS: u16 = 54;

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

/// Bounded UTF-8-safe terminal buffer combining scrollback lines and a live `vt100` TUI screen.
pub struct TerminalBuffer {
    lines: Vec<StyledLine>,
    active_ansi: Option<i32>,
    vt: vt100::Parser,
    rows: u16,
    cols: u16,
}

impl std::fmt::Debug for TerminalBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalBuffer")
            .field("lines", &self.lines.len())
            .field("tui", &self.is_tui_mode())
            .field("size", &(self.rows, self.cols))
            .finish()
    }
}

impl Default for TerminalBuffer {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            active_ansi: None,
            vt: vt100::Parser::new(DEFAULT_PTY_ROWS, DEFAULT_PTY_COLS, 0),
            rows: DEFAULT_PTY_ROWS,
            cols: DEFAULT_PTY_COLS,
        }
    }
}

impl TerminalBuffer {
    pub fn is_tui_mode(&self) -> bool {
        self.vt.screen().alternate_screen()
    }

    pub fn resize_vt(&mut self, rows: u16, cols: u16) {
        self.rows = rows.max(6);
        self.cols = cols.max(20);
        self.vt.set_size(self.rows, self.cols);
    }

    /// Feeds raw PTY output bytes into the VT100 state machine and appends non-TUI text to scrollback.
    pub fn push_pty_bytes(&mut self, bytes: &[u8]) {
        let was_tui = self.is_tui_mode();
        self.vt.process(bytes);
        let is_tui = self.is_tui_mode();
        if !was_tui && !is_tui {
            let text = String::from_utf8_lossy(bytes);
            self.push_str(&text);
        }
    }

    pub fn push_str(&mut self, text: &str) {
        if self.lines.is_empty() {
            self.lines.push(StyledLine { text: String::new(), ansi_kind: self.active_ansi });
        }
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\x1b' {
                match chars.peek().copied() {
                    Some('[') => {
                        chars.next();
                        let mut seq = String::new();
                        while let Some(c) = chars.next() {
                            if ('@'..='~').contains(&c) {
                                match c {
                                    'm' => self.apply_sgr(&seq),
                                    'J' if seq == "2" || seq == "3" => self.lines.clear(),
                                    'K' => {
                                        if let Some(last) = self.lines.last_mut() {
                                            if seq.is_empty() || seq == "0" || seq == "2" {
                                                last.text.clear();
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                                break;
                            }
                            seq.push(c);
                        }
                    }
                    Some(']') => {
                        chars.next();
                        while let Some(c) = chars.next() {
                            if c == '\x07' { break; }
                            if c == '\x1b' && chars.peek() == Some(&'\\') {
                                chars.next();
                                break;
                            }
                        }
                    }
                    Some(_) => { chars.next(); }
                    None => {}
                }
                if self.lines.is_empty() {
                    self.lines.push(StyledLine { text: String::new(), ansi_kind: self.active_ansi });
                }
                continue;
            }
            match ch {
                '\r' if chars.peek() != Some(&'\n') => {
                    if let Some(last) = self.lines.last_mut() { last.text.clear(); }
                }
                '\r' => {}
                '\n' => {
                    self.lines.push(StyledLine { text: String::new(), ansi_kind: self.active_ansi });
                }
                '\x08' => {
                    if let Some(last) = self.lines.last_mut() { last.text.pop(); }
                }
                '\t' => {
                    if let Some(last) = self.lines.last_mut() { last.text.push_str("    "); }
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
        self.vt = vt100::Parser::new(self.rows, self.cols, 0);
    }

    pub fn snapshot(&self) -> String {
        if self.is_tui_mode() {
            return self.vt.screen().contents();
        }
        self.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
    }

    pub fn styled_lines(&self) -> Vec<TerminalLineItem> {
        if self.is_tui_mode() {
            return self.render_tui_lines();
        }
        self.lines
            .iter()
            .map(|l| TerminalLineItem {
                text: SharedString::from(l.text.as_str()),
                kind: classify_line(&l.text, l.ansi_kind),
            })
            .collect()
    }

    fn render_tui_lines(&self) -> Vec<TerminalLineItem> {
        let screen = self.vt.screen();
        let (rows, cols) = screen.size();
        let (cur_r, cur_c) = screen.cursor_position();
        let show_cursor = !screen.hide_cursor();
        let mut out = Vec::with_capacity(rows as usize);

        for r in 0..rows {
            let mut row_text = String::with_capacity(cols as usize + 4);
            let mut inverse_cells = 0usize;
            let mut non_space_cells = 0usize;
            let mut row_color = TERM_PLAIN;

            for c in 0..cols {
                let is_cur = show_cursor && r == cur_r && c == cur_c;
                if let Some(cell) = screen.cell(r, c) {
                    if cell.is_wide_continuation() { continue; }
                    let txt = cell.contents();
                    if cell.inverse() { inverse_cells += 1; }
                    if !txt.is_empty() && txt != " " {
                        non_space_cells += 1;
                        if row_color == TERM_PLAIN {
                            row_color = map_vt_color(cell.fgcolor());
                        }
                    }
                    if is_cur {
                        row_text.push(if txt.is_empty() || txt == " " { '\u{2588}' } else { '\u{258C}' });
                        if !txt.is_empty() && txt != " " { row_text.push_str(&txt); }
                    } else if txt.is_empty() {
                        row_text.push(' ');
                    } else {
                        row_text.push_str(&txt);
                    }
                } else {
                    row_text.push(if is_cur { '\u{2588}' } else { ' ' });
                }
            }
            let trimmed = row_text.trim_end();
            let kind = if inverse_cells >= 4 && inverse_cells * 2 >= non_space_cells.max(4) {
                TERM_CMD
            } else {
                row_color
            };
            out.push(TerminalLineItem { text: SharedString::from(trimmed), kind });
        }
        out
    }
}

fn map_vt_color(color: vt100::Color) -> i32 {
    match color {
        vt100::Color::Idx(1 | 9) => TERM_ERROR,
        vt100::Color::Idx(2 | 10) => TERM_SUCCESS,
        vt100::Color::Idx(3 | 11) => TERM_WARN,
        vt100::Color::Idx(4 | 6 | 12 | 14) => TERM_CMD,
        vt100::Color::Idx(5 | 13) => TERM_STATUS,
        vt100::Color::Idx(8) => TERM_DIM,
        _ => TERM_PLAIN,
    }
}

fn classify_line(line: &str, ansi_kind: Option<i32>) -> i32 {
    let t = line.trim_start();
    if t.starts_with("$ ") || t == "$" { return TERM_CMD; }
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
    if t.starts_with("W:") || t.starts_with("WARNING:") || t.contains("warning:") { return TERM_WARN; }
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
    pub pty_master_fd: Option<i32>,
    pub rows: u16,
    pub cols: u16,
    pub busy: bool,
    pub buffer: TerminalBuffer,
    pub stdin_tx: Option<Sender<Vec<u8>>>,
}

impl TerminalSession {
    pub fn new(id: i32) -> Self {
        Self {
            id,
            title: format!("Tab {id}"),
            active_pid: None,
            pty_master_fd: None,
            rows: DEFAULT_PTY_ROWS,
            cols: DEFAULT_PTY_COLS,
            busy: false,
            buffer: TerminalBuffer::default(),
            stdin_tx: None,
        }
    }

    pub fn close_master_fd(&mut self) {
        if let Some(fd) = self.pty_master_fd.take() {
            close_pty_fd(fd);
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
        Self { tabs: vec![TerminalSession::new(1)], active_tab_id: 1, next_tab_id: 2 }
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

    pub fn active_snapshot(&self) -> (String, Vec<TerminalLineItem>, bool, bool, Vec<TerminalTabItem>) {
        let mut out = String::new();
        let mut lines = Vec::new();
        let mut busy = false;
        let mut tui_mode = false;
        let items = self
            .tabs
            .iter()
            .map(|t| {
                let active = t.id == self.active_tab_id;
                if active {
                    out = t.buffer.snapshot();
                    lines = t.buffer.styled_lines();
                    busy = t.busy;
                    tui_mode = t.buffer.is_tui_mode();
                }
                TerminalTabItem {
                    id: t.id,
                    title: SharedString::from(t.title.as_str()),
                    active,
                    busy: t.busy,
                }
            })
            .collect();
        (out, lines, busy, tui_mode, items)
    }
}
