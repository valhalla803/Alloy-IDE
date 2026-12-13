#!/usr/bin/env python3
"""Download official Termux aarch64 bootstrap + proot/libtalloc into android/assets/
and remove legacy bundled CPython/Pip/Toolchain files from the Alloy IDE repo."""

import gzip
import io
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.error
import urllib.request
import zipfile
from pathlib import Path

USER_AGENT = "Alloy-IDE-Asset-Fetcher/2.0"
GITHUB_LATEST_API = "https://api.github.com/repos/termux/termux-packages/releases/latest"
GITHUB_DIRECT_BOOTSTRAP = (
    "https://github.com/termux/termux-packages/releases/latest/download/bootstrap-aarch64.zip"
)
TERMUX_MIRRORS = [
    "https://packages.termux.dev/apt/termux-main",
    "https://grimler.se/termux/termux-main",
    "https://mirrors.sdu.edu.cn/termux/termux-main",
]
TERMUX_PREFIX = "data/data/com.termux/files/usr/"

LEGACY_FILES = [
    "src/android_env.rs",
    "src/pip_manager.rs",
    "src/runner.rs",
    "src/toolchains.rs",
    "src/workspace.rs",
    "ui/components/pip_manager.slint",
    "ui/components/toolchains.slint",
    "ui/components/console.slint",
]


def http_get_bytes(url: str, timeout: int = 120) -> bytes:
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read()


def http_download_file(url: str, dest: Path, label: str) -> None:
    print(f"[download] {label}: {url}")
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    tmp = dest.with_suffix(dest.suffix + ".part")
    with urllib.request.urlopen(req, timeout=300) as resp, open(tmp, "wb") as out:
        total = int(resp.headers.get("Content-Length") or 0)
        done = 0
        while True:
            chunk = resp.read(256 * 1024)
            if not chunk:
                break
            out.write(chunk)
            done += len(chunk)
            if total > 0:
                pct = int(done * 100 / total)
                print(f"\r  -> {done / (1024 * 1024):.1f} / {total / (1024 * 1024):.1f} MB ({pct}%)", end="", flush=True)
    print()
    tmp.replace(dest)


def clean_legacy_files(repo_root: Path) -> None:
    print("[cleanup] Removing legacy CPython, PipManager, Toolchains, and Console files...")
    for rel in LEGACY_FILES:
        p = repo_root / rel
        if p.exists():
            p.unlink()
            print(f"  removed {rel}")

    assets_dir = repo_root / "android" / "assets"
    if assets_dir.is_dir():
        for item in assets_dir.iterdir():
            if item.name.startswith("python"):
                if item.is_dir():
                    shutil.rmtree(item)
                else:
                    item.unlink()
                print(f"  removed android/assets/{item.name}")

    jnilibs_dir = repo_root / "android" / "jniLibs"
    if jnilibs_dir.is_dir():
        for item in jnilibs_dir.rglob("*python*"):
            if item.is_file():
                item.unlink()
                print(f"  removed {item.relative_to(repo_root)}")


def fetch_bootstrap_zip(assets_dir: Path) -> Path:
    dest = assets_dir / "termux-bootstrap.zip"
    url = GITHUB_DIRECT_BOOTSTRAP
    try:
        meta = json.loads(http_get_bytes(GITHUB_LATEST_API, timeout=30).decode("utf-8"))
        for asset in meta.get("assets", []):
            if asset.get("name") == "bootstrap-aarch64.zip" and asset.get("browser_download_url"):
                url = asset["browser_download_url"]
                break
    except Exception as exc:
        print(f"  [warn] GitHub API lookup failed ({exc}); using direct latest release URL.")

    http_download_file(url, dest, "Termux bootstrap-aarch64.zip")
    with zipfile.ZipFile(dest, "r") as zf:
        names = set(zf.namelist())
        if "bin/bash" not in names or "SYMLINKS.txt" not in names:
            raise RuntimeError("Downloaded bootstrap-aarch64.zip is missing bin/bash or SYMLINKS.txt")
    print(f"[ok] Verified {dest} ({dest.stat().st_size / (1024 * 1024):.1f} MB)")
    return dest


def fetch_packages_index() -> tuple[str, dict[str, dict[str, str]]]:
    for mirror in TERMUX_MIRRORS:
        for suffix, is_gz in [
            ("dists/stable/main/binary-aarch64/Packages.gz", True),
            ("dists/stable/main/binary-aarch64/Packages", False),
        ]:
            url = f"{mirror}/{suffix}"
            try:
                print(f"[index] Fetching {url}")
                raw = http_get_bytes(url, timeout=60)
                text = (gzip.decompress(raw) if is_gz else raw).decode("utf-8", errors="replace")
                pkgs: dict[str, dict[str, str]] = {}
                for block in text.strip().split("\n\n"):
                    entry: dict[str, str] = {}
                    for line in block.splitlines():
                        if ": " in line and not line.startswith(" "):
                            k, v = line.split(": ", 1)
                            entry[k.strip()] = v.strip()
                    name = entry.get("Package")
                    if name:
                        pkgs[name] = entry
                if "proot" in pkgs and "libtalloc" in pkgs:
                    print(f"[ok] Loaded {len(pkgs)} Termux aarch64 packages from {mirror}")
                    return mirror, pkgs
            except Exception as exc:
                print(f"  [warn] Mirror failed ({exc})")
    raise RuntimeError("Could not download Termux Packages index from any mirror.")


