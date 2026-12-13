//! Embedded Termux bootstrap + proot runtime environment manager for Alloy IDE.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};

use zip::ZipArchive;

pub const TERMUX_PREFIX_GUEST: &str = "/data/data/com.termux/files/usr";
pub const TERMUX_HOME_GUEST: &str = "/data/data/com.termux/files/home";

const PROOT_ZIP_NAME: &str = "termux-proot.zip";
const BOOTSTRAP_ZIP_NAME: &str = "termux-bootstrap.zip";
const READY_MARKER_NAME: &str = ".ready_v3";
const SYMLINK_DELIM: char = '\u{2190}';

/// Paths and helpers for the embedded Termux rootfs + proot engine.
#[derive(Debug, Clone)]
pub struct TermuxEnv {
    pub root_dir: PathBuf,
    pub usr_dir: PathBuf,
    pub home_dir: PathBuf,
    pub proot_dir: PathBuf,
    pub staging_dir: PathBuf,
    pub ready_marker: PathBuf,
}

impl TermuxEnv {
    pub fn from_base_dir(files_dir: &Path) -> Self {
        let root_dir = files_dir.join("termux");
        let usr_dir = root_dir.join("usr");
        let proot_dir = root_dir.join("proot");
        let home_dir = files_dir.join("home");
        let staging_dir = files_dir.join(".staging_zips");
        let ready_marker = root_dir.join(READY_MARKER_NAME);
        Self {
            root_dir,
            usr_dir,
            home_dir,
            proot_dir,
            staging_dir,
            ready_marker,
        }
    }

    /// Returns true when Termux bootstrap and proot are already extracted on disk.
    pub fn is_ready(&self) -> bool {
        #[cfg(target_os = "android")]
        {
            self.ready_marker.is_file()
                && self.usr_dir.join("bin/bash").is_file()
                && self.proot_dir.join("bin/proot").is_file()
        }
        #[cfg(not(target_os = "android"))]
        {
            true
        }
    }

    /// Copies raw zip assets from the APK to internal storage on first boot only.
    #[cfg(target_os = "android")]
    pub fn stage_assets_from_apk(&self, app: &slint::android::AndroidApp) -> Result<(), String> {
        let _ = fs::create_dir_all(&self.home_dir);
        if self.is_ready() {
            return Ok(());
        }
        fs::create_dir_all(&self.staging_dir)
            .map_err(|e| format!("Failed to create staging dir: {e}"))?;

        stage_single_asset(app, c"termux-proot.zip", &self.staging_dir.join(PROOT_ZIP_NAME))?;
        stage_single_asset(app, c"termux-bootstrap.zip", &self.staging_dir.join(BOOTSTRAP_ZIP_NAME))?;
        Ok(())
    }

    /// Extracts proot and Termux bootstrap in a background thread, reporting progress text.
    pub fn ensure_installed<F>(&self, mut on_progress: F) -> Result<(), String>
    where
        F: FnMut(&str),
    {
        let _ = fs::create_dir_all(&self.home_dir);

        #[cfg(not(target_os = "android"))]
        {
            on_progress("Desktop mode: using system /bin/bash.\n");
            return Ok(());
        }

        #[cfg(target_os = "android")]
        {
            if self.is_ready() {
                self.ensure_runtime_configs()?;
                return Ok(());
            }

            let proot_zip = self.staging_dir.join(PROOT_ZIP_NAME);
            let boot_zip = self.staging_dir.join(BOOTSTRAP_ZIP_NAME);
            if !proot_zip.is_file() || !boot_zip.is_file() {
                return Err(
                    "Termux assets missing from APK. Run scripts/fetch_termux_assets.py before building."
                        .to_string(),
                );
            }

            on_progress("[Setup] Installing proot engine...\n");
            let _ = fs::remove_dir_all(&self.proot_dir);
            fs::create_dir_all(&self.proot_dir)
                .map_err(|e| format!("Failed to create proot dir: {e}"))?;
            extract_zip_with_symlinks(&proot_zip, &self.proot_dir, |_| {})?;

            on_progress("[Setup] Extracting Termux ARM64 environment (first launch only)...\n");
            let _ = fs::remove_dir_all(&self.usr_dir);
            fs::create_dir_all(&self.usr_dir)
                .map_err(|e| format!("Failed to create usr dir: {e}"))?;
            let mut last_bucket = 0usize;
            extract_zip_with_symlinks(&boot_zip, &self.usr_dir, |pct| {
                let bucket = (pct / 10) * 10;
                if bucket > last_bucket && bucket <= 100 {
                    last_bucket = bucket;
                    on_progress(&format!("[Setup] Extracting Termux... {bucket}%\n"));
                }
            })?;

            on_progress("[Setup] Configuring DNS, shell, and permissions...\n");
            self.ensure_runtime_configs()?;

            fs::write(&self.ready_marker, "termux-v2-ok\n")
                .map_err(|e| format!("Failed to write ready marker: {e}"))?;
            let _ = fs::remove_dir_all(&self.staging_dir);
            on_progress("[Setup] Termux environment ready!\n");
            Ok(())
        }
    }

