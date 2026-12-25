use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use codenova_common::fs_safe::{atomic_write_file, ensure_dir, strip_windows_verbatim};
use codenova_common::schemas::Settings;
use tracing::warn;

use crate::error::{IdeError, Result};

const MAX_RECENT_ITEMS: usize = 20;

/// Resolves the platform configuration directory (`--config-dir` override, else
/// `%APPDATA%\CodeNova` / `%LOCALAPPDATA%\CodeNova` on Windows, or
/// `$XDG_CONFIG_HOME/codenova` / `~/.config/codenova` on Unix).
pub fn resolve_config_dir(override_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = override_dir {
        return dir.to_path_buf();
    }

    #[cfg(windows)]
    {
        for key in ["APPDATA", "LOCALAPPDATA"] {
            if let Some(val) = std::env::var_os(key) {
                if !val.is_empty() {
                    return PathBuf::from(val).join("CodeNova");
                }
            }
        }
        PathBuf::from(".codenova-config")
    }

    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            let p = PathBuf::from(xdg);
            if p.is_absolute() {
                return p.join("codenova");
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home).join(".config").join("codenova");
            }
        }
        PathBuf::from(".codenova-config")
    }
}

#[derive(Clone)]
pub struct SettingsService {
    config_dir: PathBuf,
    settings_path: PathBuf,
    state: Arc<RwLock<Settings>>,
}

impl SettingsService {
    pub fn new(config_dir: PathBuf) -> Self {
        let settings_path = config_dir.join("settings.json");
        let loaded = load_or_default(&settings_path);
        Self {
            config_dir,
            settings_path,
            state: Arc::new(RwLock::new(loaded)),
        }
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn settings_path(&self) -> &Path {
        &self.settings_path
    }

    pub fn get(&self) -> Settings {
        self.state.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn update(&self, settings: Settings) -> Result<Settings> {
        settings
            .validate()
            .map_err(|e| IdeError::bad_request("INVALID_SETTINGS", e.to_string()))?;
        self.persist(&settings)?;
        *self.state.write().unwrap_or_else(|e| e.into_inner()) = settings.clone();
        Ok(settings)
    }

    pub fn add_recent_workspace(&self, workspace: &Path) -> Vec<String> {
        let display = strip_windows_verbatim(&workspace.to_string_lossy()).into_owned();
        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
        guard.recent_workspaces.retain(|existing| {
            #[cfg(windows)]
            {
                !existing.eq_ignore_ascii_case(&display)
            }
            #[cfg(not(windows))]
            {
                existing != &display
            }
        });
        guard.recent_workspaces.insert(0, display);
        guard.recent_workspaces.truncate(MAX_RECENT_ITEMS);
        let snapshot = guard.clone();
        drop(guard);

        if let Err(err) = self.persist(&snapshot) {
            warn!("failed to persist recent workspaces: {err}");
        }
        snapshot.recent_workspaces
    }

    fn persist(&self, settings: &Settings) -> Result<()> {
        ensure_dir(&self.config_dir)?;
        let bytes = serde_json::to_vec_pretty(settings)
            .map_err(|e| IdeError::internal("SETTINGS_SERIALIZE", e.to_string()))?;
        atomic_write_file(&self.settings_path, &bytes, None)?;
        Ok(())
    }
}

fn load_or_default(path: &Path) -> Settings {
    let raw = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
        Err(err) => {
            warn!("failed reading settings file {path:?}, using defaults: {err}");
            return Settings::default();
        }
    };
    match serde_json::from_slice::<Settings>(&raw) {
        Ok(cfg) => match cfg.validate() {
            Ok(()) => cfg,
            Err(err) => {
                warn!("invalid settings in {path:?}, using defaults: {err}");
                Settings::default()
            }
        },
        Err(err) => {
            warn!("corrupt JSON in {path:?}, using defaults: {err}");
            Settings::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn settings_roundtrip_and_corrupt_recovery() {
        let tmp = TempDir::new().unwrap();
        let cfg_dir = tmp.path().join("cfg");
        let svc = SettingsService::new(cfg_dir.clone());
        assert_eq!(svc.get(), Settings::default());

        let mut custom = svc.get();
        custom.theme = "light".into();
        custom.font_size = 16;
        custom.tab_size = 2;
        custom.cpp_std = "c++23".into();
        svc.update(custom.clone()).unwrap();

        let reloaded = SettingsService::new(cfg_dir.clone());
        assert_eq!(reloaded.get(), custom);

        // Invalid settings are rejected without overwriting disk state.
        let mut bad = custom.clone();
        bad.font_size = 200;
        assert_eq!(reloaded.update(bad).unwrap_err().http_status(), 400);
        assert_eq!(reloaded.get().font_size, 16);

        // Corrupt JSON recovers gracefully to defaults.
        fs::write(cfg_dir.join("settings.json"), b"{not valid json").unwrap();
        let recovered = SettingsService::new(cfg_dir);
        assert_eq!(recovered.get(), Settings::default());
    }

    #[test]
    fn recent_workspaces_dedup_and_cap() {
        let tmp = TempDir::new().unwrap();
        let svc = SettingsService::new(tmp.path().join("cfg"));
        for i in 0..25 {
            svc.add_recent_workspace(&tmp.path().join(format!("ws_{i}")));
        }
        let rec = svc.get().recent_workspaces;
        assert_eq!(rec.len(), MAX_RECENT_ITEMS);
        assert!(rec[0].ends_with("ws_24"));

        svc.add_recent_workspace(&tmp.path().join("ws_10"));
        let rec2 = svc.get().recent_workspaces;
        assert_eq!(rec2.len(), MAX_RECENT_ITEMS);
        assert!(rec2[0].ends_with("ws_10"));
        assert_eq!(rec2.iter().filter(|p| p.ends_with("ws_10")).count(), 1);
    }

    #[test]
    fn config_dir_override_is_respected() {
        let custom = PathBuf::from("/tmp/codenova-custom-cfg");
        assert_eq!(resolve_config_dir(Some(&custom)), custom);
    }
}
