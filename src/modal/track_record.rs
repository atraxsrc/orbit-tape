//! Sidebar track record: how the daily report's calls turned out. Setups and
//! Claude's own bias calls are scored apart, so one cannot hide the other.

use iced::widget::canvas::{self, Canvas, Path, Stroke};
use iced::widget::{button, column, container, row, rule, scrollable, space, text};
use iced::{Alignment, Color, Element, Length, Point, Rectangle, Renderer, Theme, mouse};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::mcp::journal::{self, Graded, Summary, Tally};
use crate::mcp::{MAX_TRACK_DAYS, TrackRecord};
use crate::style;

/// A record older than this is graded again when the panel opens.
const FRESH: Duration = Duration::from_secs(15 * 60);
const NAME_WIDTH: f32 = 150.0;
const NUMBER_WIDTH: f32 = 72.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Grading {
    /// Entered after a 1h MSS, costs off.
    #[default]
    Confirmed,
    /// Entered as soon as price touches the entry.
    Touch,
}

#[derive(Debug, Clone)]
pub enum Message {
    Refresh,
    Loaded(Result<Arc<TrackRecord>, String>),
    SetGrading(Grading),
}

/// The record with its totals, worked out once.
struct Scores {
    record: Arc<TrackRecord>,
    touch: Summary,
    confirmed: Summary,
}

#[derive(Default)]
pub struct State {
    grading: Grading,
    scores: Option<Scores>,
    error: Option<String>,
    loading: bool,
    loaded: Option<Instant>,
}

impl State {
    /// Marks the record as loading. False when it already is.
    pub fn start_loading(&mut self) -> bool {
        !std::mem::replace(&mut self.loading, true)
    }

    pub fn is_stale(&self) -> bool {
        self.loaded.is_none_or(|loaded| loaded.elapsed() >= FRESH)
    }

    pub fn set_grading(&mut self, grading: Grading) {
        self.grading = grading;
    }