def extract_deb_data_tar(deb_bytes: bytes) -> tuple[str, bytes]:
    if not deb_bytes.startswith(b"!<arch>\n"):
        raise RuntimeError("Invalid .deb file (missing ar header)")
    pos = 8
    while pos + 60 <= len(deb_bytes):
        header = deb_bytes[pos : pos + 60]
        pos += 60
        name = header[0:16].decode("ascii", errors="ignore").strip().rstrip("/")
        size = int(header[48:58].decode("ascii", errors="ignore").strip())
        data = deb_bytes[pos : pos + size]
        pos += size + (size % 2)
        if name.startswith("data.tar"):
            return name, data
    raise RuntimeError("No data.tar.* member found in .deb package")


def open_tar_from_deb(name: str, data: bytes) -> tarfile.TarFile:
    if name.endswith(".zst"):
        proc = subprocess.run(["zstd", "-d", "-c"], input=data, capture_output=True, check=True)
        return tarfile.open(fileobj=io.BytesIO(proc.stdout), mode="r:")
    return tarfile.open(fileobj=io.BytesIO(data), mode="r:*")


def resolve_proot_packages(pkgs: dict[str, dict[str, str]]) -> list[str]:
    queue = ["proot", "libtalloc", "libandroid-shmem"]
    resolved: list[str] = []
    visited: set[str] = set()
    while queue:
        name = queue.pop(0)
        if name in visited or name not in pkgs:
            continue
        visited.add(name)
        resolved.append(name)
        deps_raw = pkgs[name].get("Depends", "")
        for part in deps_raw.split(","):
            alt = part.split("|")[0].strip()
            dep_name = alt.split("(")[0].strip()
            if dep_name and dep_name not in visited and dep_name in pkgs:
                queue.append(dep_name)
    return resolved


def build_proot_zip(assets_dir: Path, mirror: str, pkgs: dict[str, dict[str, str]]) -> Path:
    dest = assets_dir / "termux-proot.zip"
    symlinks: list[str] = []
    seen_files: set[str] = set()
    pkg_list = resolve_proot_packages(pkgs)
    print(f"[deps] Bundling proot packages: {', '.join(pkg_list)}")

    with zipfile.ZipFile(dest, "w", compression=zipfile.ZIP_DEFLATED) as zout:
        for pkg_name in pkg_list:
            entry = pkgs[pkg_name]
            filename = entry["Filename"]
            url = f"{mirror}/{filename}"
            print(f"[download] {pkg_name} ({entry.get('Version', '?')}): {url}")
            deb_bytes = http_get_bytes(url, timeout=120)
            tar_name, tar_data = extract_deb_data_tar(deb_bytes)
            with open_tar_from_deb(tar_name, tar_data) as tf:
                for member in tf.getmembers():
                    clean = member.name.lstrip("./")
                    if not clean.startswith(TERMUX_PREFIX):
                        continue
                    rel = clean[len(TERMUX_PREFIX) :]
                    if not rel or rel.startswith("share/man") or rel.startswith("share/doc") or rel.startswith("include/"):
                        continue
                    if member.issym():
                        symlinks.append(f"{member.linkname}\u2190{rel}")
                    elif member.isfile() and rel not in seen_files:
                        fobj = tf.extractfile(member)
                        if fobj is not None:
                            zout.writestr(rel, fobj.read())
                            seen_files.add(rel)

        if symlinks:
            zout.writestr("SYMLINKS.txt", "\n".join(symlinks) + "\n")

    with zipfile.ZipFile(dest, "r") as zf:
        names = set(zf.namelist())
        if "bin/proot" not in names:
            raise RuntimeError("termux-proot.zip is missing bin/proot")
        if not any("libtalloc" in n for n in names):
            raise RuntimeError("termux-proot.zip is missing libtalloc")

    print(f"[ok] Built {dest} ({dest.stat().st_size / 1024:.1f} KB, {len(seen_files)} files, {len(symlinks)} symlinks)")
    return dest


def main() -> int:
    repo_root = Path(__file__).resolve().parent.parent
    assets_dir = repo_root / "android" / "assets"
    assets_dir.mkdir(parents=True, exist_ok=True)

    clean_legacy_files(repo_root)
    fetch_bootstrap_zip(assets_dir)
    mirror, pkgs = fetch_packages_index()
    build_proot_zip(assets_dir, mirror, pkgs)

    print("\n[done] Termux assets are ready in android/assets/:")
    print("  - android/assets/termux-bootstrap.zip")
    print("  - android/assets/termux-proot.zip")
    return 0


if __name__ == "__main__":
    sys.exit(main())
