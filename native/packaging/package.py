#!/usr/bin/env python3
"""Builds the native Valence packages (stdlib only, Python 3.9+).

    python packaging/package.py                     # this machine's platform
    python packaging/package.py --target aarch64-apple-darwin --version 0.1.0-nightly.20261210

Output goes to native/dist/:
    Windows  Valence-Native-Setup-<version>.exe (NSIS, per-user) and a portable zip
    macOS    Valence-Native-<version>-mac-<arch>.zip (Valence.app, ad-hoc signed)
    Linux    Valence-Native-<version>-x86_64.AppImage (or a tar.gz when appimagetool is missing)

Each package carries ffmpeg and fpcalc next to the executable, where the app looks for them
(crates/valence-core/src/platform/binaries.rs). They're taken from the Electron build's copies when
present (../node_modules/ffmpeg-static, ../resources/bin) and otherwise downloaded from the same
releases those use.

Tools: NSIS's makensis (PATH, $MAKENSIS, the usual install folder or electron-builder's cache) on
Windows; codesign/ditto/sips/iconutil on macOS; appimagetool ($APPIMAGETOOL or PATH) on Linux.
"""

from __future__ import annotations

import argparse
import gzip
import io
import os
import platform
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
import zipfile
from pathlib import Path

NATIVE = Path(__file__).resolve().parent.parent
REPO = NATIVE.parent
PACKAGING = NATIVE / "packaging"
DIST = NATIVE / "dist"

# Shown while the native build sits next to the Electron one; the install folder, Start menu entry
# and uninstall key differ so the two don't overwrite each other.
PRODUCT = "Valence"
FLAVOR = "Valence Native"
FILE_PREFIX = "Valence-Native"
BUNDLE_ID = "local.valence.native"

FFMPEG_RELEASE = "https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1/"
FPCALC_VERSION = "1.6.2"
FPCALC_RELEASE = f"https://github.com/acoustid/chromaprint/releases/download/v{FPCALC_VERSION}/"


def log(msg: str) -> None:
    print(f"[package] {msg}", flush=True)


def run(cmd: list[str], **kw) -> None:
    log("$ " + " ".join(str(c) for c in cmd))
    subprocess.run([str(c) for c in cmd], check=True, **kw)


# ---- target ----


class Target:
    def __init__(self, triple: str):
        self.triple = triple
        if "windows" in triple:
            self.os = "windows"
        elif "apple" in triple:
            self.os = "macos"
        elif "linux" in triple:
            self.os = "linux"
        else:
            sys.exit(f"unsupported target {triple}")
        self.arch = "arm64" if triple.startswith("aarch64") else "x64"
        self.exe = ".exe" if self.os == "windows" else ""
        # Node's platform-arch names, used by the Electron build's folders and ffmpeg-static.
        self.node = {"windows": "win32", "macos": "darwin", "linux": "linux"}[self.os] + "-" + self.arch


def host_triple() -> str:
    out = subprocess.run(["rustc", "-vV"], check=True, capture_output=True, text=True).stdout
    return next(line.split(": ", 1)[1] for line in out.splitlines() if line.startswith("host: "))


def workspace_version() -> str:
    for line in (NATIVE / "Cargo.toml").read_text(encoding="utf-8").splitlines():
        if line.startswith("version = "):
            return line.split('"')[1]
    sys.exit("no version in native/Cargo.toml")


# ---- ffmpeg and fpcalc ----


def download(url: str) -> bytes:
    log(f"downloading {url}")
    req = urllib.request.Request(url, headers={"User-Agent": "valence-packager"})
    with urllib.request.urlopen(req, timeout=300) as r:
        return r.read()


def cache_dir() -> Path:
    d = NATIVE / "target" / "package-tools"
    d.mkdir(parents=True, exist_ok=True)
    return d


def ffmpeg_for(t: Target) -> Path:
    env = os.environ.get("VALENCE_FFMPEG")
    if env and Path(env).is_file():
        return Path(env)
    local = REPO / "node_modules" / "ffmpeg-static" / f"ffmpeg{t.exe}"
    # node_modules holds the build machine's ffmpeg; only use it when that's the target too.
    if local.is_file() and t.triple == host_triple():
        return local
    out = cache_dir() / t.node / f"ffmpeg{t.exe}"
    if not out.is_file():
        data = gzip.decompress(download(f"{FFMPEG_RELEASE}ffmpeg-{t.node}.gz"))
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_bytes(data)
    return out


FPCALC_ASSETS = {
    "win32-x64": f"chromaprint-fpcalc-{FPCALC_VERSION}-windows-x86_64.zip",
    "darwin-arm64": f"chromaprint-fpcalc-{FPCALC_VERSION}-macos-arm64.tar.gz",
    "darwin-x64": f"chromaprint-fpcalc-{FPCALC_VERSION}-macos-x86_64.tar.gz",
    "linux-x64": f"chromaprint-fpcalc-{FPCALC_VERSION}-linux-x86_64.tar.gz",
    "linux-arm64": f"chromaprint-fpcalc-{FPCALC_VERSION}-linux-arm64.tar.gz",
}


