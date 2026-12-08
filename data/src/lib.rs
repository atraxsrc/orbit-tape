pub mod aggr;
pub mod audio;
pub mod candle_icon;
pub mod chart;
pub mod config;
pub mod inbox;
pub mod indicator_updates;
pub mod layout;
pub mod log;
pub mod metadata;
pub mod migration;
pub mod panel;
pub mod reports;
pub mod stream;
pub mod tickers_table;
pub mod util;
pub mod watchlist;

use std::fs::File;
use std::io::{Read, Write};
use std::path::PathBuf;

pub use audio::AudioStream;
pub use chart::kline::indicators::{
    IndicatorCatalogPaths, initialize_indicator_catalog, initialize_indicator_catalog_with_paths,
};
pub use config::ScaleFactor;
pub use config::network::{Network, TradeFetchMode};
pub use config::sidebar::{self, Sidebar};
pub use config::state::{BootSettings, Layouts, State};
pub use config::theme::Theme;
pub use config::timezone::UserTimezone;

#[doc(hidden)]
pub use ::exchange;
use ::log::{error, info, warn};
#[doc(hidden)]
pub use ::serde;
pub use layout::{Dashboard, Layout, Pane};
pub use metadata::{MarketMetadata, MetadataSource};

use crate::layout::pane::VisualConfig;

pub const SAVED_STATE_PATH: &str = "saved-state.json";

/// The app window holds the lock of this file (`app.lock`) while it runs,
/// so the panel tray icon can tell whether the app is open.
pub const APP_RUNNING_PATH: &str = "app";

pub fn app_running_path() -> PathBuf {
    data_path(Some(APP_RUNNING_PATH))
}

/// The COSMIC panel applet holds a shared lock on this file (`applet.lock`)
/// while it runs, so the tray icon can hide meanwhile. Shared, so the
/// applets of several panels or screens can all hold it.
pub const APPLET_RUNNING_PATH: &str = "applet";

pub fn applet_running_path() -> PathBuf {
    data_path(Some(APPLET_RUNNING_PATH))
}

/// The panel tray icon's "Close Orbit Tape" writes this file; the app checks
/// for it and closes the way its window's close button does.
pub const APP_CLOSE_REQUEST_PATH: &str = "app-close-request";

pub fn app_close_request_path() -> PathBuf {
    data_path(Some(APP_CLOSE_REQUEST_PATH))
}

/// Asks the running app to close.
pub fn request_app_close() -> std::io::Result<()> {
    std::fs::write(app_close_request_path(), b"close\n")
}

/// Whether a close request was written at or after `since` (when the app
/// started, so an old request does not close a new app). Takes the request
/// away when there is one.
pub fn take_app_close_request(since: std::time::SystemTime) -> bool {
    take_close_request_at(&app_close_request_path(), since)
}

fn take_close_request_at(path: &std::path::Path, since: std::time::SystemTime) -> bool {
    let Ok(modified) = std::fs::metadata(path).and_then(|meta| meta.modified()) else {
        return false;
    };
    let _ = std::fs::remove_file(path);
    modified >= since
}

/// The panel applet's and tray icon's "Open Orbit Tape" write this file
/// while the app runs; the app checks for it and brings its window to the
/// front. It holds the xdg-activation token of the click, or nothing.
pub const APP_SHOW_REQUEST_PATH: &str = "app-show-request";

pub fn app_show_request_path() -> PathBuf {
    data_path(Some(APP_SHOW_REQUEST_PATH))
}

/// A request to bring the app's window to the front.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShowRequest {
    /// The activation token the panel gave for the click: on Wayland, a
    /// window may only take the focus with one.
    pub token: Option<String>,
}

/// Asks the running app to bring its window to the front, with the
/// activation `token` of the click when there is one.
pub fn request_app_show(token: Option<&str>) -> std::io::Result<()> {
    write_show_request_at(&app_show_request_path(), token)
}

/// A show request written at or after `since` (when the app started), and
/// takes it away.
pub fn take_app_show_request(since: std::time::SystemTime) -> Option<ShowRequest> {
    take_show_request_at(&app_show_request_path(), since)
}

/// Written whole and renamed into place, so the app never reads half a
/// token.
fn write_show_request_at(path: &std::path::Path, token: Option<&str>) -> std::io::Result<()> {
    let partial = path.with_extension("partial");
    std::fs::write(&partial, token.unwrap_or_default())?;
    std::fs::rename(&partial, path)
}