    pub fn finish_loading(&mut self, result: Result<Arc<TrackRecord>, String>) {
        self.loading = false;
        // Nothing graded at all (offline, say) is a failed load, not an
        // empty record.
        let result = result.and_then(|record| match record.errors.first() {
            Some((_, error)) if record.calls.is_empty() => Err(error.clone()),
            _ => Ok(record),
        });
        match result {
            Ok(record) => {
                self.scores = Some(Scores {
                    touch: record.touch_summary(),
                    confirmed: record.confirmed_summary(),
                    record,
                });
                self.error = None;
                self.loaded = Some(Instant::now());
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        let header = row![
            text("Track record").size(style::text_size::SECTION),
            space::horizontal(),
            button(
                text(if self.loading {
                    "Grading..."
                } else {
                    "Refresh"
                })
                .size(style::text_size::BODY)
            )
            .on_press_maybe((!self.loading).then_some(Message::Refresh))
            .style(|theme, status| style::button::transparent(theme, status, false)),
        ]
        .align_y(Alignment::Center);

        let mut content = column![
            header,
            small(format!(
                "The daily report's calls of the last {MAX_TRACK_DAYS} days against the \
                 candles since. Past results, not a promise."
            )),
        ]
        .spacing(10);

        if let Some(error) = &self.error {
            content = content.push(
                text(format!("Could not grade the calls: {error}"))
                    .size(style::text_size::BODY)
                    .style(text::danger),
            );
        }
        content = match &self.scores {
            Some(scores) if scores.record.calls.is_empty() => content.push(
                text(
                    "No calls recorded yet. The daily report records its setups and its BTC read.",
                )
                .size(style::text_size::BODY),
            ),
            Some(scores) => content.push(self.scores_view(scores)),
            None if self.loading => content
                .push(text("Loading candles, up to a minute...").size(style::text_size::BODY)),
            None => content,
        };

        container(
            scrollable(content.padding(iced::padding::right(12)))
                .direction(scrollable::Direction::Vertical(style::thin_scrollbar()))
                .height(Length::Shrink),
        )
        .width(470)
        .max_height(720)
        .padding(16)
        .style(style::dashboard_modal)
        .into()
    }

    fn scores_view<'a>(&'a self, scores: &'a Scores) -> Element<'a, Message> {
        let (summary, how) = match self.grading {
            Grading::Confirmed => (
                &scores.confirmed,
                format!(
                    "Enters after a 1H MSS within {} hours of the touch, closes at target 1 or \
                     the stop, {}% off for fees and slippage. Funding is not counted.",
                    journal::CONFIRM_BARS,
                    journal::COST_PCT,
                ),
            ),
            Grading::Touch => (
                &scores.touch,
                "Enters as soon as price touches the level and takes the better of target 1 and \
                 2, without costs. Looks better than real trading."
                    .to_owned(),
            ),
        };
        let toggle = |label, grading| {
            let active = self.grading == grading;
            button(text(label).size(style::text_size::BODY))
                .on_press(Message::SetGrading(grading))
                .style(move |theme, status| style::button::bordered_toggle(theme, status, active))
        };

        let mut content = column![
            row![
                toggle("After an MSS", Grading::Confirmed),
                toggle("On a touch", Grading::Touch),
            ]
            .spacing(6),
            small(how),
            headline(&summary.setups),
        ]
        .spacing(10);

        let total = running_total(self.graded(scores));
        if total.len() > 1 {
            content = content.push(
                column![
                    small("Running total in R (1R = the amount risked), by the day of the call"),
                    Canvas::new(RunningTotal { total })
                        .width(Length::Fill)
                        .height(110),
                ]
                .spacing(4),
            );
        }

        let named = |map: &'a BTreeMap<String, Tally>, key: &str, label: &'static str| {
            map.get(key).map(|tally| (label.to_owned(), tally))
        };
        let splits: Vec<(String, &Tally)> = [
            named(&summary.by_direction, "long", "Long"),
            named(&summary.by_direction, "short", "Short"),
            named(&summary.by_tag, "with 1W trend", "With 1W trend"),
            named(&summary.by_tag, "against 1W trend", "Against 1W trend"),
            named(&summary.by_status, "LIVE", "LIVE when called"),
            named(&summary.by_status, "WATCH", "WATCH when called"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut coins: Vec<(String, &Tally)> = summary
            .by_coin
            .iter()
            .filter(|(_, tally)| tally.decided() > 0)
            .map(|(coin, tally)| (coin.clone(), tally))
            .collect();
        coins.sort_by(|(_, a), (_, b)| b.total_r.total_cmp(&a.total_r));

        content = content
            .push(table("Setups", splits))
            .push(rule::horizontal(1).style(style::split_ruler))
            .push(bias_calls(&scores.touch));
        if !coins.is_empty() {
            content = content
                .push(rule::horizontal(1).style(style::split_ruler))
                .push(table("By coin", coins));
        }
        if !scores.record.errors.is_empty() {
            content = content.push(small(format!(
                "Not fully graded: {}",
                error_list(&scores.record.errors)
            )));
        }
        content.into()
    }

    /// The setups under the chosen grading, newest call first.
    fn graded<'a>(&self, scores: &'a Scores) -> impl DoubleEndedIterator<Item = &'a Graded> {
        let grading = self.grading;
        scores
            .record
            .calls
            .iter()
            .filter_map(move |call| match grading {
                Grading::Confirmed => call.confirmed.as_ref(),
                Grading::Touch => (call.touch.kind == journal::Kind::Setup).then_some(&call.touch),
            })
    }
}

fn small<'a>(content: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(content)
        .size(style::text_size::SMALL)
        .style(style::secondary_text)
}

fn percent(value: Option<f64>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| format!("{value:.0}%"))
}

fn signed_r(value: Option<f64>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| format!("{value:+.2}R"))
}

