//! Bootstrap: resolves the environment, opens settings and the library, and starts background
//! work. The UI's `main` calls [`Core::open`] once.

use std::path::PathBuf;
use std::sync::Arc;

use crate::error::Result;
use crate::library::Library;
use crate::platform::{Env, EnvOptions};
use crate::settings::Settings;

/// Everything the app needs from the data layer.
pub struct Core {
    pub env: Arc<Env>,
    pub settings: Arc<Settings>,
    pub library: Arc<Library>,
    archive_watch: Option<std::thread::JoinHandle<()>>,
}

impl Core {
    /// Resolves directories (`VALENCE_*` overrides, then OS defaults), loads settings, opens the
    /// index database and starts the library (initial scan + watcher on background threads).
    pub fn open(opts: EnvOptions) -> Result<Core> {
        let env = Arc::new(Env::resolve(opts)?);
        let settings = Settings::open(&env.data_dir, &env.library_root, &env.device_id, serde_json::Map::new())?;
        // The archive folder follows the `archive.dir` setting unless VALENCE_ARCHIVE_DIR is set.
        env.set_archive_dir(settings.get_or::<Option<PathBuf>>("archive.dir", None).or_else(|| env.archive_override.clone()));
        let changes = settings.subscribe();
        let env_for_watch = env.clone();
        let archive_watch = std::thread::Builder::new()
            .name("valence-settings-env".into())
            .spawn(move || {
                for c in changes.iter() {
                    if c.key == "archive.dir" {
                        env_for_watch.set_archive_dir(serde_json::from_value::<Option<PathBuf>>(c.value).ok().flatten());
                    }
                }
            })
            .ok();
        settings.watch();
        let library = Library::open(env.clone(), settings.clone())?;
        library.start();
        Ok(Core { env, settings, library, archive_watch })
    }

    /// Opens without starting the library's background scan and watcher (tools and tests).
    pub fn open_idle(opts: EnvOptions) -> Result<Core> {
        let env = Arc::new(Env::resolve(opts)?);
        let settings = Settings::open(&env.data_dir, &env.library_root, &env.device_id, serde_json::Map::new())?;
        env.set_archive_dir(settings.get_or::<Option<PathBuf>>("archive.dir", None).or_else(|| env.archive_override.clone()));
        let library = Library::open(env.clone(), settings.clone())?;
        Ok(Core { env, settings, library, archive_watch: None })
    }

    /// Stops watchers and background work (call on quit).
    pub fn shutdown(&self) {
        self.library.stop();
        self.settings.close();
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.shutdown();
        // The settings-change thread ends when Settings drops its senders; don't block on it.
        drop(self.archive_watch.take());
    }
}