fn take_show_request_at(
    path: &std::path::Path,
    since: std::time::SystemTime,
) -> Option<ShowRequest> {
    let modified = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()?;
    let token = std::fs::read_to_string(path).unwrap_or_default();
    let _ = std::fs::remove_file(path);
    let token = Some(token.trim().to_owned()).filter(|token| !token.is_empty());
    (modified >= since).then_some(ShowRequest { token })
}

#[derive(Debug, Clone)]
pub enum PaneSettingsSnapshot {
    Heatmap(chart::heatmap::SettingsSnapshot),
    Kline(chart::kline::SettingsSnapshot),
    TimeAndSales(Option<panel::timesales::Config>),
    Ladder(Option<panel::ladder::Config>),
}

impl PaneSettingsSnapshot {
    pub fn visual_config(&self) -> Option<VisualConfig> {
        match self {
            Self::Heatmap(snapshot) => snapshot.config.map(VisualConfig::Heatmap),
            Self::TimeAndSales(config) => config.map(VisualConfig::TimeAndSales),
            Self::Ladder(config) => config.map(VisualConfig::Ladder),
            Self::Kline(_) => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum PaneSettingsTransfer {
    Visual(Option<VisualConfig>),
    Kline,
}

#[derive(thiserror::Error, Debug, Clone)]
pub enum InternalError {
    #[error("Fetch error: {0}")]
    Fetch(String),
    #[error("Layout error: {0}")]
    Layout(String),
}

pub fn write_json_to_file(json: &str, file_name: &str) -> std::io::Result<()> {
    let path = data_path(Some(file_name));

    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "Invalid state file path")
    })?;

    if !parent.exists() {
        std::fs::create_dir_all(parent)?;
    }

    // Write to a temp file and rename so the previous good state survives a
    // crash or partial write.
    let tmp_path = path.with_extension("tmp");

    let write_result = File::create(&tmp_path).and_then(|mut file| {
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp_path, &path)
    });

    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(())
}

pub fn read_from_file(file_name: &str) -> Result<State, Box<dyn std::error::Error>> {
    let path = data_path(Some(file_name));

    let file_open_result = File::open(&path);
    let mut file = match file_open_result {
        Ok(file) => file,
        Err(e) => return Err(Box::new(e)),
    };

    let mut contents = String::new();
    if let Err(e) = file.read_to_string(&mut contents) {
        return Err(Box::new(e));
    }

    match serde_json::from_str(&contents) {
        Ok(state) => Ok(state),
        Err(e) => {
            // If parsing fails, backup the file
            drop(file); // Close the file before renaming

            // Create backup file with different name to prevent overwriting it
            let backup_file_name = if let Some(pos) = file_name.rfind('.') {
                format!("{}_old{}", &file_name[..pos], &file_name[pos..])
            } else {
                format!("{}_old", file_name)
            };

            let backup_path = data_path(Some(&backup_file_name));

            if let Err(rename_err) = std::fs::rename(&path, &backup_path) {
                warn!(
                    "Failed to backup corrupted state file '{}' to '{}': {}",
                    path.display(),
                    backup_path.display(),
                    rename_err
                );
            } else {
                info!(
                    "Backed up corrupted state file to '{}'. It can be restored manually.",
                    backup_path.display()
                );
            }

            Err(Box::new(e))
        }
    }
}

pub fn open_data_folder() -> Result<(), InternalError> {
    let pathbuf = data_path(None);

    if pathbuf.exists() {
        if let Err(err) = open::that(&pathbuf) {
            Err(InternalError::Layout(format!(
                "Failed to open data folder: {:?}, error: {}",
                pathbuf, err
            )))
        } else {
            info!("Opened data folder: {:?}", pathbuf);
            Ok(())
        }
    } else {
        Err(InternalError::Layout(format!(
            "Data folder does not exist: {:?}",
            pathbuf
        )))
    }
}

pub fn open_url(url: &str) -> Result<(), InternalError> {
    if let Err(err) = open::that(url) {
        Err(InternalError::Layout(format!(
            "Failed to open URL '{}': {}",
            url, err
        )))
    } else {
        info!("Opened URL: {url}");
        Ok(())
    }
}

/// Folder name under the XDG data directory.
pub const APP_DIR_NAME: &str = "orbit-tape";

/// Overrides the data directory (all settings, layouts, indicators, logs).
pub const DATA_PATH_ENV: &str = "ORBIT_TAPE_DATA_PATH";

