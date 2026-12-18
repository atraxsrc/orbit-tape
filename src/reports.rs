//! The saved daily reports (`data::reports`), parsed once for the report
//! pane and the sidebar list, and re-read when the folder changes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use data::reports::ReportFile;
use iced::widget::markdown;

/// Characters of the first line shown in the sidebar list.
const HEADLINE_CHARS: usize = 72;

/// One report, ready to show.
#[derive(Debug)]
pub struct Report {
    pub file: ReportFile,
    pub headline: String,
    pub content: markdown::Content,
}

impl Report {
    fn read(file: ReportFile) -> Self {
        let text = std::fs::read_to_string(&file.path)
            .unwrap_or_else(|error| format!("Could not read this report: {error}"));
        Report {
            headline: data::reports::headline(&text, HEADLINE_CHARS),
            content: markdown::Content::parse(data::reports::without_preface(&text)),
            file,
        }
    }
}

#[derive(Debug)]
pub struct Library {
    dir: PathBuf,
    /// Newest date first.
    reports: Vec<Report>,
}

impl Library {
    pub fn load() -> Self {
        Self::load_from(data::reports::dir())
    }

    pub fn load_from(dir: PathBuf) -> Self {
        let mut library = Library {
            dir,
            reports: Vec::new(),
        };
        library.refresh();
        library
    }

    /// Re-reads the folder, parsing only new or changed files. Returns
    /// whether anything changed.
    pub fn refresh(&mut self) -> bool {
        let files = data::reports::list_in(&self.dir);
        let unchanged = files.len() == self.reports.len()
            && files
                .iter()
                .zip(&self.reports)
                .all(|(file, report)| *file == report.file);
        if unchanged {
            return false;
        }
        let mut known: HashMap<NaiveDate, Report> = self
            .reports
            .drain(..)
            .map(|report| (report.file.date, report))
            .collect();
        self.reports = files
            .into_iter()
            .map(|file| match known.remove(&file.date) {
                Some(report) if report.file == file => report,
                _ => Report::read(file),
            })
            .collect();
        true
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn reports(&self) -> &[Report] {
        &self.reports
    }

    pub fn get(&self, date: NaiveDate) -> Option<&Report> {
        self.reports.iter().find(|report| report.file.date == date)
    }

    pub fn newest(&self) -> Option<&Report> {
        self.reports.first()
    }

    /// The report a pane shows: `wanted`, or the newest when that one is
    /// gone or none was picked.
    pub fn shown(&self, wanted: Option<NaiveDate>) -> Option<&Report> {
        wanted
            .and_then(|date| self.get(date))
            .or_else(|| self.newest())
    }

    /// The dates just older and just newer than `date`.
    pub fn neighbours(&self, date: NaiveDate) -> (Option<NaiveDate>, Option<NaiveDate>) {
        let Some(index) = self
            .reports
            .iter()
            .position(|report| report.file.date == date)
        else {
            return (None, None);
        };
        let date_at = |index: usize| self.reports.get(index).map(|report| report.file.date);
        (date_at(index + 1), index.checked_sub(1).and_then(date_at))
    }

    /// Reports saved or changed after `seen_ms`.
    pub fn unread(&self, seen_ms: u64) -> usize {
        self.reports
            .iter()
            .filter(|report| report.file.modified_ms > seen_ms)
            .count()
    }

    /// The latest change of any report, in ms since the Unix epoch.
    pub fn last_change_ms(&self) -> u64 {
        self.reports
            .iter()
            .map(|report| report.file.modified_ms)
            .max()
            .unwrap_or(0)
    }

    /// Deletes the report for `date` and re-reads the folder.
    pub fn delete(&mut self, date: NaiveDate) -> std::io::Result<()> {
        let result = data::reports::delete_in(&self.dir, date);
        self.refresh();
        result
    }

    /// Deletes every listed report and re-reads the folder.
    pub fn delete_all(&mut self) -> std::io::Result<()> {
        let dates: Vec<NaiveDate> = self.reports.iter().map(|report| report.file.date).collect();
        let mut result = Ok(());
        for date in dates {
            if let Err(error) = data::reports::delete_in(&self.dir, date) {
                result = Err(error);
            }
        }
        self.refresh();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
    }

    fn library(name: &str, days: &[u32]) -> Library {
        let dir =
            std::env::temp_dir().join(format!("orbit-tape-library-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for day in days {
            std::fs::write(
                dir.join(format!("{}.md", date(*day))),
                format!("**Regime:** day {day}\n\n- one\n- two\n"),
            )
            .unwrap();
        }
        Library::load_from(dir)
    }

    #[test]
    fn lists_newest_first_with_neighbours() {
        let library = library("neighbours", &[5, 7, 6]);
        assert_eq!(library.newest().unwrap().file.date, date(7));
        assert_eq!(library.newest().unwrap().headline, "Regime: day 7");
        assert_eq!(library.neighbours(date(7)), (Some(date(6)), None));
        assert_eq!(library.neighbours(date(6)), (Some(date(5)), Some(date(7))));
        assert_eq!(library.neighbours(date(5)), (None, Some(date(6))));
        assert_eq!(library.neighbours(date(1)), (None, None));
        std::fs::remove_dir_all(library.dir()).unwrap();
    }

    #[test]
    fn shown_falls_back_to_the_newest() {
        let library = library("shown", &[5, 6]);
        assert_eq!(library.shown(Some(date(5))).unwrap().file.date, date(5));
        assert_eq!(library.shown(Some(date(1))).unwrap().file.date, date(6));
        assert_eq!(library.shown(None).unwrap().file.date, date(6));
        std::fs::remove_dir_all(library.dir()).unwrap();
    }

    #[test]
    fn refresh_picks_up_new_and_deleted_reports() {
        let mut library = library("refresh", &[5]);
        assert!(!library.refresh(), "nothing changed");
        std::fs::write(library.dir().join(format!("{}.md", date(8))), "new").unwrap();
        assert!(library.refresh());
        assert_eq!(library.newest().unwrap().file.date, date(8));
        library.delete(date(8)).unwrap();
        assert_eq!(library.reports().len(), 1);
        library.delete_all().unwrap();
        assert!(library.reports().is_empty());
        std::fs::remove_dir_all(library.dir()).unwrap();
    }

    #[test]
    fn unread_counts_reports_changed_after_seen() {
        let library = library("unread", &[5, 6]);
        assert_eq!(library.unread(0), 2);
        assert_eq!(library.unread(library.last_change_ms()), 0);
        std::fs::remove_dir_all(library.dir()).unwrap();
    }
}
