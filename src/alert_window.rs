//! One alert in a window of its own, like a daily report: text that can be
//! selected and copied, its chart, and the text editor.

use std::io;
use std::path::{Path, PathBuf};

use data::chart::Basis;
use data::config::alert_history::FiredAlert;
use data::config::alert_store::StoredAlert;
use exchange::Ticker;
use iced::widget::{button, column, container, row, rule, space, text, text_editor};
use iced::{Alignment, Color, Element, Length, Size};

use crate::modal::alert_history::{fired_text, saved_text};
use crate::{style, window};

pub const SIZE: Size = Size::new(620.0, 420.0);
pub const MIN_SIZE: Size = Size::new(400.0, 240.0);

/// The open alert window. It shows the alert as it was when opened.
pub struct AlertWindow {
    pub id: window::Id,
    pub alert: Shown,
    content: text_editor::Content,
}

/// What an alert window shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    pub symbol: String,
    pub ticker: Ticker,
    pub basis: Basis,
    pub text: String,
    /// The saved alert to delete; `None` for an entry of the history.
    pub saved_id: Option<String>,
    /// Tells its text file from other alerts' files.
    key: String,
}

impl Shown {
    pub fn saved(alert: &StoredAlert) -> Self {
        Self {
            symbol: alert.symbol(),
            ticker: alert.ticker,
            basis: alert.basis(),
            text: saved_text(alert),
            saved_id: Some(alert.id.clone()),
            key: alert.id.clone(),
        }
    }

    /// `saved` is the saved alert it came from, while there is one.
    pub fn fired(alert: &FiredAlert, saved: Option<&StoredAlert>) -> Self {
        Self {
            symbol: alert.symbol.clone(),
            ticker: alert.ticker,
            basis: alert.basis,
            text: fired_text(alert, saved),
            saved_id: None,
            key: alert.fired_at.to_string(),
        }
    }

    /// Writes the text to a file in `dir` for the text editor.
    pub fn write_to(&self, dir: &Path) -> io::Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(self.file_name());
        std::fs::write(&path, format!("{}\n", self.text))?;
        Ok(path)
    }

    /// Only letters, digits and hyphens: both parts come from files that
    /// other programs write.
    fn file_name(&self) -> String {
        let name: String = format!("{}-{}", self.symbol, self.key)
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .take(100)
            .collect();
        format!("alert-{name}.txt")
    }
}

/// Where the text files go: the session's runtime folder, which empties at
/// logout, or the data folder without one.
pub fn text_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .map_or_else(
            || data::data_path(Some("opened-alerts")),
            |dir| dir.join("orbit-tape").join("alerts"),
        )
}

#[derive(Debug, Clone)]
pub enum Message {
    /// Selecting, scrolling and moving in the text.
    Text(text_editor::Action),
    OpenChart,
    Copy,
    OpenInEditor,
    Delete(String),
}

impl AlertWindow {
    pub fn new(id: window::Id, alert: Shown) -> Self {
        let content = text_editor::Content::with_text(&alert.text);
        Self { id, alert, content }
    }

    pub fn title(&self) -> String {
        format!("Alert {}", self.alert.symbol)
    }

    /// The text is for reading: everything but edits goes through.
    pub fn perform(&mut self, action: text_editor::Action) {
        if !action.is_edit() {
            self.content.perform(action);
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        let action = |label: &'static str, message: Message| {
            button(text(label).size(style::text_size::SMALL))
                .on_press(message)
                .style(|theme, status| style::button::transparent(theme, status, false))
        };
        let toolbar = row![
            text(&self.alert.symbol).size(style::text_size::SECTION),
            space::horizontal(),
            action("Open chart", Message::OpenChart),
            action("Copy", Message::Copy),
            action("Open in editor", Message::OpenInEditor),
        ]
        .push(
            self.alert
                .saved_id
                .clone()
                .map(|id| action("Delete", Message::Delete(id))),
        )
        .spacing(6)
        .align_y(Alignment::Center);

        let body = text_editor(&self.content)
            .on_action(Message::Text)
            .size(style::text_size::SECTION)
            .padding([10, 16])
            .height(Length::Fill)
            .style(|theme, status| text_editor::Style {
                background: Color::TRANSPARENT.into(),
                border: iced::Border::default(),
                ..text_editor::default(theme, status)
            });

        column![
            container(toolbar).padding([6, 10]),
            rule::horizontal(1),
            body,
        ]
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange::Timeframe;
    use exchange::adapter::Exchange;
    use iced::widget::text_editor::{Action, Edit};

    fn shown() -> Shown {
        Shown {
            symbol: "TRX-USDT-SWAP".to_owned(),
            ticker: Ticker::new("TRX-USDT-SWAP", Exchange::OkexLinear),
            basis: Basis::Time(Timeframe::H1),
            text: "TRX-USDT-SWAP OKX 1h\nLONG: price crosses below 0.28368".to_owned(),
            saved_id: Some("a1".to_owned()),
            key: "a1".to_owned(),
        }
    }

    #[test]
    fn the_text_can_be_selected_but_not_edited() {
        let mut window = AlertWindow::new(window::Id::unique(), shown());
        window.perform(Action::SelectAll);
        assert_eq!(window.content.selection(), Some(shown().text));
        window.perform(Action::Edit(Edit::Delete));
        window.perform(Action::Edit(Edit::Insert('x')));
        assert_eq!(window.content.text().trim_end(), shown().text);
    }

    #[test]
    fn the_editor_gets_a_file_inside_the_folder() {
        let dir = tempfile_dir();
        let mut alert = shown();
        alert.key = "../../evil".to_owned();
        let path = alert.write_to(&dir).unwrap();
        assert_eq!(path.parent(), Some(dir.as_path()));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{}\n", alert.text)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn tempfile_dir() -> PathBuf {
        std::env::temp_dir().join(format!("orbit-tape-alert-window-{}", std::process::id()))
    }
}
