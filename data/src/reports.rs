//! Saved daily reports: `reports/YYYY-MM-DD.md` in the data folder, written
//! by `orbit-tape report`. The app lists, shows and deletes them.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::config::shared_file;

/// Folder under the data folder.
pub const REPORTS_DIR: &str = "reports";

/// File in the data folder that says which reports were seen, shared by the
/// app and the panel tray icon (`orbit-tape watch`).
pub const SEEN_FILE: &str = "reports-seen.json";

/// Reports saved or changed after `seen_ms` (ms since the Unix epoch) count
/// as unread.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Seen {
    seen_ms: u64,
}

/// One saved report file.
#[derive(Debug, Clone, PartialEq)]
pub struct ReportFile {
    pub date: NaiveDate,
    pub path: PathBuf,
    /// Last change, in ms since the Unix epoch (0 when unknown).
    pub modified_ms: u64,
}

/// The reports folder.
pub fn dir() -> PathBuf {
    crate::data_path(Some(REPORTS_DIR))
}

/// The shared "reports seen" file.
pub fn seen_path() -> PathBuf {
    crate::data_path(Some(SEEN_FILE))
}

/// Reports changed after this (ms since the Unix epoch) are unread. A
/// missing or broken file gives 0.
pub fn seen_ms() -> u64 {
    seen_ms_in(&seen_path())
}

pub fn seen_ms_in(path: &Path) -> u64 {
    shared_file::read::<Seen>(path).map_or(0, |seen| seen.seen_ms)
}

/// Marks the reports changed up to `ms` as seen; the mark never moves back.
/// Returns the saved mark.
pub fn mark_seen(ms: u64) -> std::io::Result<u64> {
    mark_seen_in(&seen_path(), ms)
}

pub fn mark_seen_in(path: &Path, ms: u64) -> std::io::Result<u64> {
    shared_file::update(path, |seen: &mut Seen| {
        seen.seen_ms = seen.seen_ms.max(ms);
        seen.seen_ms
    })
}

/// How many of `files` changed after `seen_ms`.
pub fn unread(files: &[ReportFile], seen_ms: u64) -> usize {
    files
        .iter()
        .filter(|file| file.modified_ms > seen_ms)
        .count()
}

/// The latest change of any of `files`, in ms since the Unix epoch.
pub fn last_change_ms(files: &[ReportFile]) -> u64 {
    files.iter().map(|file| file.modified_ms).max().unwrap_or(0)
}

/// The reports in `dir`, newest date first. Files not named like
/// `2026-12-07.md` are left out; a missing folder gives none.
pub fn list_in(dir: &Path) -> Vec<ReportFile> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<ReportFile> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()? != "md" {
                return None;
            }
            let date = NaiveDate::parse_from_str(path.file_stem()?.to_str()?, "%Y-%m-%d").ok()?;
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified_ms = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |since| since.as_millis() as u64);
            Some(ReportFile {
                date,
                path,
                modified_ms,
            })
        })
        .collect();
    files.sort_by_key(|file| std::cmp::Reverse(file.date));
    files
}

/// The report file for `date` in `dir`.
pub fn path_in(dir: &Path, date: NaiveDate) -> PathBuf {
    dir.join(format!("{date}.md"))
}

/// Deletes the report for `date` in `dir`; a missing file is not an error.
pub fn delete_in(dir: &Path, date: NaiveDate) -> std::io::Result<()> {
    match std::fs::remove_file(path_in(dir, date)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// A short line to tell reports apart: the first line with text, without
/// Markdown marks, cut to `max` characters.
pub fn headline(markdown: &str, max: usize) -> String {
    let line = markdown
        .lines()
        .map(|line| {
            line.trim()
                .trim_start_matches(['#', '-', '>', ' '])
                .replace("**", "")
                .replace('`', "")
        })
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    let line = line.trim();
    if line.chars().count() <= max {
        return line.to_owned();
    }
    let cut: String = line.chars().take(max.saturating_sub(3)).collect();
    format!("{}...", cut.trim_end())
}

/// Now, in ms since the Unix epoch.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("orbit-tape-reports-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn lists_dated_reports_newest_first() {
        let dir = temp_dir("list");
        for name in ["2026-12-06.md", "2026-12-07.md", "2026-11-30.md"] {
            std::fs::write(dir.join(name), "report").unwrap();
        }
        // Not reports: wrong name, wrong extension, a folder.
        std::fs::write(dir.join("notes.md"), "x").unwrap();
        std::fs::write(dir.join("2026-12-05.txt"), "x").unwrap();
        std::fs::create_dir(dir.join("2026-12-04.md")).unwrap();

        let dates: Vec<String> = list_in(&dir)
            .iter()
            .map(|file| file.date.to_string())
            .collect();
        assert_eq!(dates, ["2026-12-07", "2026-12-06", "2026-11-30"]);
        assert!(list_in(&dir).iter().all(|file| file.modified_ms > 0));
        assert!(list_in(&dir.join("missing")).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn deletes_one_report_and_ignores_a_missing_one() {
        let dir = temp_dir("delete");
        let date = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
        std::fs::write(path_in(&dir, date), "report").unwrap();
        delete_in(&dir, date).unwrap();
        assert!(list_in(&dir).is_empty());
        delete_in(&dir, date).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn seen_mark_only_moves_forward() {
        let dir = temp_dir("seen");
        let path = dir.join(SEEN_FILE);
        assert_eq!(seen_ms_in(&path), 0);
        assert_eq!(mark_seen_in(&path, 50).unwrap(), 50);
        assert_eq!(mark_seen_in(&path, 20).unwrap(), 50);
        assert_eq!(seen_ms_in(&path), 50);
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(seen_ms_in(&path), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn counts_reports_changed_after_the_mark() {
        let file = |day: u32, modified_ms: u64| ReportFile {
            date: NaiveDate::from_ymd_opt(2026, 12, day).unwrap(),
            path: PathBuf::new(),
            modified_ms,
        };
        let files = [file(7, 300), file(6, 200), file(5, 100)];
        assert_eq!(unread(&files, 150), 2);
        assert_eq!(unread(&files, 300), 0);
        assert_eq!(last_change_ms(&files), 300);
        assert_eq!(last_change_ms(&[]), 0);
    }

    #[test]
    fn headline_is_the_first_text_line_without_marks() {
        let report = "\n**Regime:** BTC and ETH 12H bias are both bearish.\n\nmore";
        assert_eq!(
            headline(report, 80),
            "Regime: BTC and ETH 12H bias are both bearish."
        );
        assert_eq!(headline(report, 16), "Regime: BTC a...");
        assert_eq!(headline("# Title", 80), "Title");
        assert_eq!(headline("", 80), "");
    }
}
