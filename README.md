<div align="center">

<img src="android/res/mipmap-xxxhdpi/ic_launcher.png" alt="Alloy IDE" width="112" height="112" />

# Alloy IDE

**Native Android mobile IDE powered by Rust, Slint, and an embedded Termux Linux environment.**

<p>
  <a href="https://github.com/valhalla803/Alloy-IDE/blob/main/LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0-0288D1?style=for-the-badge" alt="License: GPL-3.0" /></a>
  <img src="https://img.shields.io/badge/Rust-2024-F74C00?style=for-the-badge&logo=rust&logoColor=white" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/Slint-1.19-29B6F6?style=for-the-badge" alt="Slint 1.19" />
  <img src="https://img.shields.io/badge/Android-aarch64-3DDC84?style=for-the-badge&logo=android&logoColor=black" alt="Android aarch64" />
</p>

<p>
  <a href="#highlights">Highlights</a> &nbsp;•&nbsp;
  <a href="#language--lsp-support">Languages &amp; LSP</a> &nbsp;•&nbsp;
  <a href="#architecture">Architecture</a> &nbsp;•&nbsp;
  <a href="#building-from-source">Build</a> &nbsp;•&nbsp;
  <a href="#roadmap">Roadmap</a>
</p>

</div>

---

## Why Alloy IDE?

Most mobile code editors wrap a browser WebView or ship a plain text field with no real toolchain. **Alloy IDE** compiles straight to native ARM64 machine code with **Rust + Slint**, embeds a real **Termux Linux (`proot`) userspace**, and speaks **JSON-RPC 2.0** directly to desktop-grade Language Servers right on your phone.

## Highlights

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>Native Multi-Tab Editor</h3>
      Incremental zero-lag rendering, syntax highlighting, 10-level rainbow brackets with subtle vertical guides, undo/redo, auto-save, and a touch-first symbol bar.
    </td>
    <td width="50%" valign="top">
      <h3>Built-In LSP Engine</h3>
      Instant 0ms local completions merged with debounced LSP completions, live inline error/warning markers, Problems drawer, Hover docs (<code>Doc</code>), and formatting (<code>Fmt</code>).
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>Embedded Termux Shell</h3>
      Full <code>aarch64</code> Linux terminal via <code>bootstrap-aarch64</code> + <code>proot</code> with multi-tab sessions, ANSI color output, selection/clipboard controls, and 1-tap <code>Run</code>.
    </td>
    <td width="50%" valign="top">
      <h3>Files, Installer &amp; Themes</h3>
      1-tap LSP installer inside the terminal, full Android storage browser (<code>/storage/emulated/0</code> + workspace), and live <code>theme.json</code> customization.
    </td>
  </tr>
</table>

## Language & LSP Support

| Language | Highlighting | LSP Server | Formatter (`Fmt`) | Quick Fix (`Fix`) |
| :--- | :---: | :--- | :--- | :---: |
| **Python** | ✓ | `pylsp` + `ruff` | `black` | ✓ (`alloy-pyfix`) |
| **C / C++** | ✓ | `clangd` | `clang-format` | ✓ |
| **Rust** | ✓ | `rust-analyzer` | `rustfmt` | ✓ |
| **JavaScript** | ✓ | — | — | — |
| **Shell (`.sh`)** | ✓ | — | — | — |
| **JSON** | ✓ | — | Built-in | — |

## Architecture

```text
Alloy-IDE/
├── src/
│   ├── lib.rs & state.rs           # Android entry point, app state, undo/redo, auto-save
│   ├── syntax.rs & brackets.rs     # Tokenizer, syntax spans, 10-level rainbow bracket guides
│   ├── lsp_client.rs & protocol.rs # Async JSON-RPC 2.0 transport & WorkspaceEdit engine
│   ├── lsp_actions.rs & local.rs   # Completion merge, hover, code actions, 0ms local completions
│   ├── termux_env.rs & terminal.rs # Bootstrap extraction, proot shell runner, ANSI parser
│   └── file_browser.rs & ui_sync.rs# Storage browser & incremental Slint VecModel diffing
├── ui/
│   ├── app.slint & theme.slint     # MainWindow layout & theme token definitions
│   └── components/                 # Editor, LSP bar, terminal, tabs, drawer, file manager
├── android/
│   ├── res/                        # Adaptive launcher icons (mdpi -> xxxhdpi + anydpi-v26)
│   └── assets/                     # Termux bootstrap & proot archives (fetched via script)
└── scripts/
    ├── fetch_termux_assets.py      # Downloads official Termux aarch64 bootstrap + proot
    └── fix_slint_android_ime.py    # Android soft-keyboard (Gboard) raw IME patch
```

## Building from Source

> **Prerequisites:** Rust (`aarch64-linux-android` target), Android SDK & NDK (`ANDROID_HOME`, `ANDROID_NDK_ROOT`), [`cargo-apk2`](https://crates.io/crates/cargo-apk2), and Python 3.

```bash
# 1. Install Android target & APK bundler
rustup target add aarch64-linux-android
cargo install cargo-apk2

# 2. Clone the repository
git clone https://github.com/valhalla803/Alloy-IDE.git
cd Alloy-IDE

# 3. Fetch Termux aarch64 bootstrap & proot archives
python3 scripts/fetch_termux_assets.py

# 4. Build and deploy via ADB
cargo apk2 run --lib --release
```

<details>
<summary><strong>Release Signing (Optional)</strong></summary>

Generate a PKCS12 release keystore and configure `[package.metadata.android.signing.release]` in `Cargo.toml` locally *(never commit keystores or passwords)*:

```bash
keytool -genkeypair -v \
  -keystore ~/.android/alloy-release.jks \
  -storetype PKCS12 \
  -alias alloy-ide \
  -keyalg RSA \
  -keysize 2048 \
  -validity 10000
```

</details>

## Roadmap

- [x] **v0.1.0** — Native Rust/Slint multi-tab editor, rainbow brackets, embedded Termux shell, JSON-RPC 2.0 LSP (`pylsp`, `clangd`, `rust-analyzer`), file manager, and live `theme.json` editor.
- [ ] Direct `ruff server` & `basedpyright` integration for Python.
- [ ] Git status & diff view inside the file drawer.
- [ ] Multi-file search & replace.

## License

Alloy IDE is free and open-source software licensed under the **[GNU General Public License v3.0](LICENSE)** (`GPL-3.0-only`).
