//! Panel tray icon (a StatusNotifierItem), run by `orbit-tape watch`.
//!
//! Three candles in the COSMIC theme's text color (derived from the
//! interface text tint, like the panel's own icons), with a dot in
//! the accent color while fired alerts or daily reports are unread. The
//! menu lists the latest alerts and report, opens or closes the app and
//! marks them read. What it shows comes from [`data::inbox`], like the
//! COSMIC panel applet (`orbit-tape-applet`). While that applet runs, the
//! icon hides, so the panel shows Orbit Tape once; it comes back when the
//! applet is removed. The theme and the files are read again every 2
//! seconds.

use std::path::Path;
use std::time::Duration;

use data::candle_icon::{self, BOX, DOT, FILL};
use data::config::cosmic::TrayColors;
use data::inbox::{self, Inbox};
use iced_core::Color;
use ksni::blocking::TrayMethods;

const POLL: Duration = Duration::from_secs(2);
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
    let mut reader = inbox::Reader::default();
    let mut tray: Option<ksni::blocking::Handle<Tray>> = None;
    loop {
        if inbox::applet_is_running() {
            if let Some(handle) = tray.take() {
                handle.shutdown().wait();
                log::info!("tray icon hidden: the Orbit Tape panel applet shows it");
            }
        } else {
            let shown = Shown {
                colors: theme_colors(),
                inbox: reader.read(),
            };
            match &tray {
                Some(handle) => {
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
                // The watcher starts at login, maybe before the panel: wait
                // for it instead of giving up.
                None => match (Tray { shown }).assume_sni_available(true).spawn() {
                    Ok(handle) => {
                        log::info!("tray icon started");
                        tray = Some(handle);
                    }
                    Err(error) => {
                        log::warn!("tray icon not shown: {error}");
                        return;
                    }
                },
            }
        }
        std::thread::sleep(POLL);
    }
}

/// What the tray shows.
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    /// `None` when the COSMIC theme can't be read.
    colors: Option<TrayColors>,
    inbox: Inbox,
}

fn theme_colors() -> Option<TrayColors> {
    TrayColors::load()
        .map_err(|error| log::debug!("tray icon: COSMIC theme not read: {error}"))
        .ok()
}

struct Tray {
    shown: Shown,
}

impl Tray {
    fn mark_all_read(&mut self) {
        self.shown.inbox.mark_all_read();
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
        let unread = self.shown.inbox.unread();
        ICON_SIZES
            .iter()
            .map(|&size| icon(size, colors, unread))
            .collect()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Orbit Tape".to_owned(),
            description: self.shown.inbox.summary(),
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
        let shown = &self.shown.inbox;

        let mut items = vec![label(shown.summary()), MenuItem::Separator];

        if shown.alerts.is_empty() {
            items.push(label("No alerts have fired yet".to_owned()));
        } else {
            for (index, alert) in shown.alerts.iter().enumerate() {
                items.push(label(inbox::alert_line(alert, shown.alert_unread(index))));
            }
        }
        items.push(MenuItem::Separator);

        match &shown.latest_report {
            Some(report) => {
                let path = report.path.clone();
                let unread = if shown.unread_reports > 0 {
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

        // Open starts the app, or brings its window to the front while it
        // runs.
        items.push(
            StandardItem {
                label: "Open Orbit Tape".to_owned(),
                icon_name: crate::APP_ID.to_owned(),
                activate: Box::new(|state: &mut Self| {
                    if state.shown.inbox.app_open {
                        show_app();
                    } else {
                        open_app();
                    }
                }),
                ..Default::default()
            }
            .into(),
        );
        if shown.app_open {
            items.push(
                StandardItem {
                    label: "Close Orbit Tape".to_owned(),
                    icon_name: "window-close".to_owned(),
                    activate: Box::new(|_: &mut Self| close_app()),
                    ..Default::default()
                }
                .into(),
            );
        }
        items.push(
            StandardItem {
                label: "Mark all read".to_owned(),
                enabled: shown.unread(),
                icon_name: "mail-mark-read".to_owned(),
                activate: Box::new(Self::mark_all_read),
                ..Default::default()
            }
            .into(),
        );
        items
    }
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

/// Asks the running app to bring its window to the front. A tray menu
/// click comes with no activation token, so on Wayland the window asks
/// for attention instead.
fn show_app() {
    if let Err(error) = data::request_app_show(None) {
        log::warn!("tray icon: could not ask the app to show its window: {error}");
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

/// The tray icon as ARGB32 pixels (network byte order), `size` square.
fn icon(size: i32, colors: TrayColors, unread: bool) -> ksni::Icon {
    const SUPERSAMPLE: i32 = 4;
    let candles = candle_icon::candles();
    let side = size as f32;
    // The candles' box, centered with a margin.
    let scale = BOX.2.max(BOX.3) / (side * FILL);
    let origin_x = BOX.0 - (side * scale - BOX.2) / 2.0;
    let origin_y = BOX.1 - (side * scale - BOX.3) / 2.0;
    let (dot_x, dot_y, dot_r) = (side * DOT.0, side * DOT.1, side * DOT.2);

    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let mut hits = 0;
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let fx = px as f32 + (sx as f32 + 0.5) / SUPERSAMPLE as f32;
                    let fy = py as f32 + (sy as f32 + 0.5) / SUPERSAMPLE as f32;
                    if candle_icon::covered(&candles, origin_x + fx * scale, origin_y + fy * scale)
                    {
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
}