pub fn data_path(path_name: Option<&str>) -> PathBuf {
    let root = data_root();
    match path_name {
        Some(name) => root.join(name),
        None => root,
    }
}

fn data_root() -> PathBuf {
    if let Some(path) = std::env::var_os(DATA_PATH_ENV)
        .or_else(|| std::env::var_os(migration::LEGACY_DATA_PATH_ENV))
    {
        return PathBuf::from(path);
    }
    dirs_next::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(APP_DIR_NAME)
}

fn cleanup_directory(data_path: &PathBuf) -> usize {
    if !data_path.exists() {
        warn!("Data path {:?} does not exist, skipping cleanup", data_path);
        return 0;
    }

    let re =
        regex::Regex::new(r".*-(\d{4}-\d{2}-\d{2})\.zip$").expect("Cleanup regex pattern is valid");
    let today = chrono::Local::now().date_naive();
    let mut deleted_files = Vec::new();

    let entries = match std::fs::read_dir(data_path) {
        Ok(entries) => entries,
        Err(e) => {
            error!("Failed to read data directory {:?}: {}", data_path, e);
            return 0;
        }
    };

    for entry in entries.filter_map(Result::ok) {
        let symbol_dir = match std::fs::read_dir(entry.path()) {
            Ok(dir) => dir,
            Err(e) => {
                error!("Failed to read symbol directory {:?}: {}", entry.path(), e);
                continue;
            }
        };

        for file in symbol_dir.filter_map(Result::ok) {
            let path = file.path();
            let Some(filename) = path.to_str() else {
                continue;
            };

            if let Some(cap) = re.captures(filename)
                && let Ok(file_date) = chrono::NaiveDate::parse_from_str(&cap[1], "%Y-%m-%d")
            {
                let days_old = today.signed_duration_since(file_date).num_days();
                if days_old > 4 {
                    if let Err(e) = std::fs::remove_file(&path) {
                        error!("Failed to remove old file {}: {}", filename, e);
                    } else {
                        deleted_files.push(filename.to_string());
                        info!("Removed old file: {}", filename);
                    }
                }
            }
        }
    }

    deleted_files.len()
}

pub fn load_boot_settings() -> BootSettings {
    read_from_file(SAVED_STATE_PATH)
        .map(|state| state.boot)
        .unwrap_or_default()
}

pub fn cleanup_old_market_data() -> usize {
    let paths = ["um", "cm"].map(|market_type| {
        data_path(Some(&format!(
            "market_data/binance/data/futures/{}/daily/aggTrades",
            market_type
        )))
    });

    let total_deleted: usize = paths.iter().map(cleanup_directory).sum();

    info!("File cleanup completed. Deleted {} files", total_deleted);
    total_deleted
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn close_request_counts_only_when_newer_and_is_taken_away() {
        let dir = std::env::temp_dir().join(format!("orbit-tape-close-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(APP_CLOSE_REQUEST_PATH);
        let long_ago = SystemTime::UNIX_EPOCH;
        let later = SystemTime::now() + Duration::from_secs(3600);

        assert!(!take_close_request_at(&path, long_ago));

        std::fs::write(&path, "close\n").unwrap();
        assert!(take_close_request_at(&path, long_ago));
        assert!(!path.exists());

        // Written before the app started: ignored, and cleared.
        std::fs::write(&path, "close\n").unwrap();
        assert!(!take_close_request_at(&path, later));
        assert!(!path.exists());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn show_request_carries_its_token_and_is_taken_away() {
        let dir = std::env::temp_dir().join(format!("orbit-tape-show-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(APP_SHOW_REQUEST_PATH);
        let long_ago = SystemTime::UNIX_EPOCH;
        let later = SystemTime::now() + Duration::from_secs(3600);

        assert_eq!(take_show_request_at(&path, long_ago), None);

        write_show_request_at(&path, Some("token-1")).unwrap();
        assert_eq!(
            take_show_request_at(&path, long_ago),
            Some(ShowRequest {
                token: Some("token-1".to_owned())
            })
        );
        assert!(!path.exists());
        assert!(!path.with_extension("partial").exists());

        // The tray icon has no token.
        write_show_request_at(&path, None).unwrap();
        assert_eq!(
            take_show_request_at(&path, long_ago),
            Some(ShowRequest { token: None })
        );

        // Written before the app started: ignored, and cleared.
        write_show_request_at(&path, Some("token-2")).unwrap();
        assert_eq!(take_show_request_at(&path, later), None);
        assert!(!path.exists());

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
