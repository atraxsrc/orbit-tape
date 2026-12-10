//! BTC's 4-year cycle: where the current cycle stands (days since the
//! halving and the all-time high, drawdown, weekly RSI, distance from the
//! 200-week average) next to the completed cycles, at their bottoms and at
//! the same number of days after their highs.
//!
//! Completed cycles come from a fixed weekly BTC/USD table built from
//! Bitstamp daily candles (`scripts/btc-history.py`), so they need no
//! network. The current cycle comes from OKX spot candles. Numbers only:
//! what they mean is for the reader.

use super::math;
use chrono::{Duration, NaiveDate};
use serde::Serialize;

const HISTORY: &str = include_str!("history/btc_usd_weekly.csv");
pub const RSI_LENGTH: usize = 14;
pub const SMA_LENGTH: usize = 200;
/// Halving days (UTC), oldest first. The last one starts the current cycle.
const HALVINGS: [(i32, u32, u32); 4] = [(2012, 11, 28), (2016, 7, 9), (2020, 5, 11), (2024, 4, 20)];
pub const NEXT_HALVING_ESTIMATE: &str = "around April 2028 (block 1,050,000, estimate)";
/// A completed cycle's high is the highest high within this many days
/// after its halving (they came 367, 526 and 548 days after). The
/// 2020-2024 cycle made a higher high a month before the next halving,
/// which started the next run, not that cycle's top.
const PEAK_WINDOW_DAYS: i64 = 730;

pub fn halvings() -> Vec<NaiveDate> {
    HALVINGS
        .iter()
        .filter_map(|&(year, month, day)| NaiveDate::from_ymd_opt(year, month, day))
        .collect()
}

/// One UTC week (Monday open) of the history table.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Week {
    pub start: NaiveDate,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub high_date: NaiveDate,
    pub low_date: NaiveDate,
}

/// The built-in weekly history, oldest first.
pub fn history() -> Result<Vec<Week>, String> {
    parse_history(HISTORY)
}

fn parse_history(text: &str) -> Result<Vec<Week>, String> {
    let mut weeks: Vec<Week> = Vec::new();
    for (number, line) in text.lines().enumerate().skip(1) {
        let bad = || format!("BTC history line {}: '{line}'", number + 1);
        let fields: Vec<&str> = line.split(',').collect();
        let &[week, _open, high, low, close, high_day, low_day] = fields.as_slice() else {
            return Err(bad());
        };
        let start = NaiveDate::parse_from_str(week, "%Y-%m-%d").map_err(|_| bad())?;
        let float = |text: &str| text.parse::<f64>().map_err(|_| bad());
        let day = |text: &str| {
            text.parse::<i64>()
                .ok()
                .filter(|day| (0..7).contains(day))
                .map(|day| start + Duration::days(day))
                .ok_or_else(bad)
        };
        if weeks
            .last()
            .is_some_and(|last| last.start + Duration::days(7) != start)
        {
            return Err(format!(
                "BTC history line {}: weeks not in a row",
                number + 1
            ));
        }
        weeks.push(Week {
            start,
            high: float(high)?,
            low: float(low)?,
            close: float(close)?,
            high_date: day(high_day)?,
            low_date: day(low_day)?,
        });
    }
    if weeks.is_empty() {
        return Err("BTC history is empty".to_owned());
    }
    Ok(weeks)
}

fn pct(from: f64, to: f64) -> f64 {
    (to - from) / from * 100.0
}

fn days(from: NaiveDate, to: NaiveDate) -> i64 {
    (to - from).num_days()
}

/// A completed cycle at the same number of days after its high as today.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SamePoint {
    /// The high's date plus today's days since the high.
    pub date: NaiveDate,
    /// The week holding that date; the values below are its weekly close.
    pub week: NaiveDate,
    pub close: f64,
    pub vs_peak_pct: f64,
    /// The lowest low from the high up to that week, vs the high.
    pub low_so_far_vs_peak_pct: f64,
    pub rsi_1w: Option<f64>,
    pub vs_sma200_1w_pct: Option<f64>,
    /// The cycle's bottom was already made by then.
    pub bottom_in: bool,
    /// From that week's close to the bottom, % (0 or more once the bottom
    /// was in).
    pub then_to_bottom_pct: f64,
    /// Days from that date to the bottom (negative: the bottom came before).
    pub days_to_bottom: i64,
}