/// The right and wrong shares, with how far to trust them.
fn headline<'a>(tally: &Tally) -> Element<'a, Message> {
    let decided = tally.decided();
    let Some((low, high)) = tally.win_rate_range_pct else {
        return text("No setup has been decided yet.")
            .size(style::text_size::BODY)
            .into();
    };
    let share = |parts: usize, style: fn(&Theme) -> container::Style| {
        container(space::vertical().height(6))
            .width(Length::FillPortion(parts as u16))
            .style(style)
    };
    let mut bar = row![].width(Length::Fill);
    if tally.wins > 0 {
        bar = bar.push(share(tally.wins, |theme| {
            theme.extended_palette().success.base.color.into()
        }));
    }
    if tally.losses > 0 {
        bar = bar.push(share(tally.losses, |theme| {
            theme.extended_palette().danger.base.color.into()
        }));
    }
    let right = tally.win_rate_pct.unwrap_or_default();
    let mut trust = format!("The true rate is probably between {low:.0}% and {high:.0}%.");
    if decided < journal::ENOUGH_SETUPS {
        trust = format!(
            "Too few to judge ({decided} of {} setups). {trust}",
            journal::ENOUGH_SETUPS
        );
    }
    column![
        row![
            text(format!("{right:.0}% right"))
                .size(style::text_size::TITLE)
                .style(text::success),
            text(format!("{:.0}% wrong", 100.0 - right))
                .size(style::text_size::TITLE)
                .style(text::danger),
            space::horizontal(),
            text(format!(
                "{} per setup, {} in all",
                signed_r(tally.average_r),
                signed_r(Some(tally.total_r))
            ))
            .size(style::text_size::BODY),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
        bar,
        small(format!(
            "{} right, {} wrong, {} open, {} not entered. {trust}",
            tally.wins,
            tally.losses,
            tally.open,
            tally.calls - tally.filled,
        )),
    ]
    .spacing(6)
    .into()
}

fn table<'a>(title: &'a str, rows: Vec<(String, &'a Tally)>) -> Element<'a, Message> {
    let line = |name: Element<'a, Message>, cells: [Element<'a, Message>; 3]| {
        cells.into_iter().fold(
            row![container(name).width(NAME_WIDTH)].spacing(8),
            |line, cell| line.push(container(cell).width(NUMBER_WIDTH).align_x(Alignment::End)),
        )
    };
    let head = line(
        text(title).size(style::text_size::BODY).into(),
        [
            small("Decided").into(),
            small("Right").into(),
            small("Per setup").into(),
        ],
    );
    let body = |content: String| -> Element<'a, Message> {
        text(content).size(style::text_size::BODY).into()
    };
    rows.into_iter()
        .fold(column![head].spacing(4), |table, (name, tally)| {
            table.push(line(
                body(name),
                [
                    body(tally.decided().to_string()),
                    body(percent(tally.win_rate_pct)),
                    body(signed_r(tally.average_r)),
                ],
            ))
        })
        .into()
}

fn bias_calls<'a>(summary: &Summary) -> Element<'a, Message> {
    let (right, wrong) = (summary.reads_right, summary.reads_wrong);
    let undecided = summary.reads.saturating_sub(right + wrong);
    column![
        text("Claude's own bias calls").size(style::text_size::BODY),
        text(format!(
            "{right} right, {wrong} wrong, {undecided} neutral or undecided"
        ))
        .size(style::text_size::BODY),
        small("Its opinion on direction, apart from the Roman Setup rules above."),
    ]
    .spacing(4)
    .into()
}

/// The coins of each reason together, e.g. `BTC, ETH: no candles`.
fn error_list(errors: &[(String, String)]) -> String {
    let mut by_reason: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (coin, error) in errors {
        by_reason.entry(error).or_default().push(coin);
    }
    let reasons: Vec<String> = by_reason
        .into_iter()
        .map(|(error, coins)| format!("{}: {error}", coins.join(", ")))
        .collect();
    reasons.join("; ")
}

/// The sum of R after each decided setup, oldest call first, from zero.
fn running_total<'a>(graded: impl DoubleEndedIterator<Item = &'a Graded>) -> Vec<f64> {
    let mut sum = 0.0;
    let mut total = vec![0.0];
    for call in graded.rev() {
        if ["t1", "t2", "stopped"].contains(&call.outcome.as_str()) {
            sum += call.r.unwrap_or_default();
            total.push(sum);
        }
    }
    total
}

struct RunningTotal {
    total: Vec<f64>,
}

impl canvas::Program<Message> for RunningTotal {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        const LABEL_WIDTH: f32 = 48.0;
        const MARGIN: f32 = 8.0;
        let palette = theme.extended_palette();
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let last = self.total.last().copied().unwrap_or_default();
        let high = self.total.iter().copied().fold(0.0, f64::max);
        let low = self.total.iter().copied().fold(0.0, f64::min);
        let span = (high - low).max(f64::EPSILON);
        let width = bounds.width - LABEL_WIDTH;
        let height = bounds.height - 2.0 * MARGIN;
        let y = |value: f64| MARGIN + ((high - value) / span) as f32 * height;
        let step = width / (self.total.len() - 1).max(1) as f32;

