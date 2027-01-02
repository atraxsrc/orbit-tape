//! Sidebar alert list: the saved alerts (`alerts.json`, made in the app or
//! by Claude) and, below, the alerts that fired, newest first. Both can be
//! copied as text and opened in a window of their own (a click, for a fired
//! alert).

use crate::style;
use data::config::alert_history::{AlertHistory, FiredAlert};
use data::config::alert_store::{AlertStore, Channel, Creator, Frequency, StoredAlert};
use iced::widget::{button, column, container, pick_list, row, scrollable, space, text};
use iced::{Alignment, Element, Length};

#[derive(Debug, Clone)]
pub enum Message {
    /// Open the entry at this index (newest first) in the alert window.
    OpenFired(usize),
    /// Copy the entry at this index (newest first) as text.
    CopyFired(usize),
    Clear,
    /// Open a saved alert in the alert window.
    Open(String),
    /// Copy a saved alert as text.
    Copy(String),
    /// Turn a saved alert on (resume) or off (pause).
    SetEnabled(String, bool),
    SetFrequency(String, Frequency),
    SetChannel(String, Channel),
    Delete(String),
}

/// Which program evaluates the saved alerts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runner {
    ThisApp,
    /// `orbit-tape watch` (or another copy of the app).
    Elsewhere,
}

pub fn view<'a>(
    history: &'a AlertHistory,
    store: &'a AlertStore,
    runner: Runner,
) -> Element<'a, Message> {
    let saved = saved_alerts(store, runner);
    let fired = fired_alerts(history);
    container(
        scrollable(
            column![saved, fired]
                .spacing(20)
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

fn saved_alerts(store: &AlertStore, runner: Runner) -> Element<'_, Message> {
    let header = text(format!("Saved alerts ({} active)", store.active_count()))
        .size(style::text_size::SECTION);
    let runner = text(match runner {
        Runner::ThisApp => {
            "Run by this app. Start orbit-tape watch to keep them running when the app is closed."
        }
        Runner::Elsewhere => "Run by orbit-tape watch, also while the app is closed.",
    })
    .size(style::text_size::SMALL)
    .style(style::secondary_text);
    let mut col = column![header, runner].spacing(6);
    if store.alerts.is_empty() {
        return col
            .push(
                text("None yet. Right-click a chart to add a price alert, or ask Claude.")
                    .size(style::text_size::BODY),
            )
            .into();
    }
    for alert in &store.alerts {
        col = col.push(saved_alert(alert));
    }
    col.into()
}

fn local_time(time_ms: u64) -> Option<String> {
    let time = chrono::DateTime::from_timestamp_millis(time_ms as i64)?;
    Some(
        time.with_timezone(&chrono::Local)
            .format("%d %b %H:%M")
            .to_string(),
    )
}

/// What a saved alert's card says under its title: the condition, its
/// message and when it deletes itself.
fn details(alert: &StoredAlert) -> String {
    let mut details = match alert.side {
        Some(side) => format!("{side}: {}", alert.condition()),
        None => alert.condition(),
    };
    if !alert.message.trim().is_empty() {
        details = format!("{details}\n{}", alert.message.trim());
    }
    if let Some(time) = alert.expires_at.and_then(local_time) {
        details = format!("{details}\nDeletes itself {time}");
    }
    details
}

fn title(alert: &StoredAlert) -> String {
    format!(
        "{} {} {}",
        alert.symbol(),
        alert.exchange_name(),
        alert.timeframe
    )
}

/// A saved alert as text for the clipboard.
pub fn saved_text(alert: &StoredAlert) -> String {
    format!("{}\n{}", title(alert), details(alert))
}

/// A fired alert as text for the clipboard, with the message of the `saved`
/// alert it came from: the history does not keep that.
pub fn fired_text(alert: &FiredAlert, saved: Option<&StoredAlert>) -> String {
    let time = local_time(alert.fired_at).unwrap_or_default();
    let mut copied = format!(
        "{} {} {}\n{}\nFired {time} at {}",
        alert.symbol,
        alert.exchange,
        alert.basis,
        fired_condition(alert),
        alert.price
    );
    if let Some(message) = saved
        .map(|saved| saved.message.trim())
        .filter(|message| !message.is_empty())
    {
        copied = format!("{copied}\n{message}");
    }
    copied
}

/// The saved alert a fired one came from, unless it was deleted since.
pub fn saved_source<'a>(store: &'a AlertStore, alert: &FiredAlert) -> Option<&'a StoredAlert> {
    let id = alert.condition_key.as_deref()?.strip_prefix("alert/")?;
    store.get(id.split('/').next()?)
}

