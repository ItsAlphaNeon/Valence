//! Locates bundled executables (ffmpeg, fpcalc) in development, tests and packaged builds.
//!
//! Search order: the `VALENCE_FFMPEG` / `VALENCE_FPCALC` override, next to the running
//! executable (`<exe dir>/` and `<exe dir>/bin/`, where a packaged build puts them), then the
//! development locations the Electron build used (`node_modules/ffmpeg-static/ffmpeg(.exe)` and
//! `resources/bin/<platform>-<arch>/fpcalc(.exe)`) in the current directory or any parent of it or
//! of the executable, and finally `PATH`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const EXE: &str = if cfg!(windows) { ".exe" } else { "" };

/// Node's `${process.platform}-${process.arch}` folder name under `resources/bin`.
pub fn platform_arch() -> String {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    };
    format!("{}-{arch}", super::paths::platform_name())
}

fn ancestors_of_interest() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        roots.extend(cwd.ancestors().map(Path::to_path_buf));
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        roots.extend(dir.ancestors().map(Path::to_path_buf));
    }
    // Tests run from the crate directory; the repo root is three levels up from it.
    roots.extend(Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().map(Path::to_path_buf));
    roots
}

fn next_to_exe(name: &str) -> Vec<PathBuf> {
    let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) else {
        return Vec::new();
    };
    vec![dir.join(name), dir.join("bin").join(name)]
}

fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
}

fn find(env_var: &str, name: &str, dev_rel: &[PathBuf]) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(env_var).map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    let file = format!("{name}{EXE}");
    if let Some(p) = next_to_exe(&file).into_iter().find(|p| p.is_file()) {
        return Some(p);
    }
    for root in ancestors_of_interest() {
        for rel in dev_rel {
            let p = root.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    on_path(&file)
}

/// Path of the ffmpeg binary, or None when none is installed anywhere we look.
pub fn ffmpeg_path() -> Option<PathBuf> {
    static CACHE: OnceLock<Option<PathBuf>> = OnceLock::new();
    CACHE
        .get_or_init(|| find("VALENCE_FFMPEG", "ffmpeg", &[Path::new("node_modules").join("ffmpeg-static").join(format!("ffmpeg{EXE}"))]))
        .clone()
}

/// Path of the Chromaprint `fpcalc` binary (AcoustID fingerprints), or None.
pub fn fpcalc_path() -> Option<PathBuf> {
    static CACHE: OnceLock<Option<PathBuf>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let rel = Path::new("resources").join("bin").join(platform_arch()).join(format!("fpcalc{EXE}"));
            find("VALENCE_FPCALC", "fpcalc", &[rel])
        })
        .clone()
}
