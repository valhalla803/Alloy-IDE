//! Full-storage file browser backend: list directories, create files/folders, rename, and delete.

use std::fs;
use std::path::{Path, PathBuf};

/// One row displayed in the File Manager directory listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntryInfo {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub subtitle: String,
    pub badge: String,
}

/// Lists directories first, then files (case-insensitive alphabetical) for `dir`.
pub fn list_directory(dir: &Path) -> Result<Vec<FileEntryInfo>, String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("Cannot read {}: {e}", dir.display()))?;
    let mut dirs = Vec::new();
    let mut files = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        // Follow symlinks when inspecting directory entries so symlinked folders open cleanly.
        let meta = match fs::metadata(&path).or_else(|_| entry.metadata()) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let is_dir = meta.is_dir();
        let item = FileEntryInfo {
            name: name.to_string(),
            path: path.to_string_lossy().into_owned(),
            is_dir,
            subtitle: if is_dir {
                "Folder".to_string()
            } else {
                format_bytes(meta.len())
            },
            badge: if is_dir {
                String::new()
            } else {
                extension_badge(name).to_string()
            },
        };
        if is_dir {
            dirs.push(item);
        } else {
            files.push(item);
        }
    }

    dirs.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    files.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    dirs.extend(files);
    Ok(dirs)
}

/// Creates a new empty file inside `dir` (rejects empty names or path separators).
pub fn create_file_in(dir: &Path, raw_name: &str) -> Result<PathBuf, String> {
    let name = validate_entry_name(raw_name)?;
    let target = dir.join(name);
    if target.exists() {
        return Err(format!("'{name}' already exists"));
    }
    fs::write(&target, "").map_err(|e| format!("Failed to create '{name}': {e}"))?;
    Ok(target)
}

/// Creates a new subdirectory inside `dir`.
pub fn create_folder_in(dir: &Path, raw_name: &str) -> Result<PathBuf, String> {
    let name = validate_entry_name(raw_name)?;
    let target = dir.join(name);
    if target.exists() {
        return Err(format!("'{name}' already exists"));
    }
    fs::create_dir(&target).map_err(|e| format!("Failed to create folder '{name}': {e}"))?;
    Ok(target)
}

/// Renames `old_path` to `new_name` within the same parent directory.
pub fn rename_entry(old_path: &Path, raw_new_name: &str) -> Result<PathBuf, String> {
    let new_name = validate_entry_name(raw_new_name)?;
    let Some(parent) = old_path.parent() else {
        return Err("Cannot rename root directory".to_string());
    };
    let target = parent.join(new_name);
    if target.exists() {
        return Err(format!("'{new_name}' already exists"));
    }
    fs::rename(old_path, &target).map_err(|e| format!("Rename failed: {e}"))?;
    Ok(target)
}

/// Deletes a file, symlink, or recursively removes a real directory (never traverses symlinks).
pub fn delete_entry(path: &Path) -> Result<String, String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("item")
        .to_string();
    let meta = fs::symlink_metadata(path).map_err(|e| format!("Cannot inspect '{name}': {e}"))?;
    if meta.file_type().is_dir() {
        fs::remove_dir_all(path).map_err(|e| format!("Failed to delete folder '{name}': {e}"))?;
    } else {
        fs::remove_file(path).map_err(|e| format!("Failed to delete '{name}': {e}"))?;
    }
    Ok(name)
}

/// Reads a UTF-8 text file for editing (rejects files > 2 MB or binary blobs).
pub fn read_text_file(path: &Path) -> Result<String, String> {
    let meta = fs::metadata(path).map_err(|e| format!("Cannot inspect file: {e}"))?;
    if meta.len() > 2 * 1024 * 1024 {
        return Err("File is larger than 2 MB".to_string());
    }
    let bytes = fs::read(path).map_err(|e| format!("Cannot read file: {e}"))?;
    if bytes.iter().take(4096).any(|&b| b == 0) {
        return Err("Binary files cannot be opened in the code editor".to_string());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn validate_entry_name(raw: &str) -> Result<&str, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err("Enter a valid name".to_string());
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\0') {
        return Err("Name cannot contain slashes".to_string());
    }
    Ok(trimmed)
}

fn extension_badge(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".py") {
        "PY"
    } else if lower.ends_with(".c") || lower.ends_with(".h") {
        "C"
    } else if lower.ends_with(".cpp") || lower.ends_with(".cc") || lower.ends_with(".hpp") {
        "CPP"
    } else if lower.ends_with(".rs") {
        "RS"
    } else if lower.ends_with(".json") {
        "JSON"
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "JS"
    } else if lower.ends_with(".txt") || lower.ends_with(".md") {
        "TXT"
    } else {
        ""
    }
}

fn format_bytes(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
    }
}
