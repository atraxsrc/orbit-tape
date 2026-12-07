//! Panel tray icon (a StatusNotifierItem), run by `orbit-tape watch`.
//!
//! Three candles in the COSMIC theme's text color (derived from the
//! interface text tint, like the panel's own icons), with a dot in
//! the accent color while fired alerts or daily reports are unread. The
//! menu lists the latest alerts and report, opens or closes the app and
//! marks them read. Everything comes from the files the app shares
//! (`alert-history.json`, the reports folder, `reports-seen.json`), so the
//! tray and the app's sidebar badges stay in step. The theme and the files are read again every 2 seconds.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::NaiveDate;
use data::config::alert_history::{AlertHistory, FiredAlert};
use data::config::cosmic::TrayColors;
use data::config::shared_file;
use iced_core::Color;
use ksni::blocking::TrayMethods;

const POLL: Duration = Duration::from_secs(2);
/// Fired alerts listed in the menu.
const MENU_ALERTS: usize = 5;
/// Characters of the report headline in the menu.
const HEADLINE_CHARS: usize = 60;
/// Icon sizes offered to the panel, in pixels.
const ICON_SIZES: [i32; 6] = [16, 22, 24, 32, 48, 64];

/// Starts the tray on its own thread. Failures are logged and leave the
/// watcher running without a tray.
pub fn start() {
    let spawned = std::thread::Builder::new()
        .name("tray".to_owned())
        .spawn(run);
    if let Err(error) = spawned {
        log::warn!("tray icon: could not start its thread: {error}");
    }
}

fn run() {
    let mut reader = Reader::default();
    let tray = Tray {
        shown: reader.read(),
    };
    // The watcher starts at login, maybe before the panel: wait for it
    // instead of giving up.
    let handle = match tray.assume_sni_available(true).spawn() {
        Ok(handle) => handle,
        Err(error) => {
            log::warn!("tray icon not shown: {error}");
            return;
        }
    };
    log::info!("tray icon started");
    loop {
        std::thread::sleep(POLL);
        let shown = reader.read();
        let alive = handle.update(|tray| {
            if tray.shown != shown {
                tray.shown = shown;
            }
        });
        if alive.is_none() {
            log::warn!("tray icon stopped");
            return;
        }
    }
}

/// What the tray shows.
#[derive(Debug, Clone, PartialEq, Default)]
struct Shown {
    /// `None` when the COSMIC theme can't be read.
    colors: Option<TrayColors>,
    unread_alerts: usize,
    /// Newest first, at most [`MENU_ALERTS`].
    alerts: Vec<FiredAlert>,
    unread_reports: usize,
    /// Latest change of any report, ms since the Unix epoch.
    reports_changed_ms: u64,
    latest_report: Option<LatestReport>,
    app_open: bool,
}

impl Shown {
    fn unread(&self) -> bool {
        self.unread_alerts > 0 || self.unread_reports > 0
    }
}

#[derive(Debug, Clone, PartialEq)]
struct LatestReport {
    date: NaiveDate,
    path: PathBuf,
    modified_ms: u64,
    headline: String,
}

/// Reads [`Shown`], parsing the alert history and the newest report only
/// when they changed.
#[derive(Default)]
struct Reader {
    history_stamp: Option<(std::time::SystemTime, u64)>,
    history: Option<(usize, Vec<FiredAlert>)>,
    latest_report: Option<LatestReport>,
}

impl Reader {
    fn read(&mut self) -> Shown {
        let colors = match TrayColors::load() {
            Ok(colors) => Some(colors),
            Err(error) => {
                log::debug!("tray icon: COSMIC theme not read: {error}");
                None
            }
        };

        let stamp = shared_file::modified(&AlertHistory::path());
        if self.history.is_none() || stamp != self.history_stamp {
            self.history_stamp = stamp;
            let history = AlertHistory::load();
            self.history = Some((
                history.unread(),
                history.entries().take(MENU_ALERTS).cloned().collect(),
            ));
        }
        let (unread_alerts, alerts) = self.history.clone().unwrap_or_default();

        let files = data::reports::list_in(&data::reports::dir());
        let seen_ms = data::reports::seen_ms();
        self.latest_report = files.first().map(|file| match &self.latest_report {
            Some(known) if known.path == file.path && known.modified_ms == file.modified_ms => {
                known.clone()
            }
            _ => LatestReport {
                date: file.date,
                path: file.path.clone(),
                modified_ms: file.modified_ms,
                headline: std::fs::read_to_string(&file.path)
                    .map(|text| data::reports::headline(&text, HEADLINE_CHARS))
                    .unwrap_or_default(),
            },
        });

        Shown {
            colors,
            unread_alerts,
            alerts,
            unread_reports: data::reports::unread(&files, seen_ms),
            reports_changed_ms: data::reports::last_change_ms(&files),
            latest_report: self.latest_report.clone(),
            app_open: app_is_open(),
        }
    }
}