/// Where the current cycle would end up if it went like a past one.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IfLike {
    /// The current high less this cycle's full drawdown.
    pub bottom_price: f64,
    /// The current high's date plus this cycle's days from high to bottom.
    pub bottom_date: NaiveDate,
    /// Today's close moved by `then_to_bottom_pct`, while that cycle's
    /// bottom was still ahead at the same point.
    pub price_from_same_point: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PastCycle {
    /// High year - bottom year, e.g. "2017-2018".
    pub name: String,
    pub halving: NaiveDate,
    pub peak_date: NaiveDate,
    pub peak: f64,
    pub days_halving_to_peak: i64,
    pub bottom_date: NaiveDate,
    pub bottom: f64,
    pub drawdown_pct: f64,
    pub days_peak_to_bottom: i64,
    pub days_halving_to_bottom: i64,
    pub days_bottom_to_next_halving: i64,
    /// Weekly close values of the week of the bottom.
    pub rsi_1w_at_bottom: Option<f64>,
    pub sma200_1w_at_bottom: Option<f64>,
    pub vs_sma200_1w_at_bottom_pct: Option<f64>,
    /// The lowest weekly RSI from the high to the next halving.
    pub lowest_rsi_1w: Option<f64>,
    pub lowest_rsi_1w_week: Option<NaiveDate>,
    /// Weekly closes under the 200-week average from the high to the next
    /// halving; null where the table is too short for the average.
    pub weeks_closed_below_sma200_1w: Option<usize>,
    pub same_point: Option<SamePoint>,
    pub if_this_cycle_matched: Option<IfLike>,
}

/// The current cycle.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Now {
    /// The last closed day.
    pub date: NaiveDate,
    /// The last closed 1h close when there is one, else the day's close.
    pub close: f64,
    pub halving: NaiveDate,
    pub days_since_halving: i64,
    pub ath: f64,
    pub ath_date: NaiveDate,
    pub days_halving_to_ath: i64,
    pub days_since_ath: i64,
    pub drawdown_pct: f64,
    /// The lowest low after the high so far.
    pub low_since_ath: Option<f64>,
    pub low_since_ath_date: Option<NaiveDate>,
    pub low_since_ath_drawdown_pct: Option<f64>,
    pub rsi_1w: Option<f64>,
    pub sma200_1w: Option<f64>,
    pub vs_sma200_1w_pct: Option<f64>,
    pub lowest_rsi_1w_since_ath: Option<f64>,
    pub weeks_closed_below_sma200_1w_since_ath: Option<usize>,
}

/// A closed bar of the current cycle with its exact day.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    pub date: NaiveDate,
    pub high: f64,
    pub low: f64,
    pub close: f64,
}

/// Weekly RSI and 200-week average at each week.
struct Weekly {
    rsi: Vec<Option<f64>>,
    sma: Vec<Option<f64>>,
}

impl Weekly {
    fn of(closes: &[f64]) -> Self {
        Self {
            rsi: math::rsi_series(closes, RSI_LENGTH),
            sma: math::sma_series(closes, SMA_LENGTH),
        }
    }
}

/// The completed cycles in the table, each from one halving to the next:
/// the high within two years of the halving, then the lowest low after it
/// before the next halving.
pub fn past_cycles(weeks: &[Week]) -> Vec<PastCycle> {
    let closes: Vec<f64> = weeks.iter().map(|week| week.close).collect();
    let weekly = Weekly::of(&closes);
    let halvings = halvings();
    halvings
        .windows(2)
        .filter_map(|pair| past_cycle(weeks, &weekly, pair[0], pair[1]))
        .collect()
}