fn fired_condition(alert: &FiredAlert) -> String {
    if alert.missed {
        format!(
            "{}: {} ({})",
            alert.source,
            alert.condition,
            crate::alerts::MISSED_LABEL
        )
    } else {
        format!("{}: {}", alert.source, alert.condition)
    }
}

fn action(label: &str, message: Message) -> Element<'_, Message> {
    button(text(label).size(style::text_size::SMALL))
        .on_press(message)
        .style(|theme, status| style::button::transparent(theme, status, false))
        .into()
}

fn saved_alert(alert: &StoredAlert) -> Element<'_, Message> {
    let by = match alert.created_by {
        Creator::App => "",
        Creator::Claude => "Claude",
    };
    // When it last fired, in local time; every-time alerts keep firing.
    let fired = alert.fired_at.and_then(local_time);
    let state = match (alert.is_done(), alert.enabled, fired) {
        (true, _, Some(time)) => format!("fired {time}"),
        (true, _, None) => "fired".to_owned(),
        (false, true, Some(time)) => format!("last fired {time}"),
        (false, true, None) => String::new(),
        (false, false, Some(time)) => format!("paused, last fired {time}"),
        (false, false, None) => "paused".to_owned(),
    };
    let title = row![
        text(title(alert)).size(style::text_size::BODY),
        space::horizontal(),
        text(by)
            .size(style::text_size::SMALL)
            .style(|theme: &iced::Theme| text::Style {
                color: Some(theme.extended_palette().primary.base.color),
            }),
        text(state)
            .size(style::text_size::SMALL)
            .style(style::secondary_text),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let id = alert.id.clone();
    let frequency_id = id.clone();
    let channel_id = id.clone();
    let actions = row![
        action("Open", Message::Open(id.clone())),
        action("Copy", Message::Copy(id.clone())),
        space::horizontal(),
        action(
            if alert.enabled { "Pause" } else { "Resume" },
            Message::SetEnabled(id.clone(), !alert.enabled)
        ),
        action("Delete", Message::Delete(id)),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    let delivery = row![
        pick_list(Frequency::ALL, Some(alert.frequency), move |frequency| {
            Message::SetFrequency(frequency_id.clone(), frequency)
        })
        .text_size(style::text_size::SMALL),
        pick_list(Channel::ALL, Some(alert.channel), move |channel| {
            Message::SetChannel(channel_id.clone(), channel)
        })
        .text_size(style::text_size::SMALL),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let mut col = column![
        title,
        text(details(alert)).size(style::text_size::SMALL),
        delivery,
        actions
    ]
    .spacing(4);
    if let Some(error) = &alert.error {
        col = col.push(text(error.as_str()).size(style::text_size::SMALL).style(
            |theme: &iced::Theme| text::Style {
                color: Some(theme.extended_palette().danger.base.color),
            },
        ));
    }
    container(col).padding([6, 6]).into()
}

fn fired_alerts(history: &AlertHistory) -> Element<'_, Message> {
    let mut header = row![
        text(format!("Fired ({})", history.len())).size(style::text_size::SECTION),
        space::horizontal(),
    ]
    .align_y(Alignment::Center);
    if !history.is_empty() {
        header = header.push(
            button(text("Clear").size(style::text_size::BODY))
                .on_press(Message::Clear)
                .style(|theme, status| style::button::transparent(theme, status, false)),
        );
    }

    let body: Element<'_, Message> = if history.is_empty() {
        text("No alerts have fired yet.")
            .size(style::text_size::BODY)
            .into()
    } else {
        let rows = history
            .entries()
            .enumerate()
            .map(|(index, alert)| entry(index, alert, history.is_unread(index)));
        column(rows).spacing(2).into()
    };

    column![header, body].spacing(12).into()
}