/// The app window holds the `app.lock` lock while it runs.
fn app_is_open() -> bool {
    matches!(shared_file::try_lock(&data::app_running_path()), Ok(None))
}

struct Tray {
    shown: Shown,
}

impl Tray {
    fn mark_all_read(&mut self) {
        if let Err(error) = AlertHistory::mark_read_saved() {
            log::warn!("tray icon: could not mark the alerts read: {error}");
        } else {
            self.shown.unread_alerts = 0;
        }
        if let Err(error) = data::reports::mark_seen(self.shown.reports_changed_ms) {
            log::warn!("tray icon: could not mark the reports read: {error}");
        } else {
            self.shown.unread_reports = 0;
        }
    }
}

impl ksni::Tray for Tray {
    // Panels that send a click instead of opening the menu (KDE) open it too.
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        crate::APP_ID.to_owned()
    }

    fn title(&self) -> String {
        "Orbit Tape".to_owned()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let colors = self.shown.colors.unwrap_or(FALLBACK_COLORS);
        let unread = self.shown.unread();
        ICON_SIZES
            .iter()
            .map(|&size| icon(size, colors, unread))
            .collect()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Orbit Tape".to_owned(),
            description: summary(&self.shown),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{MenuItem, StandardItem};

        let label = |text: String| -> MenuItem<Self> {
            StandardItem {
                label: text,
                enabled: false,
                ..Default::default()
            }
            .into()
        };

        let mut items = vec![label(summary(&self.shown)), MenuItem::Separator];

        if self.shown.alerts.is_empty() {
            items.push(label("No alerts have fired yet".to_owned()));
        } else {
            for (index, alert) in self.shown.alerts.iter().enumerate() {
                items.push(label(alert_line(alert, index < self.shown.unread_alerts)));
            }
        }
        items.push(MenuItem::Separator);

        match &self.shown.latest_report {
            Some(report) => {
                let path = report.path.clone();
                let unread = if self.shown.unread_reports > 0 {
                    "\u{25CF} "
                } else {
                    ""
                };
                items.push(label(format!("{unread}Report {}", report.date)));
                if !report.headline.is_empty() {
                    items.push(label(report.headline.clone()));
                }
                items.push(
                    StandardItem {
                        label: "Open latest report".to_owned(),
                        icon_name: "text-x-generic".to_owned(),
                        activate: Box::new(move |_: &mut Self| open_report(&path)),
                        ..Default::default()
                    }
                    .into(),
                );
            }
            None => items.push(label("No daily reports yet".to_owned())),
        }
        items.push(MenuItem::Separator);

        items.push(if self.shown.app_open {
            StandardItem {
                label: "Close Orbit Tape".to_owned(),
                icon_name: "window-close".to_owned(),
                activate: Box::new(|_: &mut Self| close_app()),
                ..Default::default()
            }
            .into()
        } else {
            StandardItem {
                label: "Open Orbit Tape".to_owned(),
                icon_name: crate::APP_ID.to_owned(),
                activate: Box::new(|_: &mut Self| open_app()),
                ..Default::default()
            }
            .into()
        });
        items.push(
            StandardItem {
                label: "Mark all read".to_owned(),
                enabled: self.shown.unread(),
                icon_name: "mail-mark-read".to_owned(),
                activate: Box::new(Self::mark_all_read),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}

/// "2 unread alerts, 1 unread report", or "Nothing unread".
fn summary(shown: &Shown) -> String {
    let count = |n: usize, what: &str| {
        let s = if n == 1 { "" } else { "s" };
        format!("{n} unread {what}{s}")
    };
    match (shown.unread_alerts, shown.unread_reports) {
        (0, 0) => "Nothing unread".to_owned(),
        (alerts, 0) => count(alerts, "alert"),
        (0, reports) => count(reports, "report"),
        (alerts, reports) => format!("{}, {}", count(alerts, "alert"), count(reports, "report")),
    }
}

/// "● BTCUSDT 1h  Crossed 100000  07 Dec 14:05".
fn alert_line(alert: &FiredAlert, unread: bool) -> String {
    let time = chrono::DateTime::from_timestamp_millis(alert.fired_at as i64)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%d %b %H:%M")
                .to_string()
        })
        .unwrap_or_default();
    let dot = if unread { "\u{25CF} " } else { "" };
    format!(
        "{dot}{} {}  {}  {time}",
        alert.symbol, alert.basis, alert.condition
    )
}