    fn ensure_runtime_configs(&self) -> Result<(), String> {
        let tmp_dir = self.usr_dir.join("tmp");
        let _ = fs::create_dir_all(&tmp_dir);
        let _ = fs::create_dir_all(self.root_dir.join("cache/apt/archives/partial"));
        let _ = fs::create_dir_all(self.root_dir.join("files/usr"));
        let _ = fs::create_dir_all(self.root_dir.join("files/home"));
        let etc_dir = self.usr_dir.join("etc");
        let _ = fs::create_dir_all(&etc_dir);

        let resolv = etc_dir.join("resolv.conf");
        if !resolv.is_file() {
            let _ = fs::write(&resolv, "nameserver 8.8.8.8\nnameserver 1.1.1.1\n");
        }

        let apt_dir = etc_dir.join("apt");
        let _ = fs::create_dir_all(&apt_dir);
        let _ = fs::write(
            apt_dir.join("sources.list"),
            "deb [trusted=yes] https://packages-cf.termux.dev/apt/termux-main stable main\n",
        );

        let bashrc = self.home_dir.join(".bashrc");
        if !bashrc.is_file() {
            let _ = fs::write(
                &bashrc,
                "export LANG=en_US.UTF-8\nexport TERM=xterm-256color\n",
            );
        }
        Ok(())
    }

    /// Maps an Android host path to its corresponding path inside the Termux proot guest.
    pub fn map_host_path_to_guest(&self, host_path: &Path) -> String {
        #[cfg(not(target_os = "android"))]
        {
            return host_path.to_string_lossy().to_string();
        }

        #[cfg(target_os = "android")]
        {
            if let Ok(rel) = host_path.strip_prefix(&self.home_dir) {
                return join_guest_path(TERMUX_HOME_GUEST, rel);
            }
            if let Ok(rel) = host_path.strip_prefix("/storage/emulated/0") {
                return join_guest_path("/sdcard", rel);
            }
            if let Ok(rel) = host_path.strip_prefix(&self.usr_dir) {
                return join_guest_path(TERMUX_PREFIX_GUEST, rel);
            }
            TERMUX_HOME_GUEST.to_string()
        }
    }

    /// Builds a `Command` that executes `/data/data/com.termux/files/usr/bin/bash` via proot.
    /// Never passes `-0` so `pkg` and `apt` run under the real non-root app UID.
    pub fn build_shell_command(&self, guest_cwd: &str) -> Command {
        #[cfg(not(target_os = "android"))]
        {
            let mut cmd = Command::new("/bin/bash");
            cmd.current_dir(guest_cwd);
            cmd
        }

        #[cfg(target_os = "android")]
        {
            let proot_bin = self.proot_dir.join("bin/proot");
            let proot_lib = self.proot_dir.join("lib");
            let usr_lib = self.usr_dir.join("lib");
            let usr_tmp = self.usr_dir.join("tmp");
            let loader = self.proot_dir.join("libexec/proot/loader");
            let loader32 = self.proot_dir.join("libexec/proot/loader32");

            let mut cmd = Command::new(&proot_bin);
            cmd.env_clear();
            cmd.env(
                "LD_LIBRARY_PATH",
                format!("{}:{}:/system/lib64", proot_lib.display(), usr_lib.display()),
            );
            cmd.env("PROOT_TMP_DIR", &usr_tmp);
            cmd.env("PROOT_NO_SECCOMP", "1");
            if loader.is_file() {
                cmd.env("PROOT_LOADER", &loader);
            }
            if loader32.is_file() {
                cmd.env("PROOT_LOADER_32", &loader32);
            }

            cmd.arg("--link2symlink")
                .arg("-b")
                .arg(format!("{}:/data/data/com.termux", self.root_dir.display()))
                .arg("-b")
                .arg(format!("{}:{TERMUX_PREFIX_GUEST}", self.usr_dir.display()))
                .arg("-b")
                .arg(format!("{}:{TERMUX_HOME_GUEST}", self.home_dir.display()))
                .arg("-b")
                .arg("/storage/emulated/0:/sdcard")
                .arg("-w")
                .arg(guest_cwd)
                .arg(format!("{TERMUX_PREFIX_GUEST}/bin/env"))
                .arg("-i")
                .arg(format!("HOME={TERMUX_HOME_GUEST}"))
                .arg(format!("PREFIX={TERMUX_PREFIX_GUEST}"))
                .arg(format!("TMPDIR={TERMUX_PREFIX_GUEST}/tmp"))
                .arg(format!("PATH={TERMUX_PREFIX_GUEST}/bin:/system/bin"))
                .arg(format!("LD_LIBRARY_PATH={TERMUX_PREFIX_GUEST}/lib"))
                .arg("TERM=xterm-256color")
                .arg("LANG=en_US.UTF-8")
                .arg(format!("SSL_CERT_FILE={TERMUX_PREFIX_GUEST}/etc/tls/cert.pem"))
                .arg(format!("CURL_CA_BUNDLE={TERMUX_PREFIX_GUEST}/etc/tls/cert.pem"))
                .arg(format!("{TERMUX_PREFIX_GUEST}/bin/bash"))
                .arg("--noprofile")
                .arg("--norc");
            cmd
        }
    }
}

