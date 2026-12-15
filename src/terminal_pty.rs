//! Unix PTY allocation, controlling-terminal setup, SIGWINCH resize, and raw key decoding helpers.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::os::unix::io::FromRawFd;
#[cfg(unix)]
use std::os::unix::process::CommandExt;

/// Spawned shell process attached to a real Unix PTY (or pipe fallback on non-Unix).
pub struct PtyProcess {
    pub child: Child,
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub master_fd: Option<i32>,
}

/// Spawns `cmd` attached to a freshly allocated Unix PTY with `rows x cols` dimensions.
#[cfg(unix)]
pub fn spawn_in_pty(cmd: &mut Command, rows: u16, cols: u16) -> Result<PtyProcess, String> {
    let master_fd = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) };
    if master_fd < 0 {
        return Err("posix_openpt failed".to_string());
    }
    if unsafe { libc::grantpt(master_fd) } != 0 || unsafe { libc::unlockpt(master_fd) } != 0 {
        unsafe { libc::close(master_fd); }
        return Err("grantpt/unlockpt failed".to_string());
    }
    let slave_name = unsafe { libc::ptsname(master_fd) };
    if slave_name.is_null() {
        unsafe { libc::close(master_fd); }
        return Err("ptsname returned null".to_string());
    }
    let slave_fd = unsafe { libc::open(slave_name, libc::O_RDWR | libc::O_NOCTTY) };
    if slave_fd < 0 {
        unsafe { libc::close(master_fd); }
        return Err("failed to open PTY slave".to_string());
    }

    resize_pty_fd(master_fd, rows, cols);
    disable_initial_echo(slave_fd);

    cmd.stdin(Stdio::inherit()).stdout(Stdio::inherit()).stderr(Stdio::inherit());
    unsafe {
        cmd.pre_exec(move || {
            libc::setsid();
            let _ = libc::ioctl(slave_fd, libc::TIOCSCTTY as _, 0);
            libc::dup2(slave_fd, 0);
            libc::dup2(slave_fd, 1);
            libc::dup2(slave_fd, 2);
            if slave_fd > 2 { libc::close(slave_fd); }
            if master_fd > 2 { libc::close(master_fd); }
            Ok(())
        });
    }

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            unsafe {
                libc::close(slave_fd);
                libc::close(master_fd);
            }
            return Err(format!("{err}"));
        }
    };
    unsafe { libc::close(slave_fd); }

    let write_fd = unsafe { libc::dup(master_fd) };
    let ctrl_fd = unsafe { libc::dup(master_fd) };
    if write_fd < 0 || ctrl_fd < 0 {
        if write_fd >= 0 { unsafe { libc::close(write_fd); } }
        if ctrl_fd >= 0 { unsafe { libc::close(ctrl_fd); } }
        unsafe { libc::close(master_fd); }
        return Err("dup(master_fd) failed".to_string());
    }

    let reader = unsafe { File::from_raw_fd(master_fd) };
    let writer = unsafe { File::from_raw_fd(write_fd) };
    Ok(PtyProcess {
        child,
        reader: Box::new(reader),
        writer: Box::new(writer),
        master_fd: Some(ctrl_fd),
    })
}

#[cfg(unix)]
fn disable_initial_echo(slave_fd: i32) {
    let mut tios = std::mem::MaybeUninit::<libc::termios>::zeroed();
    if unsafe { libc::tcgetattr(slave_fd, tios.as_mut_ptr()) } == 0 {
        let mut tios = unsafe { tios.assume_init() };
        tios.c_lflag &= !libc::ECHO;
        unsafe { libc::tcsetattr(slave_fd, libc::TCSANOW, &tios); }
    }
}

/// Updates the PTY window dimensions and notifies the foreground process group via SIGWINCH.
#[cfg(unix)]
pub fn resize_pty_fd(fd: i32, rows: u16, cols: u16) {
    if fd < 0 { return; }
    let ws = libc::winsize {
        ws_row: rows.max(6),
        ws_col: cols.max(20),
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    unsafe { libc::ioctl(fd, libc::TIOCSWINSZ as _, &ws); }
}

/// Closes a duplicated PTY control file descriptor safely.
#[cfg(unix)]
pub fn close_pty_fd(fd: i32) {
    if fd >= 0 { unsafe { libc::close(fd); } }
}

/// Decodes named TUI key tokens (`ESC`, `TAB`, `UP`, `CTRL:X`, `BS`, `ENT`) into raw VT100 bytes.
pub fn decode_raw_key(key: &str) -> Vec<u8> {
    if let Some(rest) = key.strip_prefix("CTRL:") {
        if let Some(ch) = rest.chars().next() {
            let up = ch.to_ascii_uppercase() as u8;
            if (b'@'..=b'_').contains(&up) { return vec![up - b'@']; }
        }
        return Vec::new();
    }
    match key {
        "ESC" => vec![0x1b],
        "TAB" => vec![b'\t'],
        "UP" => b"\x1b[A".to_vec(),
        "DOWN" => b"\x1b[B".to_vec(),
        "RIGHT" => b"\x1b[C".to_vec(),
        "LEFT" => b"\x1b[D".to_vec(),
        "HOME" => b"\x1b[H".to_vec(),
        "END" => b"\x1b[F".to_vec(),
        "BS" => vec![0x7f],
        "ENT" => vec![b'\r'],
        other => other.as_bytes().to_vec(),
    }
}

/// Builds the language-appropriate shell command for 1-tap `Run`.
pub fn build_run_command(host_path: &Path, guest_dir: &str, guest_file: &str) -> String {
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

/// Terminates a PTY session's process group cleanly (`SIGTERM` then `SIGKILL`).
pub fn kill_process_group(pid: u32) {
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

#[cfg(not(unix))]
pub fn spawn_in_pty(cmd: &mut Command, _rows: u16, _cols: u16) -> Result<PtyProcess, String> {
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("{e}"))?;
    let reader = child.stdout.take().ok_or_else(|| "missing stdout".to_string())?;
    let writer = child.stdin.take().ok_or_else(|| "missing stdin".to_string())?;
    Ok(PtyProcess { child, reader: Box::new(reader), writer: Box::new(writer), master_fd: None })
}

#[cfg(not(unix))]
pub fn resize_pty_fd(_fd: i32, _rows: u16, _cols: u16) {}

#[cfg(not(unix))]
pub fn close_pty_fd(_fd: i32) {}
