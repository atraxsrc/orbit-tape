//! `orbit-tape-applet`: Orbit Tape's COSMIC panel applet.
//!
//! Added in Settings > Desktop > Panel > Applets, it shows the candles with
//! an accent dot while fired alerts or daily reports are unread, and a
//! popup with the latest ones: what the tray icon's menu shows, read the
//! same way (see `data::inbox`). While it runs it holds a share of
//! `applet.lock`, so the tray icon of `orbit-tape watch` hides and the
//! panel shows Orbit Tape once.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::Duration;

use cosmic::app::{Core, Task};
use cosmic::applet::token::subscription::{
    TokenRequest, TokenUpdate, activation_token_subscription,
};
use cosmic::applet::{menu_button, padded_control};
use cosmic::cctk::sctk::reexports::calloop;
use cosmic::iced::widget::{Stack, column, row, svg};
use cosmic::iced::{Alignment, Border, Color, Length, Padding, Subscription, time, window};
use cosmic::widget::{Space, container, divider, icon, text};
use cosmic::{Element, surface, theme};
use data::candle_icon;
use data::config::alert_history::FiredAlert;
use data::config::shared_file::Lock;
use data::inbox::{self, Inbox};

const APP_ID: &str = "io.github.atraxsrc.OrbitTape.Applet";
/// The app's ID, named when asking for its activation token.
const ORBIT_TAPE_ID: &str = "io.github.atraxsrc.OrbitTape";
/// How often the shared files are read again, like the tray icon does.
const POLL: Duration = Duration::from_secs(2);
/// Diameter of the unread dots in the popup.
const ROW_DOT: f32 = 8.0;

const USAGE: &str = "\
Usage: orbit-tape-applet

Orbit Tape's COSMIC panel applet: the candles with a dot while fired alerts
or daily reports are unread, and a popup with the latest ones. The panel
starts it: add it in Settings > Desktop > Panel > Applets > Add applet.
While it runs, the tray icon of 'orbit-tape watch' hides.

Options:
  -h, --help     Show this help
  -V, --version  Show the version";

fn main() -> cosmic::iced::Result {
    if let Some(argument) = std::env::args().nth(1) {
        let code = match argument.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                0
            }
            "-V" | "--version" => {
                println!("orbit-tape-applet {}", env!("CARGO_PKG_VERSION"));
                0
            }
            _ => {
                eprintln!(
                    "orbit-tape-applet: unknown option '{argument}'. \
                     Try 'orbit-tape-applet --help'."
                );
                2
            }
        };
        std::process::exit(code);
    }
    setup_logging();
    cosmic::applet::run::<Applet>(())
}

/// Warnings, and what this applet and the shared files say, to stderr.
/// The panel starts the applet, so its lines end up in the session's
/// journal among other programs': each starts with the applet's name.
fn setup_logging() {
    let result = fern::Dispatch::new()
        .format(|out, message, record| {
            out.finish(format_args!(
                "orbit-tape-applet {}: {message}",
                record.level()
            ))
        })
        .level(log::LevelFilter::Warn)
        .level_for("orbit_tape_applet", log::LevelFilter::Info)
        .level_for("orbit_tape_data", log::LevelFilter::Info)
        .chain(std::io::stderr())
        .apply();
    if let Err(error) = result {
        eprintln!("orbit-tape-applet: could not set up logging: {error}");
    }
}

struct Applet {
    core: Core,
    popup: Option<window::Id>,
    reader: inbox::Reader,
    inbox: Inbox,
    /// The panel icon without and with the gap for the unread dot.
    icons: [icon::Handle; 2],
    /// Our share of `applet.lock`: while any applet holds one, the tray
    /// icon of `orbit-tape watch` stays hidden.
    running: Option<Lock>,
    lock_error_logged: bool,
    /// Asks the panel for activation tokens, so what the popup opens comes
    /// to the front. `None` until the token service is up, or without one.
    token_tx: Option<calloop::channel::Sender<TokenRequest>>,
    /// What waits for its token, by request.
    waiting: HashMap<String, Launch>,
    requests: u64,
}

/// What the popup starts.
#[derive(Debug, Clone)]
enum Launch {
    App,
    /// Brings the running app's window to the front.
    ShowApp,
    Report(PathBuf),
}

#[derive(Debug, Clone)]
enum Message {
    Tick,
    TogglePopup,
    PopupClosed(window::Id),
    Launch(Launch),
    CloseApp,
    MarkAllRead,
    Token(TokenUpdate),
}

