//! Self-contained JSON theme configuration (`theme.json`) and live Slint `Theme` updater.

use std::fs;
use std::path::{Path, PathBuf};

use slint::{Color, ComponentHandle};

use crate::{MainWindow, Theme};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorTheme {
    pub background: String,
    pub surface: String,
    pub elevated: String,
    pub gutter: String,
    pub border: String,
    pub foreground: String,
    pub muted: String,
    pub accent: String,
    pub keyword: String,
    pub string: String,
    pub comment: String,
    pub number: String,
    pub function: String,
    pub builtin: String,
    pub operator: String,
    pub json_key: String,
}

impl Default for EditorTheme {
    fn default() -> Self {
        Self {
            background: "#131620".into(), surface: "#1a1e2b".into(), elevated: "#23293a".into(),
            gutter: "#151924".into(), border: "#2a3147".into(), foreground: "#e4e8f5".into(),
            muted: "#626c8a".into(), accent: "#7aa2f7".into(), keyword: "#bb9af7".into(),
            string: "#9ece6a".into(), comment: "#626c8a".into(), number: "#ff9e64".into(),
            function: "#7aa2f7".into(), builtin: "#2ac3de".into(), operator: "#89ddff".into(),
            json_key: "#7dcfff".into(),
        }
    }
}

pub fn theme_file_path(workspace_root: &Path) -> PathBuf {
    workspace_root.join("theme.json")
}

pub fn load_or_create_theme(workspace_root: &Path) -> EditorTheme {
    let path = theme_file_path(workspace_root);
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(parsed) = parse_theme_json(&raw) {
            return parsed;
        }
    }
    let theme = EditorTheme::default();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(&path, format_theme_json(&theme));
    theme
}

pub fn load_theme_json(path: &Path) -> String {
    if let Ok(raw) = fs::read_to_string(path) {
        if !raw.trim().is_empty() {
            return raw;
        }
    }
    let json = format_theme_json(&EditorTheme::default());
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, &json);
    json
}

pub fn save_theme(path: &Path, raw_json: &str) -> Result<EditorTheme, String> {
    let parsed = parse_theme_json(raw_json)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create theme dir: {e}"))?;
    }
    fs::write(path, raw_json).map_err(|e| format!("Failed to write theme.json: {e}"))?;
    Ok(parsed)
}

pub fn apply_theme_to_window(window: &MainWindow, t: &EditorTheme) {
    let g = window.global::<Theme>();
    if let Some(c) = parse_hex(&t.background) { g.set_bg_base(c); }
    if let Some(c) = parse_hex(&t.surface) { g.set_bg_surface(c); }
    if let Some(c) = parse_hex(&t.elevated) { g.set_bg_elevated(c); }
    if let Some(c) = parse_hex(&t.gutter) { g.set_bg_gutter(c); }
    if let Some(c) = parse_hex(&t.border) { g.set_border_subtle(c); }
    if let Some(c) = parse_hex(&t.foreground) { g.set_text_primary(c); g.set_syn_plain(c); }
    if let Some(c) = parse_hex(&t.muted) { g.set_text_muted(c); }
    if let Some(c) = parse_hex(&t.accent) { g.set_accent_blue(c); }
    if let Some(c) = parse_hex(&t.keyword) { g.set_syn_keyword(c); }
    if let Some(c) = parse_hex(&t.string) { g.set_syn_string(c); }
    if let Some(c) = parse_hex(&t.comment) { g.set_syn_comment(c); }
    if let Some(c) = parse_hex(&t.number) { g.set_syn_number(c); }
    if let Some(c) = parse_hex(&t.function) { g.set_syn_function(c); }
    if let Some(c) = parse_hex(&t.builtin) { g.set_syn_builtin(c); }
    if let Some(c) = parse_hex(&t.operator) { g.set_syn_operator(c); }
    if let Some(c) = parse_hex(&t.json_key) { g.set_syn_key(c); }
}

pub fn format_theme_json(t: &EditorTheme) -> String {
    format!(
        "{{\n  \"background\": \"{}\",\n  \"surface\": \"{}\",\n  \"elevated\": \"{}\",\n  \"gutter\": \"{}\",\n  \"border\": \"{}\",\n  \"foreground\": \"{}\",\n  \"muted\": \"{}\",\n  \"accent\": \"{}\",\n  \"keyword\": \"{}\",\n  \"string\": \"{}\",\n  \"comment\": \"{}\",\n  \"number\": \"{}\",\n  \"function\": \"{}\",\n  \"builtin\": \"{}\",\n  \"operator\": \"{}\",\n  \"json_key\": \"{}\"\n}}\n",
        t.background, t.surface, t.elevated, t.gutter, t.border, t.foreground,
        t.muted, t.accent, t.keyword, t.string, t.comment, t.number,
        t.function, t.builtin, t.operator, t.json_key
    )
}

fn parse_theme_json(raw: &str) -> Result<EditorTheme, String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return Err("Invalid theme.json: expected JSON object".into());
    }
    let mut t = EditorTheme::default();
    for entry in trimmed[1..trimmed.len() - 1].split(',') {
        let entry = entry.trim();
        if entry.is_empty() { continue; }
        let Some((k_raw, v_raw)) = entry.split_once(':') else {
            return Err("Invalid theme.json: expected \"key\": \"#rrggbb\"".into());
        };
        let (key, val) = (unquote(k_raw)?, unquote(v_raw)?);
        if parse_hex(val).is_none() {
            return Err(format!("Invalid hex color for \"{key}\": {val}"));
        }
        match key {
            "background" | "editor_bg" => t.background = val.into(),
            "surface" => t.surface = val.into(), "elevated" => t.elevated = val.into(),
            "gutter" => t.gutter = val.into(), "border" => t.border = val.into(),
            "foreground" => t.foreground = val.into(), "muted" => t.muted = val.into(),
            "accent" => t.accent = val.into(), "keyword" => t.keyword = val.into(),
            "string" => t.string = val.into(), "comment" => t.comment = val.into(),
            "number" => t.number = val.into(), "function" => t.function = val.into(),
            "builtin" => t.builtin = val.into(), "operator" => t.operator = val.into(),
            "json_key" => t.json_key = val.into(), _ => {}
        }
    }
    Ok(t)
}

fn unquote(s: &str) -> Result<&str, String> {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') { Ok(&t[1..t.len() - 1]) }
    else { Err(format!("Expected quoted JSON string, got: {t}")) }
}

fn parse_hex(hex: &str) -> Option<Color> {
    let h = hex.strip_prefix('#')?;
    let (r, g, b) = (u8::from_str_radix(h.get(0..2)?, 16).ok()?, u8::from_str_radix(h.get(2..4)?, 16).ok()?, u8::from_str_radix(h.get(4..6)?, 16).ok()?);
    let a = match h.len() { 6 => 255, 8 => u8::from_str_radix(h.get(6..8)?, 16).ok()?, _ => return None };
    Some(Color::from_argb_u8(a, r, g, b))
}