fn open_report(path: &Path) {
    if let Err(error) = data::open_url(&path.to_string_lossy()) {
        log::warn!("tray icon: could not open the report: {error}");
    }
}

/// Asks the open app to close; it saves its layout like on its close button.
/// The watcher and this icon keep running.
fn close_app() {
    if let Err(error) = data::request_app_close() {
        log::warn!("tray icon: could not ask the app to close: {error}");
    }
}

/// Starts the app (this same binary with no arguments), detached.
fn open_app() {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            log::warn!("tray icon: could not find the app: {error}");
            return;
        }
    };
    let spawned = std::process::Command::new(&exe)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    match spawned {
        // Reap it when it exits, so it does not stay a zombie.
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(error) => log::warn!("tray icon: could not start {}: {error}", exe.display()),
    }
}

/// Outside COSMIC (or with an unreadable theme): light gray candles, the
/// app icon's gold for the dot.
const FALLBACK_COLORS: TrayColors = TrayColors {
    text: Color::from_rgb(0.85, 0.85, 0.85),
    accent: Color::from_rgb(0.949, 0.757, 0.306),
};

/// A rounded rectangle in the app icon's 512-unit space.
struct RoundRect {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
}

impl RoundRect {
    fn contains(&self, x: f32, y: f32) -> bool {
        if x < self.x0 || x > self.x1 || y < self.y0 || y > self.y1 {
            return false;
        }
        let r = self.radius;
        let cx = x.clamp(self.x0 + r, self.x1 - r);
        let cy = y.clamp(self.y0 + r, self.y1 - r);
        (x - cx).powi(2) + (y - cy).powi(2) <= r * r
    }
}

/// One candle of the app icon (assets/app-icon/orbit-tape.svg).
struct Candle {
    wick: RoundRect,
    body: RoundRect,
    /// Up candles are filled; the down candle is an outline, so it still
    /// reads in one color.
    up: bool,
}

/// Outline width of the down candle's body, in icon units.
const OUTLINE: f32 = 22.0;

fn candles() -> [Candle; 3] {
    let candle = |x: f32, wick_top: f32, wick_bottom: f32, top: f32, height: f32, up| Candle {
        wick: RoundRect {
            x0: x - 9.0,
            y0: wick_top - 9.0,
            x1: x + 9.0,
            y1: wick_bottom + 9.0,
            radius: 9.0,
        },
        body: RoundRect {
            x0: x - 32.0,
            y0: top,
            x1: x + 32.0,
            y1: top + height,
            radius: 12.0,
        },
        up,
    };
    [
        candle(174.0, 206.0, 350.0, 232.0, 96.0, true),
        candle(256.0, 160.0, 318.0, 182.0, 108.0, false),
        candle(338.0, 118.0, 282.0, 138.0, 122.0, true),
    ]
}

fn covered(candles: &[Candle], x: f32, y: f32) -> bool {
    candles.iter().any(|candle| {
        if candle.body.contains(x, y) {
            if candle.up {
                return true;
            }
            let hole = RoundRect {
                x0: candle.body.x0 + OUTLINE,
                y0: candle.body.y0 + OUTLINE,
                x1: candle.body.x1 - OUTLINE,
                y1: candle.body.y1 - OUTLINE,
                radius: 4.0,
            };
            return !hole.contains(x, y);
        }
        candle.wick.contains(x, y)
    })
}