impl cosmic::Application for Applet {
    type Executor = cosmic::SingleThreadExecutor;
    type Flags = ();
    type Message = Message;
    const APP_ID: &'static str = APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, _flags: ()) -> (Self, Task<Message>) {
        let mut reader = inbox::Reader::default();
        let mut applet = Self {
            core,
            popup: None,
            inbox: reader.read(),
            reader,
            icons: [false, true]
                .map(|gap| icon::from_svg_bytes(candle_icon::svg(gap).into_bytes()).symbolic(true)),
            running: None,
            lock_error_logged: false,
            token_tx: None,
            waiting: HashMap::new(),
            requests: 0,
        };
        applet.hold_lock();
        (applet, Task::none())
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        Some(Message::PopupClosed(id))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Tick => {
                self.hold_lock();
                self.inbox = self.reader.read();
            }
            Message::TogglePopup => return self.toggle_popup(),
            Message::PopupClosed(id) => {
                if self.popup == Some(id) {
                    self.popup = None;
                }
            }
            Message::Launch(launch) => {
                self.request_launch(launch);
                return self.close_popup();
            }
            Message::CloseApp => {
                if let Err(error) = data::request_app_close() {
                    log::warn!("could not ask the app to close: {error}");
                }
                return self.close_popup();
            }
            Message::MarkAllRead => self.inbox.mark_all_read(),
            Message::Token(TokenUpdate::Init(tx)) => self.token_tx = Some(tx),
            Message::Token(TokenUpdate::Finished) => self.token_tx = None,
            Message::Token(TokenUpdate::ActivationToken { token, exec }) => {
                if let Some(launch) = self.waiting.remove(&exec) {
                    launch.start(token.as_deref());
                }
            }
        }
        Task::none()
    }

    /// The panel button: the candles, tinted like the panel's own icons,
    /// and the accent dot at the top right while something is unread.
    fn view(&self) -> Element<'_, Message> {
        let applet = &self.core.applet;
        let side = f32::from(applet.suggested_size(true).0);
        let unread = self.inbox.unread();
        let candles = icon(self.icons[usize::from(unread)].clone())
            .class(theme::Svg::Custom(Rc::new(|theme| svg::Style {
                color: Some(theme.cosmic().background(theme.transparent).on.into()),
            })))
            .width(Length::Fixed(side))
            .height(Length::Fixed(side));
        let mut layers = Stack::new()
            .width(Length::Fixed(side))
            .height(Length::Fixed(side))
            .push(candles);
        if unread {
            let (x, y, r) = candle_icon::DOT;
            layers = layers.push(container(dot(2.0 * r * side)).padding(Padding {
                top: (y - r) * side,
                right: 0.0,
                bottom: 0.0,
                left: (x - r) * side,
            }));
        }
        applet
            .button_from_element(layers, true)
            .on_press_down(Message::TogglePopup)
            .into()
    }

    /// The popup: the same as the tray icon's menu.
    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if self.popup != Some(id) {
            return text("").into();
        }
        let spacing = theme::active().cosmic().spacing;
        let separator = || {
            padded_control(divider::horizontal::default())
                .padding([spacing.space_xxs, spacing.space_s])
        };
        let inbox = &self.inbox;

        let mut content = column![
            padded_control(
                row![
                    text::heading("Orbit Tape"),
                    Space::new().width(Length::Fill),
                    text::caption(inbox.summary()),
                ]
                .spacing(spacing.space_xs)
                .align_y(Alignment::Center)
            ),
            separator(),
        ];

        if inbox.alerts.is_empty() {
            content = content.push(padded_control(text::body("No alerts have fired yet")));
        }
        for (index, alert) in inbox.alerts.iter().enumerate() {
            content = content.push(padded_control(alert_row(
                alert,
                inbox.alert_unread(index),
                spacing.space_xs,
            )));
        }
        content = content.push(separator());

        match &inbox.latest_report {
            Some(report) => {
                let mut lines = column![
                    row![
                        unread_mark(inbox.unread_reports > 0),
                        text::body(format!("Report {}", report.date)),
                    ]
                    .spacing(spacing.space_xs)
                    .align_y(Alignment::Center)
                ];
                if !report.headline.is_empty() {
                    lines = lines.push(text::caption(report.headline.as_str()));
                }
                content = content
                    .push(padded_control(lines.spacing(spacing.space_xxxs)))
                    .push(
                        menu_button(text::body("Open latest report"))
                            .on_press(Message::Launch(Launch::Report(report.path.clone()))),
                    );
            }
            None => content = content.push(padded_control(text::body("No daily reports yet"))),
        }
        content = content.push(separator());

        // Open starts the app, or brings its window to the front while it
        // runs.
        let open = if inbox.app_open {
            Launch::ShowApp
        } else {
            Launch::App
        };
        let open = menu_button(text::body("Open Orbit Tape")).on_press(Message::Launch(open));
        let close = inbox
            .app_open
            .then(|| menu_button(text::body("Close Orbit Tape")).on_press(Message::CloseApp));
        content = content.push(open).push_maybe(close).push(
            menu_button(text::body("Mark all read"))
                .on_press_maybe(inbox.unread().then_some(Message::MarkAllRead)),
        );

        self.core
            .applet
            .popup_container(content.padding([8, 0]))
            .into()
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            time::every(POLL).map(|_| Message::Tick),
            activation_token_subscription(0).map(Message::Token),
        ])
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::applet::style())
    }
}

