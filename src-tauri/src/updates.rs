//! Finding and installing new versions from GitHub Releases.
//!
//! This is the only part of Dropwheel that goes online. It asks GitHub for the latest
//! release shortly after starting and then once a day, unless that is turned off, and
//! downloads nothing until someone presses Install.
//!
//! Updates are signed. The public key comes from the build (`plugins.updater.pubkey`,
//! which the release workflow fills in), and a copy built without one never checks.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::integration;
use crate::jobs::Jobs;
use crate::settings::SettingsStore;

pub const STATUS_EVENT: &str = "update:status";
const RELEASES_URL: &str = "https://github.com/Mohamed0Hussein/dropwheel/releases/latest";

/// Long enough to stay out of the way while Windows starts.
const FIRST_CHECK: Duration = Duration::from_secs(30);
const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Status {
    /// This copy was built without a key to check updates with.
    Off,
    #[default]
    Idle,
    Checking,
    /// This is the latest version.
    Current,
    Available {
        version: String,
        /// Whether this copy can replace itself: only an installed one can.
        installable: bool,
    },
    Downloading {
        version: String,
        /// Unknown until the server tells the size.
        percent: Option<u8>,
    },
    Failed {
        message: String,
    },
}

#[derive(Default)]
struct Inner {
    status: Status,
    found: Option<Update>,
    /// The version last announced, so that a daily check does not repeat itself.
    announced: Option<String>,
}

#[derive(Default)]
pub struct Updates(Mutex<Inner>);

impl Updates {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn status(&self) -> Status {
        self.lock().status.clone()
    }

    /// Moves on to `next` unless a check or download is under way.
    fn claim(&self, next: Status) -> bool {
        let mut inner = self.lock();
        let busy = matches!(
            inner.status,
            Status::Off | Status::Checking | Status::Downloading { .. }
        );
        if !busy {
            inner.status = next;
        }
        !busy
    }
}

fn set<R: Runtime>(app: &AppHandle<R>, status: Status) {
    app.state::<Updates>().lock().status = status.clone();
    announce(app, status);
}

fn announce<R: Runtime>(app: &AppHandle<R>, status: Status) {
    if let Err(err) = app.emit(STATUS_EVENT, status) {
        log::warn!("could not send {STATUS_EVENT}: {err}");
    }
}

/// Whether the build carries a public key.
fn has_key<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|c| c.get("pubkey"))
        .and_then(|k| k.as_str())
        .is_some_and(|k| !k.trim().is_empty())
}

/// The per-user installer leaves its uninstaller beside the program. A portable copy has
/// none, and one from the MSI belongs to Windows Installer.
fn is_installed() -> bool {
    std::env::current_exe().is_ok_and(|exe| exe.with_file_name("uninstall.exe").is_file())
}

/// Starts the daily checks.
pub fn start<R: Runtime>(app: &AppHandle<R>) {
    app.manage(Updates::default());
    if !has_key(app) {
        log::info!("updates: built without a key, so this copy never checks");
        app.state::<Updates>().lock().status = Status::Off;
        return;
    }
    let app = app.clone();
    let spawned = thread::Builder::new()
        .name("update-checks".into())
        .spawn(move || {
            thread::sleep(FIRST_CHECK);
            loop {
                if app.state::<SettingsStore>().get().check_for_updates {
                    let status = tauri::async_runtime::block_on(check(&app));
                    notify(&app, &status);
                }
                thread::sleep(CHECK_EVERY);
            }
        });
    if let Err(err) = spawned {
        log::warn!("updates will only be checked by hand: {err}");
    }
}

/// Asks GitHub for a newer version. Returns at once when that is already happening.
pub async fn check<R: Runtime>(app: &AppHandle<R>) -> Status {
    if !app.state::<Updates>().claim(Status::Checking) {
        return app.state::<Updates>().status();
    }
    announce(app, Status::Checking);
    let status = match find(app).await {
        Ok(Some(update)) => {
            log::info!("updates: {} is available", update.version);
            let version = update.version.clone();
            app.state::<Updates>().lock().found = Some(update);
            Status::Available {
                version,
                installable: is_installed(),
            }
        }
        Ok(None) => Status::Current,
        Err(err) => {
            log::warn!("updates: could not check: {err}");
            Status::Failed {
                message: "Could not reach GitHub to check for updates.".into(),
            }
        }
    };
    set(app, status.clone());
    status
}