        let muted = Color {
            a: 0.5,
            ..palette.background.base.text
        };
        frame.stroke(
            &Path::line(Point::new(0.0, y(0.0)), Point::new(width, y(0.0))),
            Stroke::default().with_color(muted).with_width(1.0),
        );
        let color = if last >= 0.0 {
            palette.success.base.color
        } else {
            palette.danger.base.color
        };
        let line = Path::new(|path| {
            for (index, value) in self.total.iter().enumerate() {
                let point = Point::new(index as f32 * step, y(*value));
                if index == 0 {
                    path.move_to(point);
                } else {
                    path.line_to(point);
                }
            }
        });
        frame.stroke(&line, Stroke::default().with_color(color).with_width(1.5));

        let mut label = |value: f64, color: Color| {
            frame.fill_text(canvas::Text {
                content: format!("{value:+.1}R"),
                position: Point::new(width + 6.0, y(value)),
                color,
                size: style::text_size::SMALL.into(),
                align_y: iced::alignment::Vertical::Center,
                ..canvas::Text::default()
            });
        };
        label(last, color);
        // Zero only where it does not run into the last value.
        if (y(0.0) - y(last)).abs() > 14.0 {
            label(0.0, muted);
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::GradedCall;

    fn graded(outcome: &str, r: Option<f64>) -> Graded {
        Graded {
            id: String::new(),
            recorded_ms: 0,
            kind: journal::Kind::Setup,
            coin: "BTC".to_owned(),
            direction: "long".to_owned(),
            status: None,
            tags: Vec::new(),
            outcome: outcome.to_owned(),
            r,
            best_r: None,
            worst_r: None,
            filled_ms: None,
            closed_ms: None,
            right: None,
            move_pct: 0.0,
            hours: 0,
        }
    }

    #[test]
    fn the_running_total_goes_oldest_first_and_skips_undecided_setups() {
        let newest_first = [
            graded("t1", Some(2.0)),
            graded("open", Some(0.7)),
            graded("no entry", None),
            graded("stopped", Some(-1.0)),
        ];
        assert_eq!(running_total(newest_first.iter()), [0.0, -1.0, 1.0]);
    }

    #[test]
    fn a_failed_refresh_keeps_the_last_record() {
        let mut state = State::default();
        assert!(state.is_stale());
        assert!(state.start_loading());
        assert!(!state.start_loading(), "one load at a time");
        let record = TrackRecord {
            calls: vec![GradedCall {
                touch: graded("t1", Some(1.0)),
                confirmed: Some(graded("stopped", Some(-1.0))),
            }],
            errors: Vec::new(),
        };
        state.finish_loading(Ok(Arc::new(record)));
        assert!(!state.is_stale());
        let scores = state.scores.as_ref().unwrap();
        assert_eq!(
            (scores.touch.setups.wins, scores.confirmed.setups.wins),
            (1, 0)
        );
        // Each grading draws its own setups.
        assert_eq!(running_total(state.graded(scores)), [0.0, -1.0]);
        state.set_grading(Grading::Touch);
        assert_eq!(
            running_total(state.graded(state.scores.as_ref().unwrap())),
            [0.0, 1.0]
        );
        state.start_loading();
        state.finish_loading(Err("offline".to_owned()));
        assert!(state.scores.is_some() && state.error.is_some());
        // Every coin failed: an error too, not an empty record.
        let failed = |coin: &str| (coin.to_owned(), "no candles".to_owned());
        let record = TrackRecord {
            calls: Vec::new(),
            errors: vec![failed("BTC"), failed("ETH")],
        };
        assert_eq!(error_list(&record.errors), "BTC, ETH: no candles");
        state.start_loading();
        state.finish_loading(Ok(Arc::new(record)));
        assert_eq!(state.error.as_deref(), Some("no candles"));
        assert_eq!(state.scores.as_ref().unwrap().record.calls.len(), 1);
    }
}