fn entry(index: usize, alert: &FiredAlert, unread: bool) -> Element<'_, Message> {
    let time = chrono::DateTime::from_timestamp_millis(alert.fired_at as i64)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%d %b %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default();

    let dot = text(if unread { "●" } else { " " })
        .size(style::text_size::SMALL)
        .style(|theme: &iced::Theme| text::Style {
            color: Some(theme.extended_palette().primary.base.color),
        });

    let top = row![
        dot,
        text(format!("{} {}", alert.symbol, alert.basis)).size(style::text_size::BODY),
        space::horizontal(),
        text(time).size(style::text_size::SMALL),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let bottom = row![
        text(fired_condition(alert))
            .size(style::text_size::SMALL)
            .width(Length::Fill),
        text(&alert.price).size(style::text_size::SMALL),
    ]
    .spacing(6)
    .padding(iced::padding::left(14));

    row![
        button(column![top, bottom].spacing(2))
            .width(Length::Fill)
            .padding([4, 6])
            .on_press(Message::OpenFired(index))
            .style(|theme, status| style::button::menu_body(theme, status, false)),
        action("Copy", Message::CopyFired(index)),
    ]
    .spacing(2)
    .align_y(Alignment::Center)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use data::config::alert_store::{AlertKind, AlertSide, PriceCross};
    use exchange::adapter::Exchange;
    use exchange::{Ticker, Timeframe};

    fn ticker() -> Ticker {
        Ticker::new("TRX-USDT-SWAP", Exchange::OkexLinear)
    }

    fn saved() -> StoredAlert {
        StoredAlert {
            id: "a1".to_owned(),
            ticker: ticker(),
            timeframe: Timeframe::H1,
            kind: AlertKind::Price {
                cross: PriceCross::Below,
                level: 0.28368,
            },
            message: " Entry 0.28368, stop 0.28241. ".to_owned(),
            frequency: Frequency::Once,
            channel: Channel::Both,
            enabled: true,
            created_by: Creator::Claude,
            side: Some(AlertSide::Long),
            stop: None,
            expires_at: None,
            created_at: 1,
            fired_at: None,
            error: None,
        }
    }

    #[test]
    fn a_saved_alert_copies_what_its_card_says() {
        let alert = saved();
        assert_eq!(
            saved_text(&alert),
            "TRX-USDT-SWAP OKX 1h\n\
             LONG: price crosses below 0.28368\n\
             Entry 0.28368, stop 0.28241."
        );
    }

    #[test]
    fn a_fired_alert_copies_its_condition_and_price() {
        let alert = FiredAlert {
            fired_at: 1_767_000_000_000,
            ticker: ticker(),
            basis: data::chart::Basis::Time(Timeframe::H1),
            symbol: "TRX-USDT-SWAP".to_owned(),
            exchange: "OKX".to_owned(),
            source: "Price alert".to_owned(),
            condition: "price crosses below 0.28368".to_owned(),
            price: "0.28360".to_owned(),
            bar_time: None,
            condition_key: Some("alert/a1/plot".to_owned()),
            missed: false,
        };
        let copied = fired_text(&alert, None);
        assert!(
            copied.starts_with(
                "TRX-USDT-SWAP OKX 1h\nPrice alert: price crosses below 0.28368\nFired "
            )
        );
        assert!(copied.ends_with(" at 0.28360"));

        let mut store = AlertStore::default();
        assert!(saved_source(&store, &alert).is_none());
        store.add(saved()).unwrap();
        let copied = fired_text(&alert, saved_source(&store, &alert));
        assert!(copied.ends_with(" at 0.28360\nEntry 0.28368, stop 0.28241."));
    }
}