def fpcalc_for(t: Target) -> Path:
    env = os.environ.get("VALENCE_FPCALC")
    if env and Path(env).is_file():
        return Path(env)
    local = REPO / "resources" / "bin" / t.node / f"fpcalc{t.exe}"
    if local.is_file() and local.stat().st_size > 0:
        return local
    out = cache_dir() / t.node / f"fpcalc{t.exe}"
    if out.is_file():
        return out
    asset = FPCALC_ASSETS.get(t.node) or sys.exit(f"no fpcalc build for {t.node}")
    data = download(FPCALC_RELEASE + asset)
    name = f"fpcalc{t.exe}"
    if asset.endswith(".zip"):
        with zipfile.ZipFile(io.BytesIO(data)) as z:
            member = next(n for n in z.namelist() if n.endswith("/" + name) or n == name)
            payload = z.read(member)
    else:
        with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as tf:
            member = next(m for m in tf.getmembers() if m.isfile() and Path(m.name).name == name)
            payload = tf.extractfile(member).read()  # type: ignore[union-attr]
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(payload)
    return out


def copy_exec(src: Path, dst: Path) -> None:
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src, dst)
    dst.chmod(dst.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


# ---- build ----


def cargo_build(t: Target, version: str) -> Path:
    cmd = ["cargo", "build", "--release", "-p", "valence-app", "--locked"]
    if t.triple != host_triple():
        cmd += ["--target", t.triple]
    env = dict(os.environ)
    # Nightly versions show in Settings › About; the crates keep the workspace version.
    env["VALENCE_BUILD_VERSION"] = version
    run(cmd, cwd=NATIVE, env=env)
    base = NATIVE / "target" / (t.triple if t.triple != host_triple() else "") / "release"
    return base / f"valence{t.exe}"


def stage_tools(t: Target, folder: Path) -> None:
    copy_exec(ffmpeg_for(t), folder / f"ffmpeg{t.exe}")
    copy_exec(fpcalc_for(t), folder / f"fpcalc{t.exe}")


# ---- Windows ----


def find_makensis() -> Path | None:
    candidates = [os.environ.get("MAKENSIS"), shutil.which("makensis")]
    for root in (os.environ.get("ProgramFiles(x86)"), os.environ.get("ProgramFiles")):
        if root:
            candidates.append(str(Path(root) / "NSIS" / "makensis.exe"))
    cache = Path(os.environ.get("LOCALAPPDATA", "")) / "electron-builder" / "Cache"
    candidates += [str(p) for p in sorted(cache.glob("nsis-*/*/makensis.exe"), reverse=True)]
    return next((Path(c) for c in candidates if c and Path(c).is_file()), None)


def nsis_version(version: str) -> str:
    """NSIS's VIProductVersion wants four numbers: 0.1.0-nightly.20261210 → 0.1.0.<run number>."""
    core = version.split("-")[0].split("+")[0]
    parts = [p for p in core.split(".") if p.isdigit()][:3]
    parts += ["0"] * (3 - len(parts))
    return ".".join(parts + [os.environ.get("BUILD_NUMBER", "0")])


def package_windows(t: Target, exe: Path, version: str) -> list[Path]:
    stage = DIST / "stage" / "windows"
    shutil.rmtree(stage, ignore_errors=True)
    app = stage / FLAVOR
    app.mkdir(parents=True)
    shutil.copy2(exe, app / f"{PRODUCT}.exe")
    stage_tools(t, app / "bin")
    out: list[Path] = []

    portable = DIST / f"{FILE_PREFIX}-{version}-windows-{t.arch}-portable.zip"
    portable.unlink(missing_ok=True)
    with zipfile.ZipFile(portable, "w", zipfile.ZIP_DEFLATED) as z:
        for f in sorted(app.rglob("*")):
            if f.is_file():
                z.write(f, Path(FLAVOR) / f.relative_to(app))
    out.append(portable)

    makensis = find_makensis()
    if not makensis:
        # CI must ship the installer (the updater installs from it); locally the zip will do.
        if os.environ.get("CI"):
            raise SystemExit("makensis not found (set MAKENSIS or install NSIS)")
        log("makensis not found: skipping the installer (set MAKENSIS or install NSIS)")
        return out
    setup = DIST / f"{FILE_PREFIX}-Setup-{version}.exe"
    run(
        [
            makensis,
            "/V2",
            "/INPUTCHARSET",
            "UTF8",
            f"/DVERSION={version}",
            f"/DVI_VERSION={nsis_version(version)}",
            f"/DSRC={app}",
            f"/DOUT={setup}",
            f"/DICON={PACKAGING / 'valence.ico'}",
            f"/DNAME={FLAVOR}",
            f"/DEXE={PRODUCT}.exe",
            PACKAGING / "windows" / "installer.nsi",
        ]
    )
    out.append(setup)
    return out


# ---- macOS ----


def make_icns(dst: Path) -> None:
    src = REPO / "resources" / "icons" / "icon.png"
    with tempfile.TemporaryDirectory() as tmp:
        iconset = Path(tmp) / "valence.iconset"
        iconset.mkdir()
        for size in (16, 32, 128, 256, 512):
            for scale in (1, 2):
                px = size * scale
                name = f"icon_{size}x{size}{'@2x' if scale == 2 else ''}.png"
                run(["sips", "-z", px, px, src, "--out", iconset / name], stdout=subprocess.DEVNULL)
        run(["iconutil", "-c", "icns", iconset, "-o", dst])


def package_macos(t: Target, exe: Path, version: str) -> list[Path]:
    stage = DIST / "stage" / f"macos-{t.arch}"
    shutil.rmtree(stage, ignore_errors=True)
    app = stage / f"{PRODUCT}.app"
    macos = app / "Contents" / "MacOS"
    res = app / "Contents" / "Resources"
    res.mkdir(parents=True)
    copy_exec(exe, macos / PRODUCT)
    stage_tools(t, macos / "bin")
    make_icns(res / "valence.icns")
    plist = (PACKAGING / "macos" / "Info.plist").read_text(encoding="utf-8")
    plist = plist.replace("@VERSION@", version).replace("@SHORT_VERSION@", version.split("-")[0]).replace("@BUNDLE_ID@", BUNDLE_ID)
    (app / "Contents" / "Info.plist").write_text(plist, encoding="utf-8")
    # No Developer ID: ad-hoc signed, which Apple Silicon needs to run the app at all.
    for tool in (macos / "bin").iterdir():
        run(["codesign", "--force", "--sign", "-", tool])
    run(["codesign", "--force", "--sign", "-", app])
    out = DIST / f"{FILE_PREFIX}-{version}-mac-{t.arch}.zip"
    out.unlink(missing_ok=True)
    run(["ditto", "-c", "-k", "--keepParent", app, out])
    return [out]


# ---- Linux ----


def package_linux(t: Target, exe: Path, version: str) -> list[Path]:
    stage = DIST / "stage" / f"linux-{t.arch}"
    shutil.rmtree(stage, ignore_errors=True)
    appdir = stage / "Valence.AppDir"
    bindir = appdir / "usr" / "bin"
    copy_exec(exe, bindir / "valence")
    stage_tools(t, bindir)
    shutil.copy2(PACKAGING / "linux" / "valence.desktop", appdir / "valence.desktop")
    icon_dir = appdir / "usr" / "share" / "icons" / "hicolor" / "256x256" / "apps"
    icon_dir.mkdir(parents=True)
    shutil.copy2(REPO / "resources" / "icons" / "icon-256.png", icon_dir / "valence.png")
    shutil.copy2(REPO / "resources" / "icons" / "icon-256.png", appdir / "valence.png")
    apprun = appdir / "AppRun"
    apprun.write_text('#!/bin/sh\nHERE="$(dirname "$(readlink -f "$0")")"\nexec "$HERE/usr/bin/valence" "$@"\n', encoding="utf-8")
    apprun.chmod(0o755)

    machine = "aarch64" if t.arch == "arm64" else "x86_64"
    tool = os.environ.get("APPIMAGETOOL") or shutil.which("appimagetool")
    if tool:
        out = DIST / f"{FILE_PREFIX}-{version}-{machine}.AppImage"
        out.unlink(missing_ok=True)
        env = dict(os.environ, ARCH=machine)
        run([tool, "--no-appstream", appdir, out], env=env)
        return [out]
    log("appimagetool not found: making a tar.gz instead (set APPIMAGETOOL for an AppImage)")
    out = DIST / f"{FILE_PREFIX}-{version}-linux-{machine}.tar.gz"
    with tarfile.open(out, "w:gz") as tf:
        tf.add(appdir, arcname=f"{FILE_PREFIX}-{version}")
    return [out]


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--target", help="Rust target triple (default: this machine)")
    ap.add_argument("--version", help="version for the packages (default: native/Cargo.toml's)")
    ap.add_argument("--no-build", action="store_true", help="package the existing release build")
    args = ap.parse_args()

    t = Target(args.target or host_triple())
    version = args.version or workspace_version()
    DIST.mkdir(exist_ok=True)
    log(f"Valence {version} for {t.triple}")
    if args.no_build:
        base = NATIVE / "target" / (t.triple if t.triple != host_triple() else "") / "release"
        exe = base / f"valence{t.exe}"
        if not exe.is_file():
            sys.exit(f"{exe} doesn't exist; build it or drop --no-build")
    else:
        exe = cargo_build(t, version)
    made = {"windows": package_windows, "macos": package_macos, "linux": package_linux}[t.os](t, exe, version)
    for p in made:
        log(f"made {p.relative_to(NATIVE)} ({p.stat().st_size / 1e6:.1f} MB)")


if __name__ == "__main__":
    if platform.system() == "Windows":
        # Long paths and UTF-8 output on old consoles.
        sys.stdout.reconfigure(encoding="utf-8")  # type: ignore[attr-defined]
    main()