impl Applet {
    /// Takes our share of `applet.lock` unless we hold it. A watcher that
    /// checks the lock keeps it from us for a moment, so every tick tries.
    fn hold_lock(&mut self) {
        if self.running.is_some() {
            return;
        }
        match inbox::hold_applet_lock() {
            Ok(Some(lock)) => {
                self.running = Some(lock);
                log::info!("holding applet.lock, so the tray icon of orbit-tape watch hides");
            }
            Ok(None) => {}
            Err(error) => {
                if !self.lock_error_logged {
                    self.lock_error_logged = true;
                    log::warn!("could not take the applet lock, so the tray icon stays: {error}");
                }
            }
        }
    }

    fn toggle_popup(&mut self) -> Task<Message> {
        if let Some(id) = self.popup.take() {
            return surface::surface_task(surface::action::destroy_popup(id));
        }
        // Up to date when it opens, not up to 2 s old.
        self.inbox = self.reader.read();
        surface::surface_task(surface::action::app_popup::<Applet>(
            |_| Default::default(),
            |applet: &mut Applet| {
                let id = window::Id::unique();
                applet.popup = Some(id);
                let parent = applet.core.main_window_id().unwrap_or(window::Id::RESERVED);
                applet
                    .core
                    .applet
                    .get_popup_settings(parent, id, None, None, None)
            },
            None,
        ))
    }

    fn close_popup(&mut self) -> Task<Message> {
        match self.popup.take() {
            Some(id) => surface::surface_task(surface::action::destroy_popup(id)),
            None => Task::none(),
        }
    }

    /// Starts `launch` with an activation token from the panel, so its
    /// window comes to the front; right away without the token service.
    fn request_launch(&mut self, launch: Launch) {
        if let Some(tx) = &self.token_tx {
            self.requests += 1;
            let exec = self.requests.to_string();
            let request = TokenRequest {
                app_id: launch.app_id().to_owned(),
                exec: exec.clone(),
            };
            if tx.send(request).is_ok() {
                self.waiting.insert(exec, launch);
                return;
            }
            self.token_tx = None;
        }
        launch.start(None);
    }
}

impl Launch {
    fn app_id(&self) -> &'static str {
        match self {
            Launch::App | Launch::ShowApp => ORBIT_TAPE_ID,
            Launch::Report(_) => APP_ID,
        }
    }

    /// Starts it with the activation `token`. Failures are logged.
    fn start(&self, token: Option<&str>) {
        let result = match self {
            Launch::App => spawn(Command::new(app_binary()), token),
            // The app hands the token to the compositor for its window.
            Launch::ShowApp => data::request_app_show(token),
            // The opener the app and the tray icon use (xdg-open), or the
            // next one when it is missing.
            Launch::Report(path) => {
                let mut result = Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "no program to open files with",
                ));
                for command in open::commands(path) {
                    result = spawn(command, token);
                    if result.is_ok() {
                        break;
                    }
                }
                result
            }
        };
        if let Err(error) = result {
            log::warn!("could not open {self}: {error}");
        }
    }
}

impl fmt::Display for Launch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Launch::App => write!(f, "Orbit Tape"),
            Launch::ShowApp => write!(f, "the Orbit Tape window"),
            Launch::Report(path) => write!(f, "the report {}", path.display()),
        }
    }
}

/// The app: `orbit-tape` next to this applet (both in /usr/bin), else from
/// PATH.
fn app_binary() -> PathBuf {
    std::env::current_exe()
        .map(|exe| exe.with_file_name("orbit-tape"))
        .ok()
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("orbit-tape"))
}

