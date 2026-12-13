//! Where things live: library root, app data, archive, inbox, device id, bundled binaries.
//! Port of `src/main/platform/*` and `buildEnv()` in `src/main/index.ts`.

pub mod binaries;
pub mod device;
pub mod paths;
pub mod shell;

use std::path::{Path, PathBuf};

use parking_lot::RwLock;

use crate::error::{IoContext, Result};
use crate::model::AppInfo;

/// Directories and identity of this installation. Shared as `Arc<Env>`; only the archive folder
/// can change while running (the user picks another one in Settings).
#[derive(Debug)]
pub struct Env {
    /// Synced library root (default `~/Music`).
    pub library_root: PathBuf,
    /// Local app data (database, caches). Never synced.
    pub data_dir: PathBuf,
    /// Lossless masters wait here while the archive folder is unset or offline.
    pub archive_pending_dir: PathBuf,
    pub staging_dir: PathBuf,
    pub art_cache_dir: PathBuf,
    pub inbox_dir: PathBuf,
    /// Random per-device id (internal only, never shown as a name).
    pub device_id: String,
    pub app_version: String,
    /// Set by `VALENCE_ARCHIVE_DIR`; when set, the `archive.dir` setting is ignored.
    pub archive_override: Option<PathBuf>,
    archive_dir: RwLock<Option<PathBuf>>,
}

/// Overrides for building an `Env` (tests and tools); unset fields come from the environment
/// and OS defaults exactly like the Electron build.
#[derive(Debug, Clone, Default)]
pub struct EnvOptions {
    pub library_root: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub archive_dir: Option<PathBuf>,
    pub inbox_dir: Option<PathBuf>,
    /// Fixed device id instead of the one stored in `<data>/device.json`.
    pub device_id: Option<String>,
    pub app_version: Option<String>,
}

impl Env {
    /// Resolves every directory (`VALENCE_*` variables first, then OS defaults) and loads or
    /// creates the device id. Creates the data folders and the library root if missing.
    pub fn resolve(opts: EnvOptions) -> Result<Env> {
        let data_dir = opts.data_dir.unwrap_or_else(paths::data_dir);
        let library_root = opts.library_root.unwrap_or_else(paths::library_root);
        let archive_override = opts.archive_dir.or_else(|| std::env::var_os("VALENCE_ARCHIVE_DIR").map(PathBuf::from));
        let device_id = match opts.device_id {
            Some(id) => id,
            None => device::load_device_id(&data_dir)?,
        };
        let env = Env {
            archive_pending_dir: data_dir.join("archive-pending"),
            staging_dir: data_dir.join("staging"),
            art_cache_dir: data_dir.join("cache").join("art"),
            inbox_dir: opts.inbox_dir.unwrap_or_else(paths::default_inbox_dir),
            device_id,
            app_version: opts.app_version.unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string()),
            archive_dir: RwLock::new(archive_override.clone()),
            archive_override,
            library_root,
            data_dir,
        };
        env.ensure_dirs()?;
        Ok(env)
    }

    fn ensure_dirs(&self) -> Result<()> {
        for d in [&self.data_dir, &self.staging_dir, &self.archive_pending_dir, &self.art_cache_dir] {
            std::fs::create_dir_all(d).at(d)?;
        }
        if !self.library_root.exists() {
            std::fs::create_dir_all(&self.library_root).at(&self.library_root)?;
        }
        Ok(())
    }

    /// The lossless archive folder, or None until the user chose one.
    pub fn archive_dir(&self) -> Option<PathBuf> {
        self.archive_dir.read().clone()
    }

    /// Applies the `archive.dir` setting (ignored while `VALENCE_ARCHIVE_DIR` is set).
    pub fn set_archive_dir(&self, dir: Option<PathBuf>) {
        if self.archive_override.is_none() {
            *self.archive_dir.write() = dir;
        }
    }

    /// The database file.
    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join(crate::db::DB_FILE)
    }

    pub fn app_info(&self) -> AppInfo {
        AppInfo {
            version: self.app_version.clone(),
            library_root: self.library_root.clone(),
            data_dir: self.data_dir.clone(),
            inbox_dir: self.inbox_dir.clone(),
            archive_dir: self.archive_dir(),
            device_id: self.device_id.clone(),
            platform: paths::platform_name().to_string(),
        }
    }

    /// `<library>/.valence`.
    pub fn valence_dir(&self) -> PathBuf {
        crate::sync::device_log::valence_dir(&self.library_root)
    }

    pub fn library_root(&self) -> &Path {
        &self.library_root
    }
}
