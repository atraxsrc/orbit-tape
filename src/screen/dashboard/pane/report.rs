//! The daily report pane: one saved report, formatted, with older and
//! newer, open in the text editor, and delete.

use chrono::NaiveDate;
use iced::widget::{button, column, container, markdown, row, rule, scrollable, space, text};
use iced::{Alignment, Element, Length, Theme};

use crate::reports::Library;
use crate::style;

/// Base text size of the report body.
const BODY_SIZE: f32 = 13.0;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViewState {
    /// The report shown; `None` follows the newest one.
    pub date: Option<NaiveDate>,
    /// Delete was pressed and waits for a confirm.
    pub confirm_delete: bool,
}

impl ViewState {
    pub fn showing(date: NaiveDate) -> Self {
        ViewState {
            date: Some(date),
            confirm_delete: false,
        }
    }

    pub fn update(&mut self, message: Message) -> Option<Action> {
        match message {
            Message::Show(date) => {
                *self = ViewState::showing(date);
                None
            }
            Message::ShowNewest => {
                *self = ViewState::default();
                None
            }
            Message::OpenInEditor(date) => Some(Action::Open(date)),
            Message::AskDelete => {
                self.confirm_delete = true;
                None
            }
            Message::CancelDelete => {
                self.confirm_delete = false;
                None
            }
            Message::Delete(date) => {
                *self = ViewState::default();
                Some(Action::Delete(date))
            }
            // Reports are model-written text: only web links open.
            Message::Link(url) => is_web_link(&url).then_some(Action::OpenUrl(url)),
        }
    }
}

/// Whether `url` is an http or https link (any other scheme, such as file:,
/// smb: or an app handler, is not opened from a report).
fn is_web_link(url: &str) -> bool {
    let url = url.trim().to_ascii_lowercase();
    url.starts_with("https://") || url.starts_with("http://")
}

#[derive(Debug, Clone)]
pub enum Message {
    Show(NaiveDate),
    ShowNewest,
    OpenInEditor(NaiveDate),
    AskDelete,
    CancelDelete,
    Delete(NaiveDate),
    Link(markdown::Uri),
}

/// What the app does for a report pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Open(NaiveDate),
    Delete(NaiveDate),
    OpenUrl(String),
}

pub fn view<'a>(library: &'a Library, state: &'a ViewState, theme: &Theme) -> Element<'a, Message> {
    let Some(report) = library.shown(state.date) else {
        return container(
            column![
                text("No daily reports yet.").size(style::text_size::SECTION),
                text(format!(
                    "orbit-tape report saves one a day in {}, and it shows up here.",
                    library.dir().display()
                ))
                .size(style::text_size::BODY)
                .style(style::secondary_text),
            ]
            .spacing(8),
        )
        .padding(16)
        .into();
    };
    let date = report.file.date;
    let newest = library.newest().map(|report| report.file.date);
    let (older, newer) = library.neighbours(date);

    let small_button = |label: &'static str, message: Option<Message>| {
        button(text(label).size(style::text_size::SMALL))
            .on_press_maybe(message)
            .style(|theme, status| style::button::transparent(theme, status, false))
    };

    let actions = if state.confirm_delete {
        row![
            text("Delete this report?").size(style::text_size::SMALL),
            button(text("Delete").size(style::text_size::SMALL))
                .on_press(Message::Delete(date))
                .style(|theme, status| style::button::cancel(theme, status, false)),
            small_button("Cancel", Some(Message::CancelDelete)),
        ]
    } else {
        row![
            small_button("Open in editor", Some(Message::OpenInEditor(date))),
            small_button("Delete", Some(Message::AskDelete)),
        ]
    }
    .spacing(6)
    .align_y(Alignment::Center);

    let saved = chrono::DateTime::from_timestamp_millis(report.file.modified_ms as i64)
        .map(|time| {
            format!(
                "saved {}",
                time.with_timezone(&chrono::Local).format("%d %b %H:%M")
            )
        })
        .unwrap_or_default();

    let toolbar = row![
        small_button("< Older", older.map(Message::Show)),
        text(date.format("%a %d %b %Y").to_string()).size(style::text_size::SECTION),
        small_button(
            "Newer >",
            newer.map(|date| {
                if Some(date) == newest {
                    Message::ShowNewest
                } else {
                    Message::Show(date)
                }
            })
        ),
        text(saved)
            .size(style::text_size::SMALL)
            .style(style::secondary_text),
        space::horizontal(),
        actions,
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let body = markdown::view(
        report.content.items(),
        markdown::Settings::with_text_size(BODY_SIZE, markdown::Style::from(theme)),
    )
    .map(Message::Link);

    column![
        container(toolbar).padding([6, 10]),
        rule::horizontal(1),
        scrollable(container(body).padding([10, 16]).width(Length::Fill))
            .direction(scrollable::Direction::Vertical(style::thin_scrollbar()))
            .width(Length::Fill)
            .height(Length::Fill),
    ]
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
    }

    #[test]
    fn delete_asks_first_then_follows_the_newest() {
        let mut state = ViewState::showing(date(6));
        assert_eq!(state.update(Message::AskDelete), None);
        assert!(state.confirm_delete);
        assert_eq!(state.update(Message::CancelDelete), None);
        assert!(!state.confirm_delete);
        state.update(Message::AskDelete);
        assert_eq!(
            state.update(Message::Delete(date(6))),
            Some(Action::Delete(date(6)))
        );
        assert_eq!(state, ViewState::default());
    }

    #[test]
    fn only_web_links_open() {
        let mut state = ViewState::default();
        for url in ["https://www.okx.com", "HTTP://example.org/x"] {
            assert_eq!(
                state.update(Message::Link(url.to_owned())),
                Some(Action::OpenUrl(url.to_owned()))
            );
        }
        for url in [
            "file:///etc/passwd",
            "smb://host/share",
            "javascript:alert(1)",
            "steam://run/1",
            "/home/user/x.sh",
            "",
        ] {
            assert_eq!(state.update(Message::Link(url.to_owned())), None, "{url}");
        }
    }

    #[test]
    fn showing_a_report_drops_a_pending_delete() {
        let mut state = ViewState::default();
        state.update(Message::AskDelete);
        state.update(Message::Show(date(5)));
        assert_eq!(state, ViewState::showing(date(5)));
        state.update(Message::ShowNewest);
        assert_eq!(state.date, None);
        assert_eq!(
            state.update(Message::OpenInEditor(date(5))),
            Some(Action::Open(date(5)))
        );
    }
}