/// Starts `command` in its own process group, so it is not stopped along
/// with the applet, with the activation `token`. Without one, a token the
/// applet itself was started with is stale, so it is not passed on.
fn spawn(mut command: Command, token: Option<&str>) -> io::Result<()> {
    const TOKEN_VARS: [&str; 2] = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"];
    for var in TOKEN_VARS {
        match token {
            Some(token) => command.env(var, token),
            None => command.env_remove(var),
        };
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    // Reap it when it exits, so it does not stay a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// One alert in the popup: the unread dot, market and condition, and when
/// it fired.
fn alert_row(alert: &FiredAlert, unread: bool, spacing: u16) -> Element<'_, Message> {
    row![
        unread_mark(unread),
        column![
            text::body(inbox::alert_title(alert)),
            text::caption(alert.condition.as_str()),
        ]
        .width(Length::Fill),
        text::caption(inbox::alert_time(alert)),
    ]
    .spacing(spacing)
    .align_y(Alignment::Center)
    .into()
}

/// The unread dot, or the same space without it, so the rows line up.
fn unread_mark<'a>(unread: bool) -> Element<'a, Message> {
    if unread {
        dot(ROW_DOT)
    } else {
        Space::new()
            .width(Length::Fixed(ROW_DOT))
            .height(Length::Fixed(ROW_DOT))
            .into()
    }
}

/// A filled circle in the theme's accent color.
fn dot<'a>(diameter: f32) -> Element<'a, Message> {
    container(
        Space::new()
            .width(Length::Fixed(diameter))
            .height(Length::Fixed(diameter)),
    )
    .class(theme::Container::custom(move |theme| container::Style {
        background: Some(Color::from(theme.cosmic().accent_color()).into()),
        border: Border {
            radius: (diameter / 2.0).into(),
            ..Border::default()
        },
        ..container::Style::default()
    }))
    .into()
}

#[cfg(test)]
mod tests {
    use data::candle_icon::{self, DOT};
    use resvg::{tiny_skia, usvg};

    /// The SVG rendered `size` pixels square: the alpha of each pixel.
    fn render(svg: &str, size: u32) -> Vec<u8> {
        let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).unwrap();
        let mut pixmap = tiny_skia::Pixmap::new(size, size).unwrap();
        let scale = size as f32 / tree.size().width();
        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
        pixmap.pixels().iter().map(|pixel| pixel.alpha()).collect()
    }

    /// Whether the pixel at `(px, py)` of a `size` icon lies fully inside
    /// (`Some(true)`) or fully outside (`Some(false)`) the tray icon's
    /// candles, judged at its corners and center; `None` on an edge.
    fn tray_shape(px: u32, py: u32, size: u32) -> Option<bool> {
        let candles = candle_icon::candles();
        let (left, top, side) = candle_icon::frame();
        let unit = side / size as f32;
        let points = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.5, 0.5)];
        let inside: Vec<bool> = points
            .iter()
            .map(|(dx, dy)| {
                let x = left + (px as f32 + dx) * unit;
                let y = top + (py as f32 + dy) * unit;
                candle_icon::covered(&candles, x, y)
            })
            .collect();
        if inside.iter().all(|&inside| inside) {
            Some(true)
        } else if inside.iter().all(|&inside| !inside) {
            Some(false)
        } else {
            None
        }
    }

    #[test]
    fn panel_icon_has_the_tray_icons_shape() {
        const SIZE: u32 = 64;
        let alpha = render(&candle_icon::svg(false), SIZE);
        let (mut filled, mut clear) = (0, 0);
        for py in 0..SIZE {
            for px in 0..SIZE {
                let at = alpha[(py * SIZE + px) as usize];
                // A rounded end can graze a pixel between the points
                // checked, hence the slack.
                match tray_shape(px, py, SIZE) {
                    Some(true) => {
                        filled += 1;
                        assert!(at >= 230, "pixel {px},{py} should be filled: {at}");
                    }
                    Some(false) => {
                        clear += 1;
                        assert!(at <= 25, "pixel {px},{py} should be clear: {at}");
                    }
                    None => {}
                }
            }
        }
        // Most pixels are away from an edge.
        assert!(
            filled > 400 && clear > 2500,
            "{filled} filled, {clear} clear"
        );
    }

    #[test]
    fn unread_icon_leaves_room_for_the_dot() {
        const SIZE: u32 = 64;
        let read = render(&candle_icon::svg(false), SIZE);
        let unread = render(&candle_icon::svg(true), SIZE);
        let (x, y, r) = DOT;
        let side = SIZE as f32;
        // The third candle runs under the dot: drawn without the gap,
        // cleared with it.
        let under = ((x * side) as u32, ((y + r / 2.0) * side) as u32);
        let at = |(px, py): (u32, u32)| (py * SIZE + px) as usize;
        assert_eq!(read[at(under)], 255);
        assert_eq!(unread[at(under)], 0);
        // Away from the dot and its gap, both are the same.
        for py in 0..SIZE {
            for px in 0..SIZE {
                let distance = ((px as f32 + 0.5 - x * side).powi(2)
                    + (py as f32 + 0.5 - y * side).powi(2))
                .sqrt();
                if distance > (r + 0.1) * side {
                    let (a, b) = (read[at((px, py))], unread[at((px, py))]);
                    assert!(a.abs_diff(b) <= 2, "pixel {px},{py}: {a} vs {b}");
                }
            }
        }
    }
}