async fn find<R: Runtime>(app: &AppHandle<R>) -> tauri_plugin_updater::Result<Option<Update>> {
    let exiting = app.clone();
    let update = app
        .updater_builder()
        .timeout(CHECK_TIMEOUT)
        // Installing ends the process without the usual goodbye.
        .on_before_exit(move || {
            if let Some(Err(err)) = exiting.try_state::<SettingsStore>().map(|s| s.save_now()) {
                log::error!("could not save settings: {err:#}");
            }
            exiting.cleanup_before_exit();
        })
        .build()?
        .check()
        .await?;
    // The timeout is for the question; a download may take as long as it needs.
    Ok(update.map(|mut u| {
        u.timeout = None;
        u
    }))
}

/// Tells about a new version once, if notifications are on.
fn notify<R: Runtime>(app: &AppHandle<R>, status: &Status) {
    let Status::Available { version, .. } = status else {
        return;
    };
    if !app.state::<SettingsStore>().get().notifications {
        return;
    }
    let announced = app
        .state::<Updates>()
        .lock()
        .announced
        .replace(version.clone());
    if announced.as_ref() != Some(version) {
        integration::notify_update(app, version);
    }
}

/// Downloads the version found, checks its signature, and hands over to its installer,
/// which closes Dropwheel and starts it again.
pub async fn install<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let found = app.state::<Updates>().lock().found.clone();
    let update = found.ok_or("Check for updates first.")?;
    if !is_installed() {
        return Err("This copy was not installed, so it cannot replace itself.".into());
    }
    if app.state::<Jobs>().any() {
        return Err("Wait for the running job to finish first.".into());
    }
    let version = update.version.clone();
    let downloading = |percent| Status::Downloading {
        version: version.clone(),
        percent,
    };
    if !app.state::<Updates>().claim(downloading(None)) {
        return Ok(());
    }
    announce(app, downloading(None));

    let mut received = 0u64;
    let mut shown = None;
    let result = update
        .download(
            |chunk, total| {
                received += chunk as u64;
                let percent = total
                    .filter(|t| *t > 0)
                    .map(|t| (received * 100 / t).min(100) as u8);
                if percent != shown {
                    shown = percent;
                    set(app, downloading(percent));
                }
            },
            || {},
        )
        .await;
    let result = match result {
        // A job may have started during the download, and installing would cut it off.
        Ok(_) if app.state::<Jobs>().any() => {
            set(
                app,
                Status::Available {
                    version: version.clone(),
                    installable: true,
                },
            );
            return Err("Wait for the running job to finish first.".into());
        }
        // On Windows this only returns when it fails.
        Ok(bytes) => update.install(bytes),
        Err(err) => Err(err),
    };
    if let Err(err) = result {
        log::error!("updates: could not install {version}: {err}");
        set(
            app,
            Status::Failed {
                message: format!("Could not install version {version}."),
            },
        );
    }
    Ok(())
}

/// Opens the latest release in the browser.
pub fn open_releases() {
    integration::open(Path::new(RELEASES_URL));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_as_the_settings_window_reads_it() {
        let json = |s: Status| serde_json::to_string(&s).unwrap_or_default();
        assert_eq!(json(Status::Off), r#"{"state":"off"}"#);
        assert_eq!(
            json(Status::Available {
                version: "1.2.0".into(),
                installable: true
            }),
            r#"{"state":"available","version":"1.2.0","installable":true}"#
        );
    }

    #[test]
    fn one_thing_at_a_time() {
        let updates = Updates::default();
        assert!(updates.claim(Status::Checking));
        assert!(!updates.claim(Status::Checking));
        updates.lock().status = Status::Current;
        assert!(updates.claim(Status::Checking));
        updates.lock().status = Status::Off;
        assert!(!updates.claim(Status::Checking));
    }

    #[test]
    fn the_configured_endpoint_is_this_repository() {
        let config = include_str!("../tauri.conf.json");
        let base = RELEASES_URL.trim_end_matches("/latest");
        assert!(config.contains(&format!("{base}/latest/download/latest.json")));
    }
}