#[cfg(target_os = "android")]
fn stage_single_asset(
    app: &slint::android::AndroidApp,
    asset_name: &std::ffi::CStr,
    dest: &Path,
) -> Result<(), String> {
    if dest.is_file() && dest.metadata().map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(());
    }
    let assets = app.asset_manager();
    let mut asset = assets
        .open(asset_name)
        .ok_or_else(|| format!("APK asset not found: {}", asset_name.to_string_lossy()))?;
    let mut out = File::create(dest)
        .map_err(|e| format!("Failed to create {}: {e}", dest.display()))?;
    io::copy(&mut asset, &mut out)
        .map_err(|e| format!("Failed to copy {}: {e}", asset_name.to_string_lossy()))?;
    Ok(())
}

#[cfg(target_os = "android")]
fn join_guest_path(base: &str, rel: &Path) -> String {
    let rel_str = rel.to_string_lossy();
    let trimmed = rel_str.trim_start_matches('/');
    if trimmed.is_empty() {
        base.to_string()
    } else {
        format!("{base}/{trimmed}")
    }
}

/// Extracts a Termux zip archive into `dest_dir`, applying `SYMLINKS.txt` and executable bits.
pub fn extract_zip_with_symlinks<F>(
    zip_path: &Path,
    dest_dir: &Path,
    mut on_percent: F,
) -> Result<(), String>
where
    F: FnMut(usize),
{
    let file = File::open(zip_path)
        .map_err(|e| format!("Failed to open {}: {e}", zip_path.display()))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| format!("Invalid zip {}: {e}", zip_path.display()))?;

    let total = archive.len().max(1);
    let mut symlinks_raw = String::new();

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Zip read error at index {i}: {e}"))?;
        let Some(rel_path) = entry.enclosed_name() else {
            continue;
        };

        if rel_path == Path::new("SYMLINKS.txt") {
            io::Read::read_to_string(&mut entry, &mut symlinks_raw)
                .map_err(|e| format!("Failed to read SYMLINKS.txt: {e}"))?;
            continue;
        }

        let out_path = dest_dir.join(&rel_path);
        if entry.is_dir() {
            fs::create_dir_all(&out_path)
                .map_err(|e| format!("Failed to create dir {}: {e}", out_path.display()))?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create parent {}: {e}", parent.display()))?;
            }
            let mut out_file = File::create(&out_path)
                .map_err(|e| format!("Failed to create file {}: {e}", out_path.display()))?;
            io::copy(&mut entry, &mut out_file)
                .map_err(|e| format!("Failed to extract {}: {e}", out_path.display()))?;
            apply_unix_mode(&rel_path, &out_path);
        }

        on_percent(((i + 1) * 100) / total);
    }

    apply_symlinks_txt(dest_dir, &symlinks_raw)?;
    Ok(())
}

fn apply_symlinks_txt(dest_dir: &Path, content: &str) -> Result<(), String> {
    #[cfg(not(unix))]
    {
        let _ = (dest_dir, content);
        return Ok(());
    }

    #[cfg(unix)]
    {
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some((target, link_rel)) = trimmed.split_once(SYMLINK_DELIM) else {
                continue;
            };
            let rel = link_rel.trim_start_matches("./").trim_start_matches('/');
            if rel.is_empty() || rel.contains("..") {
                continue;
            }
            let link_path = dest_dir.join(rel);
            if let Some(parent) = link_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::remove_file(&link_path);
            let _ = symlink(target, &link_path);
        }
        Ok(())
    }
}

fn apply_unix_mode(rel_path: &Path, full_path: &Path) {
    #[cfg(not(unix))]
    {
        let _ = (rel_path, full_path);
    }

    #[cfg(unix)]
    {
        let rel = rel_path.to_string_lossy();
        let is_exec = rel.starts_with("bin/")
            || rel.starts_with("libexec/")
            || rel.starts_with("lib/apt/methods/")
            || rel.starts_with("lib/dpkg/")
            || rel.ends_with(".so")
            || rel.contains(".so.");
        let mode = if is_exec { 0o755 } else { 0o644 };
        let _ = fs::set_permissions(full_path, fs::Permissions::from_mode(mode));
    }
}