fn past_cycle(
    weeks: &[Week],
    weekly: &Weekly,
    halving: NaiveDate,
    next: NaiveDate,
) -> Option<PastCycle> {
    let in_cycle = |week: &Week| week.start + Duration::days(6) >= halving && week.start < next;
    let first = weeks.iter().position(in_cycle)?;
    let end = weeks.iter().rposition(in_cycle)? + 1;
    // The table must reach the next halving, or the cycle is not complete.
    if weeks.last()?.start + Duration::days(6) < next {
        return None;
    }
    let peak_end = weeks
        .iter()
        .rposition(|week| week.start <= halving + Duration::days(PEAK_WINDOW_DAYS))?
        + 1;
    let peak =
        (first..peak_end.min(end)).max_by(|&a, &b| weeks[a].high.total_cmp(&weeks[b].high))?;
    let bottom = (peak + 1..end).min_by(|&a, &b| weeks[a].low.total_cmp(&weeks[b].low))?;
    let (peak_week, bottom_week) = (weeks[peak], weeks[bottom]);
    let bear = peak..end;
    let lowest_rsi = bear
        .clone()
        .filter_map(|index| weekly.rsi[index].map(|rsi| (index, rsi)))
        .min_by(|a, b| a.1.total_cmp(&b.1));
    let below: Option<usize> = bear
        .clone()
        .map(|index| weekly.sma[index].map(|sma| weeks[index].close < sma))
        .try_fold(0, |count, below| {
            below.map(|below| count + usize::from(below))
        });
    let sma_at_bottom = weekly.sma[bottom];
    Some(PastCycle {
        name: format!(
            "{}-{}",
            peak_week.high_date.format("%Y"),
            bottom_week.low_date.format("%Y")
        ),
        halving,
        peak_date: peak_week.high_date,
        peak: peak_week.high,
        days_halving_to_peak: days(halving, peak_week.high_date),
        bottom_date: bottom_week.low_date,
        bottom: bottom_week.low,
        drawdown_pct: pct(peak_week.high, bottom_week.low),
        days_peak_to_bottom: days(peak_week.high_date, bottom_week.low_date),
        days_halving_to_bottom: days(halving, bottom_week.low_date),
        days_bottom_to_next_halving: days(bottom_week.low_date, next),
        rsi_1w_at_bottom: weekly.rsi[bottom],
        sma200_1w_at_bottom: sma_at_bottom,
        vs_sma200_1w_at_bottom_pct: sma_at_bottom.map(|sma| pct(sma, bottom_week.close)),
        lowest_rsi_1w: lowest_rsi.map(|(_, rsi)| rsi),
        lowest_rsi_1w_week: lowest_rsi.map(|(index, _)| weeks[index].start),
        weeks_closed_below_sma200_1w: below,
        same_point: None,
        if_this_cycle_matched: None,
    })
}

/// Fills in each past cycle's values at `days_since_ath` after its high,
/// and where the current cycle would go if it matched.
pub fn compare(cycles: &mut [PastCycle], weeks: &[Week], now: &Now) {
    let closes: Vec<f64> = weeks.iter().map(|week| week.close).collect();
    let weekly = Weekly::of(&closes);
    for cycle in cycles.iter_mut() {
        let date = cycle.peak_date + Duration::days(now.days_since_ath);
        cycle.same_point = weeks
            .iter()
            .position(|week| week.start <= date && date < week.start + Duration::days(7))
            .and_then(|index| {
                let peak = weeks
                    .iter()
                    .position(|week| week.high_date == cycle.peak_date)?;
                let week = weeks[index];
                let low_so_far = weeks[peak..=index]
                    .iter()
                    .map(|week| week.low)
                    .fold(f64::INFINITY, f64::min);
                let bottom_in = cycle.bottom_date <= date;
                Some(SamePoint {
                    date,
                    week: week.start,
                    close: week.close,
                    vs_peak_pct: pct(cycle.peak, week.close),
                    low_so_far_vs_peak_pct: pct(cycle.peak, low_so_far),
                    rsi_1w: weekly.rsi[index],
                    vs_sma200_1w_pct: weekly.sma[index].map(|sma| pct(sma, week.close)),
                    bottom_in,
                    then_to_bottom_pct: pct(week.close, cycle.bottom),
                    days_to_bottom: days(date, cycle.bottom_date),
                })
            });
        cycle.if_this_cycle_matched = Some(IfLike {
            bottom_price: now.ath * (1.0 + cycle.drawdown_pct / 100.0),
            bottom_date: now.ath_date + Duration::days(cycle.days_peak_to_bottom),
            price_from_same_point: cycle
                .same_point
                .as_ref()
                .filter(|point| !point.bottom_in)
                .map(|point| now.close * (1.0 + point.then_to_bottom_pct / 100.0)),
        });
    }
}

