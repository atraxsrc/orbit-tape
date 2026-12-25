//! Sidebar report list: the saved daily reports, newest first. Clicking one
//! shows it in a report pane; each can be deleted, or all at once.

use chrono::NaiveDate;
use iced::widget::{button, column, container, row, scrollable, space, text};
use iced::{Alignment, Element, Length};

use crate::reports::Library;
use crate::style;

#[derive(Debug, Clone)]
pub enum Message {
    Open(NaiveDate),
    Delete(NaiveDate),
    AskDeleteAll,
    CancelDeleteAll,
    DeleteAll,
}

/// `seen_ms`: reports changed after it are marked unread. `confirm_all`:
/// "Delete all" was pressed and waits for a confirm.
pub fn view(library: &Library, seen_ms: u64, confirm_all: bool) -> Element<'_, Message> {
    let mut header = row![
        text(format!("Daily reports ({})", library.reports().len()))
            .size(style::text_size::SECTION),
        space::horizontal(),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    if !library.reports().is_empty() {
        header = if confirm_all {
            header
                .push(text("Delete all?").size(style::text_size::SMALL))
                .push(
                    button(text("Delete").size(style::text_size::SMALL))
                        .on_press(Message::DeleteAll)
                        .style(|theme, status| style::button::cancel(theme, status, false)),
                )
                .push(
                    button(text("Cancel").size(style::text_size::SMALL))
                        .on_press(Message::CancelDeleteAll)
                        .style(|theme, status| style::button::transparent(theme, status, false)),
                )
        } else {
            header.push(
                button(text("Delete all").size(style::text_size::BODY))
                    .on_press(Message::AskDeleteAll)
                    .style(|theme, status| style::button::transparent(theme, status, false)),
            )
        };
    }

    let note = text("Saved by orbit-tape report. Click one to read it in a report pane.")
        .size(style::text_size::SMALL)
        .style(style::secondary_text);

    let body: Element<'_, Message> = if library.reports().is_empty() {
        text(format!(
            "No reports yet. They are saved in {}.",
            library.dir().display()
        ))
        .size(style::text_size::BODY)
        .into()
    } else {
        column(library.reports().iter().map(|report| {
            entry(
                report.file.date,
                &report.headline,
                report.file.modified_ms > seen_ms,
            )
        }))
        .spacing(2)
        .into()
    };

    container(
        scrollable(
            column![column![header, note].spacing(6), body]
                .spacing(12)
                .padding(iced::padding::right(12)),
        )
        .direction(scrollable::Direction::Vertical(style::thin_scrollbar()))
        .height(Length::Shrink),
    )
    .width(380)
    .max_height(620)
    .padding(16)
    .style(style::dashboard_modal)
    .into()
}

fn entry(date: NaiveDate, headline: &str, unread: bool) -> Element<'_, Message> {
    let dot = text(if unread { "●" } else { " " })
        .size(style::text_size::SMALL)
        .style(|theme: &iced::Theme| text::Style {
            color: Some(theme.extended_palette().primary.base.color),
        });
    let open = button(
        column![
            row![
                dot,
                text(date.format("%a %d %b %Y").to_string()).size(style::text_size::BODY),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            text(headline)
                .size(style::text_size::SMALL)
                .style(style::secondary_text)
                .width(Length::Fill),
        ]
        .spacing(2),
    )
    .width(Length::Fill)
    .padding([4, 6])
    .on_press(Message::Open(date))
    .style(|theme, status| style::button::menu_body(theme, status, false));

    row![
        open,
        button(text("Delete").size(style::text_size::SMALL))
            .on_press(Message::Delete(date))
            .style(|theme, status| style::button::transparent(theme, status, false)),
    ]
    .spacing(4)
    .align_y(Alignment::Center)
    .into()
}
