//! What Orbit Tape's panel icons show: the latest fired alerts and daily
//! report, how many of each are unread, and whether the app is open. All
//! of it comes from the files the app shares (`alert-history.json`, the
//! reports folder, `reports-seen.json`, `app.lock`), so the tray icon of
//! `orbit-tape watch`, the COSMIC panel applet and the app's sidebar badges
//! stay in step.
//!
//! The panel applet holds a shared lock on `applet.lock` while it runs; the
//! tray icon hides meanwhile, so the panel shows Orbit Tape once.

use std::io;
use std::path::PathBuf;
use std::time::SystemTime;

use chrono::NaiveDate;

use crate::config::alert_history::{AlertHistory, FiredAlert};
use crate::config::shared_file;

/// Fired alerts listed, newest first.
pub const LISTED_ALERTS: usize = 5;
/// Characters of the report headline.
pub const HEADLINE_CHARS: usize = 60;

/// What the panel icons show.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Inbox {
    pub unread_alerts: usize,
    /// Newest first, at most [`LISTED_ALERTS`].
    pub alerts: Vec<FiredAlert>,
    pub unread_reports: usize,
    /// Latest change of any report, ms since the Unix epoch.
    pub reports_changed_ms: u64,
    pub latest_report: Option<LatestReport>,
    pub app_open: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LatestReport {
    pub date: NaiveDate,
    pub path: PathBuf,
    pub modified_ms: u64,
    /// The report's headline, at most [`HEADLINE_CHARS`] characters.
    pub headline: String,
}

impl Inbox {
    pub fn unread(&self) -> bool {
        self.unread_alerts > 0 || self.unread_reports > 0
    }

    /// Whether the alert at `index` of [`Self::alerts`] is unread (the
    /// unread ones are the newest).
    pub fn alert_unread(&self, index: usize) -> bool {
        index < self.unread_alerts
    }

    /// "2 unread alerts, 1 unread report", or "Nothing unread".
    pub fn summary(&self) -> String {
        let count = |n: usize, what: &str| {
            let s = if n == 1 { "" } else { "s" };
            format!("{n} unread {what}{s}")
        };
        match (self.unread_alerts, self.unread_reports) {
            (0, 0) => "Nothing unread".to_owned(),
            (alerts, 0) => count(alerts, "alert"),
            (0, reports) => count(reports, "report"),
            (alerts, reports) => {
                format!("{}, {}", count(alerts, "alert"), count(reports, "report"))
            }
        }
    }

    /// Marks every alert and report read, in the shared files and here.
    /// Failures are logged; what could be marked stays marked.
    pub fn mark_all_read(&mut self) {
        match AlertHistory::mark_read_saved() {
            Ok(_) => self.unread_alerts = 0,
            Err(error) => log::warn!("could not mark the alerts read: {error}"),
        }
        match crate::reports::mark_seen(self.reports_changed_ms) {
            Ok(_) => self.unread_reports = 0,
            Err(error) => log::warn!("could not mark the reports read: {error}"),
        }
    }
}

/// Reads the [`Inbox`], parsing the alert history and the newest report
/// only when they changed. Cheap enough to call every couple of seconds.
#[derive(Debug, Default)]
pub struct Reader {
    history_stamp: Option<(SystemTime, u64)>,
    history: Option<(usize, Vec<FiredAlert>)>,
    latest_report: Option<LatestReport>,
}

impl Reader {
    pub fn read(&mut self) -> Inbox {
        let stamp = shared_file::modified(&AlertHistory::path());
        if self.history.is_none() || stamp != self.history_stamp {
            self.history_stamp = stamp;
            let history = AlertHistory::load();
            self.history = Some((
                history.unread(),
                history.entries().take(LISTED_ALERTS).cloned().collect(),
            ));
        }
        let (unread_alerts, alerts) = self.history.clone().unwrap_or_default();

        let files = crate::reports::list_in(&crate::reports::dir());
        let seen_ms = crate::reports::seen_ms();
        self.latest_report = files.first().map(|file| match &self.latest_report {
            Some(known) if known.path == file.path && known.modified_ms == file.modified_ms => {
                known.clone()
            }
            _ => LatestReport {
                date: file.date,
                path: file.path.clone(),
                modified_ms: file.modified_ms,
                headline: std::fs::read_to_string(&file.path)
                    .map(|text| crate::reports::headline(&text, HEADLINE_CHARS))
                    .unwrap_or_default(),
            },
        });

        Inbox {
            unread_alerts,
            alerts,
            unread_reports: crate::reports::unread(&files, seen_ms),
            reports_changed_ms: crate::reports::last_change_ms(&files),
            latest_report: self.latest_report.clone(),
            app_open: app_is_open(),
        }
    }
}

/// The alert's market and timeframe: "BTCUSDT 1h".
pub fn alert_title(alert: &FiredAlert) -> String {
    format!("{} {}", alert.symbol, alert.basis)
}

/// When the alert fired, in local time: "07 Dec 14:05".
pub fn alert_time(alert: &FiredAlert) -> String {
    chrono::DateTime::from_timestamp_millis(alert.fired_at as i64)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%d %b %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// One menu line: "● BTCUSDT 1h  Crossed 100000  07 Dec 14:05".
pub fn alert_line(alert: &FiredAlert, unread: bool) -> String {
    let dot = if unread { "\u{25CF} " } else { "" };
    format!(
        "{dot}{}  {}  {}",
        alert_title(alert),
        alert.condition,
        alert_time(alert)
    )
}

/// Whether the app is open: its window holds the `app.lock` lock.
pub fn app_is_open() -> bool {
    matches!(shared_file::try_lock(&crate::app_running_path()), Ok(None))
}

/// Whether a panel applet is running: it holds a share of `applet.lock`.
pub fn applet_is_running() -> bool {
    matches!(
        shared_file::try_lock(&crate::applet_running_path()),
        Ok(None)
    )
}

/// Takes a share of `applet.lock` for a running panel applet, held until
/// dropped. `None` while someone holds the lock alone, which is a watcher
/// checking it for a moment: try again later.
pub fn hold_applet_lock() -> io::Result<Option<shared_file::Lock>> {
    shared_file::try_lock_shared(&crate::applet_running_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_counts_alerts_and_reports() {
        let inbox = |unread_alerts, unread_reports| Inbox {
            unread_alerts,
            unread_reports,
            ..Default::default()
        };
        assert_eq!(inbox(0, 0).summary(), "Nothing unread");
        assert_eq!(inbox(1, 0).summary(), "1 unread alert");
        assert_eq!(inbox(0, 2).summary(), "2 unread reports");
        assert_eq!(inbox(3, 1).summary(), "3 unread alerts, 1 unread report");
        assert!(!inbox(0, 0).unread());
        assert!(inbox(0, 1).unread());
        assert!(inbox(2, 0).alert_unread(1));
        assert!(!inbox(2, 0).alert_unread(2));
    }
}