/// The current cycle from daily bars that reach back to the last halving
/// and weekly bars (closed weeks, oldest first) for RSI and the average.
/// `hour_close`, the last closed 1h close, is the price the close, the
/// drawdown and the 200-week distance use (the same price `spot_status`
/// uses); without it, the last closed day's close.
pub fn now(days_bars: &[Bar], weeks_bars: &[Bar], hour_close: Option<f64>) -> Result<Now, String> {
    let halving = *halvings().last().ok_or("no halvings")?;
    let since: Vec<&Bar> = days_bars.iter().filter(|bar| bar.date >= halving).collect();
    let first = days_bars.first().ok_or("no daily candles")?;
    if first.date > halving {
        return Err(format!(
            "daily candles start {}, after the {halving} halving",
            first.date
        ));
    }
    let last = **since.last().ok_or("no daily candles since the halving")?;
    let ath_index = (0..since.len())
        .max_by(|&a, &b| since[a].high.total_cmp(&since[b].high))
        .ok_or("no daily candles")?;
    let ath = *since[ath_index];
    let low = since[ath_index + 1..]
        .iter()
        .min_by(|a, b| a.low.total_cmp(&b.low))
        .copied();

    let closes: Vec<f64> = weeks_bars.iter().map(|bar| bar.close).collect();
    let weekly = Weekly::of(&closes);
    let since_ath = weeks_bars
        .iter()
        .position(|bar| bar.date + Duration::days(6) >= ath.date)
        .unwrap_or(weeks_bars.len());
    let lowest_rsi = weekly.rsi[since_ath..]
        .iter()
        .flatten()
        .copied()
        .min_by(f64::total_cmp);
    let below = (since_ath..weeks_bars.len())
        .map(|index| weekly.sma[index].map(|sma| weeks_bars[index].close < sma))
        .try_fold(0, |count, below| {
            below.map(|below| count + usize::from(below))
        })
        .filter(|_| since_ath < weeks_bars.len());
    let sma = weekly.sma.last().copied().flatten();
    let close = hour_close.unwrap_or(last.close);
    Ok(Now {
        date: last.date,
        close,
        halving,
        days_since_halving: days(halving, last.date),
        ath: ath.high,
        ath_date: ath.date,
        days_halving_to_ath: days(halving, ath.date),
        days_since_ath: days(ath.date, last.date),
        drawdown_pct: pct(ath.high, close),
        low_since_ath: low.map(|bar| bar.low),
        low_since_ath_date: low.map(|bar| bar.date),
        low_since_ath_drawdown_pct: low.map(|bar| pct(ath.high, bar.low)),
        rsi_1w: weekly.rsi.last().copied().flatten(),
        sma200_1w: sma,
        vs_sma200_1w_pct: sma.map(|sma| pct(sma, close)),
        lowest_rsi_1w_since_ath: lowest_rsi,
        weeks_closed_below_sma200_1w_since_ath: below,
    })
}