/// The tray icon as ARGB32 pixels (network byte order), `size` square.
fn icon(size: i32, colors: TrayColors, unread: bool) -> ksni::Icon {
    const SUPERSAMPLE: i32 = 4;
    // Bounding box of the candles in icon units, centered with a margin.
    const BOX: (f32, f32, f32, f32) = (133.0, 109.0, 246.0, 250.0);
    let candles = candles();
    let side = size as f32;
    let scale = BOX.2.max(BOX.3) / (side * 0.92);
    let origin_x = BOX.0 - (side * scale - BOX.2) / 2.0;
    let origin_y = BOX.1 - (side * scale - BOX.3) / 2.0;
    let (dot_x, dot_y, dot_r) = (side * 0.8, side * 0.2, side * 0.2);

    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let mut hits = 0;
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let fx = px as f32 + (sx as f32 + 0.5) / SUPERSAMPLE as f32;
                    let fy = py as f32 + (sy as f32 + 0.5) / SUPERSAMPLE as f32;
                    if covered(&candles, origin_x + fx * scale, origin_y + fy * scale) {
                        hits += 1;
                    }
                }
            }
            let mut alpha = hits as f32 / (SUPERSAMPLE * SUPERSAMPLE) as f32;
            let mut color = colors.text;
            if unread {
                let distance =
                    ((px as f32 + 0.5 - dot_x).powi(2) + (py as f32 + 0.5 - dot_y).powi(2)).sqrt();
                // The dot, with a clear ring around it so it stands apart.
                if distance < dot_r + 1.5 {
                    alpha = (dot_r + 0.5 - distance).clamp(0.0, 1.0);
                    color = colors.accent;
                }
            }
            let [r, g, b, _] = color.into_rgba8();
            data.extend_from_slice(&[(alpha * 255.0).round() as u8, r, g, b]);
        }
    }
    ksni::Icon {
        width: size,
        height: size,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLORS: TrayColors = TrayColors {
        text: Color::from_rgb(0.0, 1.0, 0.0),
        accent: Color::from_rgb(1.0, 0.0, 0.0),
    };

    fn pixel(icon: &ksni::Icon, x: i32, y: i32) -> [u8; 4] {
        let at = ((y * icon.width + x) * 4) as usize;
        icon.data[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn icon_is_argb_in_the_text_color_with_an_accent_dot_when_unread() {
        for size in ICON_SIZES {
            let icon = icon(size, COLORS, false);
            assert_eq!(icon.data.len(), (size * size * 4) as usize);
            let opaque: Vec<[u8; 4]> = icon
                .data
                .chunks(4)
                .filter(|p| p[0] == 255)
                .map(|p| p.try_into().unwrap())
                .collect();
            assert!(!opaque.is_empty());
            assert!(opaque.iter().all(|p| *p == [255, 0, 255, 0]));
        }
        let read = icon(32, COLORS, false);
        let unread = icon(32, COLORS, true);
        // The dot's center, top right.
        assert_eq!(pixel(&unread, 25, 6), [255, 255, 0, 0]);
        assert_ne!(pixel(&read, 25, 6), [255, 255, 0, 0]);
        // Corners stay clear.
        assert_eq!(pixel(&read, 0, 31)[0], 0);
    }

    #[test]
    fn down_candle_is_hollow() {
        let candles = candles();
        // Middle of each body.
        assert!(covered(&candles, 174.0, 280.0));
        assert!(!covered(&candles, 256.0, 236.0));
        assert!(covered(&candles, 226.0, 236.0));
        assert!(covered(&candles, 338.0, 200.0));
    }

    #[test]
    fn summary_counts_alerts_and_reports() {
        let shown = |unread_alerts, unread_reports| Shown {
            unread_alerts,
            unread_reports,
            ..Default::default()
        };
        assert_eq!(summary(&shown(0, 0)), "Nothing unread");
        assert_eq!(summary(&shown(1, 0)), "1 unread alert");
        assert_eq!(summary(&shown(0, 2)), "2 unread reports");
        assert_eq!(summary(&shown(3, 1)), "3 unread alerts, 1 unread report");
        assert!(!shown(0, 0).unread());
        assert!(shown(0, 1).unread());
    }
}
