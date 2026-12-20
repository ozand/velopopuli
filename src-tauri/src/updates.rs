use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::utils::{config::BundleType, platform::bundle_type};
use tauri::{AppHandle, State};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::AppState;

#[derive(Default)]
pub struct Updates {
    pending: Mutex<Option<Update>>,
    // Held across asynchronous ride preparation and through the install/restart.
    operation: tokio::sync::Mutex<()>,
}

impl Updates {
    pub fn ride_operation(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
        self.operation.try_lock().map_err(|_| "A ride or app update is already being prepared.".into())
    }

    fn installation(&self, ride_active: impl FnOnce() -> bool) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
        let guard = self.ride_operation()?;
        if ride_active() {
            return Err("Finish your ride before installing an update.".into());
        }
        Ok(guard)
    }
}

pub fn configured(app: &AppHandle) -> bool {
    app.config().plugins.0.contains_key("updater")
}

fn supported(app: &AppHandle) -> bool {
    configured(app) && matches!(bundle_type(), Some(BundleType::AppImage | BundleType::App | BundleType::Msi | BundleType::Nsis))
}

#[derive(Serialize)]
pub struct BuildInfo {
    version: &'static str,
    build: Option<&'static str>,
    updates: bool,
}

#[tauri::command]
pub fn update_info(app: AppHandle) -> BuildInfo {
    BuildInfo { version: crate::VERSION, build: option_env!("GITHUB_SHA"), updates: supported(&app) }
}

#[derive(Serialize)]
pub struct Available {
    version: String,
    notes: Option<String>,
}

#[tauri::command]
pub async fn update_check(app: AppHandle, state: State<'_, AppState>) -> Result<Option<Available>, String> {
    if !supported(&app) {
        return Err("Use the release installer to update this copy of VeloPopuli.".into());
    }
    let update = app
        .updater_builder()
        .timeout(Duration::from_secs(15))
        .version_comparator(|current, release| release.version.pre.is_empty() && release.version > current)
        .build()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| e.to_string())?;
    let available = update.as_ref().map(|u| Available { version: u.version.clone(), notes: u.body.clone() });
    *state.updates.pending.lock().unwrap() = update;
    Ok(available)
}

#[tauri::command]
pub async fn update_install(app: AppHandle, state: State<'_, AppState>, version: String) -> Result<(), String> {
    let _operation = state.updates.installation(|| state.session.lock().unwrap().is_some())?;
    let mut update = state.updates.pending.lock().unwrap().clone().filter(|u| u.version == version).ok_or("Check for updates again before installing.")?;
    update.timeout = Some(Duration::from_secs(300));
    // Tauri verifies the download against the embedded key before writing to the installation.
    update.download_and_install(|_, _| {}, || {}).await.map_err(|e| e.to_string())?;
    // On Windows, Tauri hands off to the matching installer, which restarts the app.
    app.restart()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installation_and_ride_preparation_are_mutually_exclusive() {
        let updates = Updates::default();
        let ride_start = updates.ride_operation().unwrap();
        assert!(updates.installation(|| false).is_err());
        drop(ride_start);
        assert!(updates.installation(|| true).is_err());
        let installation = updates.installation(|| false).unwrap();
        assert!(updates.ride_operation().is_err());
        assert!(updates.installation(|| false).is_err());
        drop(installation);
        assert!(updates.ride_operation().is_ok());
    }
}