/// The past cycles side by side: the range of each measure.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Ranges {
    pub drawdown_pct: [f64; 2],
    pub days_peak_to_bottom: [i64; 2],
    pub days_halving_to_peak: [i64; 2],
    pub days_halving_to_bottom: [i64; 2],
    pub bottom_price_if_matched: Option<[f64; 2]>,
    pub bottom_date_if_matched: Option<[NaiveDate; 2]>,
}

pub fn ranges(cycles: &[PastCycle]) -> Option<Ranges> {
    fn span<T: Copy + PartialOrd>(values: impl Iterator<Item = T>) -> Option<[T; 2]> {
        values.fold(None, |span, value| match span {
            None => Some([value, value]),
            Some([low, high]) => Some([
                if value < low { value } else { low },
                if value > high { value } else { high },
            ]),
        })
    }
    Some(Ranges {
        drawdown_pct: span(cycles.iter().map(|c| c.drawdown_pct))?,
        days_peak_to_bottom: span(cycles.iter().map(|c| c.days_peak_to_bottom))?,
        days_halving_to_peak: span(cycles.iter().map(|c| c.days_halving_to_peak))?,
        days_halving_to_bottom: span(cycles.iter().map(|c| c.days_halving_to_bottom))?,
        bottom_price_if_matched: span(
            cycles
                .iter()
                .filter_map(|c| c.if_this_cycle_matched.as_ref().map(|m| m.bottom_price)),
        ),
        bottom_date_if_matched: span(
            cycles
                .iter()
                .filter_map(|c| c.if_this_cycle_matched.as_ref().map(|m| m.bottom_date)),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn the_table_is_whole_and_ends_at_the_last_halving() {
        let weeks = history().unwrap();
        assert_eq!(weeks[0].start, date("2011-09-05"));
        assert_eq!(weeks.last().unwrap().start, date("2024-04-15"));
        assert!(weeks.iter().all(|w| w.low <= w.close && w.close <= w.high));
        assert!(
            weeks
                .iter()
                .all(|w| w.start.format("%a").to_string() == "Mon")
        );
    }

    #[test]
    fn past_cycles_match_known_highs_and_lows() {
        let cycles = past_cycles(&history().unwrap());
        let got: Vec<_> = cycles
            .iter()
            .map(|c| {
                (
                    c.name.as_str(),
                    c.peak_date,
                    c.peak,
                    c.bottom_date,
                    c.bottom,
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (
                    "2013-2015",
                    date("2013-11-30"),
                    1163.0,
                    date("2015-01-14"),
                    152.4
                ),
                (
                    "2017-2018",
                    date("2017-12-17"),
                    19666.0,
                    date("2018-12-15"),
                    3122.28
                ),
                (
                    "2021-2022",
                    date("2021-11-10"),
                    69000.0,
                    date("2022-11-21"),
                    15479.0
                ),
            ]
        );
        let c2018 = &cycles[1];
        assert_eq!(c2018.days_peak_to_bottom, 363);
        assert_eq!(c2018.days_halving_to_peak, 526);
        assert!((c2018.drawdown_pct + 84.12).abs() < 0.01);
        // History starts 2011-09: no 200-week average at the 2015 bottom.
        assert_eq!(cycles[0].sma200_1w_at_bottom, None);
        assert_eq!(cycles[0].weeks_closed_below_sma200_1w, None);
        assert!(c2018.sma200_1w_at_bottom.is_some());
        assert!(c2018.rsi_1w_at_bottom.is_some_and(|rsi| rsi < 40.0));
        assert!(c2018.weeks_closed_below_sma200_1w.is_some());
    }

    #[test]
    fn a_bad_table_is_refused() {
        let head = "week,open,high,low,close,high_day,low_day\n";
        assert!(parse_history(head).is_err());
        assert!(parse_history(&format!("{head}2020-01-06,1,2,1,1,0,9\n")).is_err());
        assert!(
            parse_history(&format!(
                "{head}2020-01-06,1,2,1,1,0,0\n2020-01-20,1,2,1,1,0,0\n"
            ))
            .is_err()
        );
    }

    fn bar(date: NaiveDate, high: f64, low: f64, close: f64) -> Bar {
        Bar {
            date,
            high,
            low,
            close,
        }
    }

    #[test]
    fn the_current_cycle_and_the_comparison() {
        let halving = date("2024-04-20");
        // Daily: up to a high of 200 on day 500, then down to 80, close 100.
        let days_bars: Vec<Bar> = (0..700)
            .map(|day| {
                let date = halving - Duration::days(5) + Duration::days(day);
                match day {
                    505 => bar(date, 200.0, 150.0, 190.0),
                    650 => bar(date, 120.0, 80.0, 90.0),
                    699 => bar(date, 110.0, 95.0, 100.0),
                    _ => bar(date, 150.0, 100.0, 120.0),
                }
            })
            .collect();
        let weeks_bars: Vec<Bar> = (0..400)
            .map(|week| {
                bar(
                    date("2019-01-07") + Duration::weeks(week),
                    1.0,
                    1.0,
                    100.0 + week as f64,
                )
            })
            .collect();
        let now = now(&days_bars, &weeks_bars, None).unwrap();
        assert_eq!(now.ath, 200.0);
        assert_eq!(now.ath_date, halving + Duration::days(500));
        assert_eq!(now.days_since_ath, 194);
        assert_eq!(now.drawdown_pct, -50.0);
        assert_eq!(now.low_since_ath, Some(80.0));
        assert_eq!(now.low_since_ath_drawdown_pct, Some(-60.0));
        assert!(now.sma200_1w.is_some());
        assert_eq!(now.weeks_closed_below_sma200_1w_since_ath, Some(0));

        let weeks = history().unwrap();
        let mut cycles = past_cycles(&weeks);
        compare(&mut cycles, &weeks, &now);
        let c2018 = &cycles[1];
        let point = c2018.same_point.as_ref().unwrap();
        assert_eq!(point.date, date("2017-12-17") + Duration::days(194));
        assert!(!point.bottom_in);
        assert_eq!(point.days_to_bottom, 363 - 194);
        let matched = c2018.if_this_cycle_matched.as_ref().unwrap();
        assert!((matched.bottom_price - 200.0 * (1.0 + c2018.drawdown_pct / 100.0)).abs() < 1e-9);
        assert_eq!(matched.bottom_date, now.ath_date + Duration::days(363));
        assert!(matched.price_from_same_point.is_some());
        let ranges = ranges(&cycles).unwrap();
        assert!(ranges.drawdown_pct[0] < ranges.drawdown_pct[1]);
    }

    #[test]
    fn the_last_hourly_close_drives_close_drawdown_and_the_200w_distance() {
        let halving = date("2024-04-20");
        let days_bars: Vec<Bar> = (0..10)
            .map(|day| bar(halving + Duration::days(day), 200.0, 100.0, 150.0))
            .collect();
        let weeks_bars: Vec<Bar> = (0..250)
            .map(|week| bar(date("2019-01-07") + Duration::weeks(week), 1.0, 1.0, 120.0))
            .collect();
        let daily = now(&days_bars, &weeks_bars, None).unwrap();
        assert_eq!(daily.close, 150.0);
        assert_eq!(daily.vs_sma200_1w_pct, Some(25.0));

        // Same weekly average, the hourly close: what spot_status computes,
        // (close - sma) / sma.
        let hourly = now(&days_bars, &weeks_bars, Some(90.0)).unwrap();
        assert_eq!(hourly.close, 90.0);
        assert_eq!(hourly.date, daily.date);
        assert_eq!(hourly.sma200_1w, Some(120.0));
        assert_eq!(hourly.vs_sma200_1w_pct, Some(-25.0));
        assert!((hourly.drawdown_pct + 55.0).abs() < 1e-9);
    }

    #[test]
    fn daily_candles_must_reach_the_halving() {
        let days_bars = [bar(date("2024-05-01"), 1.0, 1.0, 1.0)];
        assert!(
            now(&days_bars, &[], None)
                .unwrap_err()
                .contains("after the")
        );
    }
}
