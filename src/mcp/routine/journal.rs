//! The report's track record: the calls each report makes (setups with
//! entry, stop and targets, and its read of a market with the levels that
//! would confirm it) are kept one JSON line each in `journal.jsonl`, and
//! graded later against the hourly candles that followed. Nothing here
//! trades; a "fill" means price traded through the entry.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;

pub const JOURNAL_FILE: &str = "journal.jsonl";
/// The same call again within this many hours is not recorded twice.
const DUPLICATE_HOURS: i64 = 20;
/// Entries within this % of each other count as the same.
const DUPLICATE_PCT: f64 = 0.5;
const HOUR_MS: i64 = 3_600_000;
/// The confirmed grade: an entry needs a 1h MSS within this many bars of the
/// touch (the same window that makes a setup LIVE).
pub const CONFIRM_BARS: usize = 24;
/// The confirmed grade: fees and slippage for the whole trade, in % of its
/// size.
pub const COST_PCT: f64 = 0.1;
/// Fewer decided setups than this say little about the true rate.
pub const ENOUGH_SETUPS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A trade setup: direction, entry, stop, targets.
    Setup,
    /// A read of the market: a bias and the levels that would confirm it.
    Read,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub id: String,
    pub recorded_ms: i64,
    pub kind: Kind,
    pub coin: String,
    /// perp or spot.
    pub market: String,
    pub exchange: String,
    /// long or short (setups), bullish, bearish or neutral (reads).
    pub direction: String,
    /// The setup's status when recorded, e.g. LIVE or WATCH.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Price when recorded.
    pub price: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t1: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t2: Option<f64>,
    /// Reads: the level whose break up would confirm the bull case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bull_level: Option<f64>,
    /// Reads: the level whose break down would confirm the bear case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bear_level: Option<f64>,
    /// Context labels to compare later, e.g. "with 1W trend", "extended".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl Call {
    fn same_as(&self, other: &Call) -> bool {
        let near = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(a), Some(b)) => {
                (a - b).abs() / a.abs().max(f64::MIN_POSITIVE) * 100.0 <= DUPLICATE_PCT
            }
            (None, None) => true,
            _ => false,
        };
        self.kind == other.kind
            && self.coin == other.coin
            && self.market == other.market
            && (self.recorded_ms - other.recorded_ms).abs() < DUPLICATE_HOURS * HOUR_MS
            && match self.kind {
                Kind::Setup => self.direction == other.direction && near(self.entry, other.entry),
                Kind::Read => true,
            }
    }

    /// Why a setup's numbers do not make sense, if they do not.
    pub fn check(&self) -> Result<(), String> {
        let name = format!("{} {}", self.coin, self.direction);
        match self.kind {
            Kind::Setup => {
                let (Some(entry), Some(stop)) = (self.entry, self.stop) else {
                    return Err(format!("{name}: a setup needs entry and stop"));
                };
                let long = match self.direction.as_str() {
                    "long" => true,
                    "short" => false,
                    other => {
                        return Err(format!(
                            "{name}: direction must be long or short, not '{other}'"
                        ));
                    }
                };
                if (long && stop >= entry) || (!long && stop <= entry) {
                    return Err(format!(
                        "{name}: the stop is on the wrong side of the entry"
                    ));
                }
                for target in [self.t1, self.t2].into_iter().flatten() {
                    if (long && target <= entry) || (!long && target >= entry) {
                        return Err(format!(
                            "{name}: a target is on the wrong side of the entry"
                        ));
                    }
                }
            }
            Kind::Read => {
                if !["bullish", "bearish", "neutral"].contains(&self.direction.as_str()) {
                    return Err(format!(
                        "{name}: a read's direction is bullish, bearish or neutral"
                    ));
                }
            }
        }
        Ok(())
    }
}

/// All recorded calls, oldest first. A missing file is an empty journal.
pub fn read(path: &Path) -> Result<Vec<Call>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("could not read {}: {error}", path.display())),
    };
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(number, line)| {
            serde_json::from_str(line)
                .map_err(|error| format!("{} line {}: {error}", path.display(), number + 1))
        })
        .collect()
}

/// Appends the calls that are not already recorded. Returns, per call,
/// its ID and whether it was a duplicate (then the saved call's ID).
pub fn record(path: &Path, calls: Vec<Call>) -> Result<Vec<(String, bool)>, String> {
    let mut saved = read(path)?;
    let mut lines = String::new();
    let mut out = Vec::new();
    for call in calls {
        call.check()?;
        if let Some(existing) = saved.iter().find(|existing| existing.same_as(&call)) {
            out.push((existing.id.clone(), true));
            continue;
        }
        lines.push_str(&serde_json::to_string(&call).map_err(|error| error.to_string())?);
        lines.push('\n');
        out.push((call.id.clone(), false));
        saved.push(call);
    }
    if !lines.is_empty() {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|error| format!("could not create {}: {error}", dir.display()))?;
        }
        use std::os::unix::fs::OpenOptionsExt;
        // Your trades: readable by you only, like the saved reports.
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)
            .and_then(|mut file| file.write_all(lines.as_bytes()))
            .map_err(|error| format!("could not write {}: {error}", path.display()))?;
    }
    Ok(out)
}

/// An hourly bar after the call.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    pub time: i64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Graded {
    pub id: String,
    pub recorded_ms: i64,
    pub kind: Kind,
    pub coin: String,
    pub direction: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Setups: "not filled", "open", "stopped", "t1" or "t2". Reads:
    /// "bull level first", "bear level first", "neither level" or "no levels".
    pub outcome: String,
    /// Setups: the R result (-1 stopped, T1's or T2's R, an open trade's
    /// R at the last close; none when not filled).
    pub r: Option<f64>,
    /// Setups after the fill: the best and worst excursion, in R.
    pub best_r: Option<f64>,
    pub worst_r: Option<f64>,
    pub filled_ms: Option<i64>,
    pub closed_ms: Option<i64>,
    /// Reads: whether the bias was right so far (by the first level hit,
    /// else by the move since); none while undecided or neutral.
    pub right: Option<bool>,
    /// Price change since the call, %.
    pub move_pct: f64,
    pub hours: i64,
}

/// Grades a call against the hourly bars that opened after it (oldest
/// first). A bar that reaches both the stop and a target counts as the
/// stop (the worse case).
pub fn grade(call: &Call, bars: &[Bar]) -> Graded {
    let last = bars.last().map_or(call.price, |bar| bar.close);
    let mut graded = Graded {
        id: call.id.clone(),
        recorded_ms: call.recorded_ms,
        kind: call.kind,
        coin: call.coin.clone(),
        direction: call.direction.clone(),
        status: call.status.clone(),
        tags: call.tags.clone(),
        outcome: String::new(),
        r: None,
        best_r: None,
        worst_r: None,
        filled_ms: None,
        closed_ms: None,
        right: None,
        move_pct: (last - call.price) / call.price * 100.0,
        hours: bars.len() as i64,
    };
    match call.kind {
        Kind::Setup => grade_setup(call, bars, last, &mut graded),
        Kind::Read => grade_read(call, bars, &mut graded),
    }
    graded
}

fn grade_setup(call: &Call, bars: &[Bar], last: f64, graded: &mut Graded) {
    let (Some(entry), Some(stop)) = (call.entry, call.stop) else {
        graded.outcome = "not filled".to_owned();
        return;
    };
    let long = call.direction == "long";
    // Signed: profit per unit in the trade's direction.
    let gain = |price: f64| if long { price - entry } else { entry - price };
    let risk = gain(stop).abs();
    let r = |price: f64| gain(price) / risk;
    let reaches = |bar: &Bar, level: f64, favourable: bool| match (long, favourable) {
        (true, true) | (false, false) => bar.high >= level,
        (true, false) | (false, true) => bar.low <= level,
    };
    let Some(fill) = bars
        .iter()
        .position(|bar| bar.low <= entry && entry <= bar.high)
    else {
        graded.outcome = "not filled".to_owned();
        return;
    };
    graded.filled_ms = Some(bars[fill].time);
    let mut best = f64::MIN;
    let mut worst = f64::MAX;
    let mut t1_hit = false;
    for bar in &bars[fill..] {
        let (favourable, adverse) = if long {
            (bar.high, bar.low)
        } else {
            (bar.low, bar.high)
        };
        best = best.max(r(favourable));
        worst = worst.min(r(adverse));
        if reaches(bar, stop, false) {
            graded.outcome = if t1_hit { "t1" } else { "stopped" }.to_owned();
            graded.r = Some(if t1_hit {
                call.t1.map_or(-1.0, r)
            } else {
                -1.0
            });
            graded.closed_ms = Some(bar.time);
            break;
        }
        if let Some(t2) = call.t2
            && reaches(bar, t2, true)
        {
            graded.outcome = "t2".to_owned();
            graded.r = Some(r(t2));
            graded.closed_ms = Some(bar.time);
            break;
        }
        if let Some(t1) = call.t1
            && reaches(bar, t1, true)
        {
            t1_hit = true;
            if call.t2.is_none() {
                graded.outcome = "t1".to_owned();
                graded.r = Some(r(t1));
                graded.closed_ms = Some(bar.time);
                break;
            }
        }
    }
    if graded.outcome.is_empty() {
        // Still open; past T1 it counts T1's R, else the last close.
        graded.outcome = if t1_hit { "t1" } else { "open" }.to_owned();
        graded.r = Some(match (t1_hit, call.t1) {
            (true, Some(t1)) => r(t1),
            _ => r(last),
        });
    }
    graded.best_r = Some(best);
    graded.worst_r = Some(worst);
}

/// The stop or the target came before an entry: there is no trade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoEntry;

/// Grades a setup the way it is meant to be traded. `confirms` says per bar
/// whether a 1h MSS in the setup's direction closed on it.
///
/// - A LIVE setup already had its MSS: a touch of the entry within
///   [`CONFIRM_BARS`] fills there. Any other touch needs an MSS within that
///   many bars, and enters at that bar's close.
/// - No entry when the stop or the target is reached first, or when the
///   target leaves nothing after costs.
/// - The whole position closes at T1 (T2 without one) or the stop, whichever
///   comes first, less [`COST_PCT`].
///
/// None for a read.
pub fn grade_confirmed(call: &Call, bars: &[Bar], confirms: &[bool]) -> Option<Graded> {
    if call.kind != Kind::Setup {
        return None;
    }
    // Shares the call's fields; the outcome is set below.
    let mut graded = grade(call, bars);
    graded.outcome = "no entry".to_owned();
    graded.r = None;
    graded.best_r = None;
    graded.worst_r = None;
    graded.filled_ms = None;
    graded.closed_ms = None;
    let position = match confirmed_position(call, bars, confirms) {
        Ok(Some(position)) => position,
        Ok(None) => {
            graded.outcome = "waiting".to_owned();
            return Some(graded);
        }
        Err(NoEntry) => return Some(graded),
    };
    let Some(run) = position.run(bars) else {
        return Some(graded);
    };
    graded.filled_ms = Some(bars[position.bar].time);
    graded.closed_ms = run.closed.map(|bar| bars[bar].time);
    graded.outcome = match (run.closed, run.at_target) {
        (None, _) => "open",
        (Some(_), false) => "stopped",
        (Some(_), true) if call.t1.is_some() => "t1",
        (Some(_), true) => "t2",
    }
    .to_owned();
    graded.r = Some(run.r);
    graded.best_r = Some(run.best_r);
    graded.worst_r = Some(run.worst_r);
    Some(graded)
}

/// A trade with one stop and one target, whole size in and out.
#[derive(Debug, Clone, Copy)]
pub struct Position {
    pub long: bool,
    pub entry: f64,
    /// The bar it was entered on.
    pub bar: usize,
    /// Entered while that bar was trading, not at its close.
    pub mid_bar: bool,
    pub stop: f64,
    pub target: Option<f64>,
}

/// How a [`Position`] went. R is after [`COST_PCT`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Run {
    /// The bar it closed on; none while open.
    pub closed: Option<usize>,
    /// Closed at the target, not the stop.
    pub at_target: bool,
    /// The result, or an open trade's at the last close.
    pub r: f64,
    pub best_r: f64,
    pub worst_r: f64,
}

impl Position {
    /// Follows the trade over `bars`. A bar that reaches both the stop and
    /// the target counts as the stop. None when the stop is on the wrong
    /// side or the target leaves nothing after costs.
    pub fn run(&self, bars: &[Bar]) -> Option<Run> {
        let gain = |price: f64| {
            if self.long {
                price - self.entry
            } else {
                self.entry - price
            }
        };
        let risk = -gain(self.stop);
        let cost = self.entry * COST_PCT / 100.0;
        let r = |price: f64| (gain(price) - cost) / risk;
        if risk <= 0.0 || self.target.is_some_and(|target| r(target) <= 0.0) {
            return None;
        }
        let mut run = Run {
            closed: None,
            at_target: false,
            r: r(bars.last()?.close),
            best_r: r(self.entry),
            worst_r: r(self.entry),
        };
        // An entry at the bar's close starts on the next bar.
        let first = if self.mid_bar { self.bar } else { self.bar + 1 };
        for (index, bar) in bars.iter().enumerate().skip(first) {
            let (favourable, adverse) = if self.long {
                (bar.high, bar.low)
            } else {
                (bar.low, bar.high)
            };
            run.worst_r = run.worst_r.min(r(adverse));
            if gain(adverse) <= gain(self.stop) {
                run.closed = Some(index);
                run.r = r(self.stop);
                break;
            }
            // The fill bar's best price may have come before the fill.
            if self.mid_bar && index == self.bar {
                continue;
            }
            run.best_r = run.best_r.max(r(favourable));
            if let Some(target) = self.target
                && gain(favourable) >= gain(target)
            {
                run.closed = Some(index);
                run.at_target = true;
                run.r = r(target);
                break;
            }
        }
        Some(run)
    }
}

/// The trade of the confirmed grade (see [`grade_confirmed`]), or none yet.
pub fn confirmed_position(
    call: &Call,
    bars: &[Bar],
    confirms: &[bool],
) -> Result<Option<Position>, NoEntry> {
    let (Some(level), Some(stop)) = (call.entry, call.stop) else {
        return Err(NoEntry);
    };
    let long = call.direction == "long";
    let enter = |bar, entry, mid_bar| {
        Ok(Some(Position {
            long,
            entry,
            bar,
            mid_bar,
            stop,
            target: call.t1.or(call.t2),
        }))
    };
    let live = call.status.as_deref() == Some("LIVE");
    let mut touched: Option<usize> = None;
    for (index, bar) in bars.iter().enumerate() {
        let reaches = |price: f64| {
            if long {
                bar.low <= price
            } else {
                bar.high >= price
            }
        };
        if reaches(level) {
            if live && index < CONFIRM_BARS {
                return enter(index, level, true);
            }
            touched = Some(index);
        }
        if reaches(stop) {
            return Err(NoEntry);
        }
        let Some(touch) = touched else {
            continue;
        };
        if confirms.get(index).copied().unwrap_or(false) && index - touch < CONFIRM_BARS {
            return enter(index, bar.close, false);
        }
        let at_target = call.t1.or(call.t2).is_some_and(|target| {
            if long {
                bar.high >= target
            } else {
                bar.low <= target
            }
        });
        if at_target && index > touch {
            return Err(NoEntry);
        }
    }
    Ok(None)
}

fn grade_read(call: &Call, bars: &[Bar], graded: &mut Graded) {
    let first = bars.iter().find_map(|bar| {
        let bull = call.bull_level.is_some_and(|level| bar.high >= level);
        let bear = call.bear_level.is_some_and(|level| bar.low <= level);
        match (bull, bear) {
            (true, false) => Some(("bull level first", true, bar.time)),
            (false, true) => Some(("bear level first", false, bar.time)),
            // Both in one hour: no telling which came first.
            (true, true) => Some(("both levels in one hour", false, bar.time)),
            (false, false) => None,
        }
    });
    let bullish = match call.direction.as_str() {
        "bullish" => Some(true),
        "bearish" => Some(false),
        _ => None,
    };
    match first {
        Some((outcome, went_up, time)) => {
            graded.outcome = outcome.to_owned();
            graded.closed_ms = Some(time);
            graded.right = (outcome != "both levels in one hour")
                .then_some(())
                .and(bullish.map(|bullish| bullish == went_up));
        }
        None => {
            graded.outcome = if call.bull_level.is_none() && call.bear_level.is_none() {
                "no levels"
            } else {
                "neither level"
            }
            .to_owned();
            graded.right = bullish
                .filter(|_| graded.move_pct.abs() >= 1.0)
                .map(|bullish| bullish == (graded.move_pct > 0.0));
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Tally {
    pub calls: usize,
    pub filled: usize,
    pub open: usize,
    pub wins: usize,
    pub losses: usize,
    /// Wins out of closed (won or stopped) setups, %.
    pub win_rate_pct: Option<f64>,
    /// Where the true rate probably lies (95%), were the setups independent.
    pub win_rate_range_pct: Option<(f64, f64)>,
    /// Sum of R over closed setups.
    pub total_r: f64,
    pub average_r: Option<f64>,
}

impl Tally {
    fn add(&mut self, graded: &Graded) {
        self.calls += 1;
        if graded.filled_ms.is_some() {
            self.filled += 1;
        }
        let closed = graded.closed_ms.is_some();
        match graded.outcome.as_str() {
            "open" => self.open += 1,
            "t1" | "t2" => self.wins += 1,
            "stopped" => self.losses += 1,
            _ => {}
        }
        if closed || graded.outcome == "t1" {
            self.total_r += graded.r.unwrap_or_default();
        }
        let decided = self.wins + self.losses;
        self.win_rate_pct = (decided > 0).then(|| self.wins as f64 / decided as f64 * 100.0);
        self.win_rate_range_pct = win_rate_range(self.wins, decided);
        self.average_r = (decided > 0).then(|| self.total_r / decided as f64);
    }

    pub fn decided(&self) -> usize {
        self.wins + self.losses
    }
}

/// The 95% Wilson score interval of `wins` out of `decided`, in %.
fn win_rate_range(wins: usize, decided: usize) -> Option<(f64, f64)> {
    if decided == 0 {
        return None;
    }
    const Z: f64 = 1.96;
    let n = decided as f64;
    let rate = wins as f64 / n;
    let scale = 1.0 + Z * Z / n;
    let center = (rate + Z * Z / (2.0 * n)) / scale;
    let half = Z * (rate * (1.0 - rate) / n + Z * Z / (4.0 * n * n)).sqrt() / scale;
    Some((
        (center - half).max(0.0) * 100.0,
        (center + half).min(1.0) * 100.0,
    ))
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Summary {
    pub setups: Tally,
    pub by_direction: std::collections::BTreeMap<String, Tally>,
    pub by_status: std::collections::BTreeMap<String, Tally>,
    pub by_tag: std::collections::BTreeMap<String, Tally>,
    pub by_coin: std::collections::BTreeMap<String, Tally>,
    pub reads: usize,
    pub reads_right: usize,
    pub reads_wrong: usize,
}

pub fn summary<'a>(graded: impl IntoIterator<Item = &'a Graded>) -> Summary {
    let mut out = Summary::default();
    for call in graded {
        match call.kind {
            Kind::Setup => {
                out.setups.add(call);
                out.by_direction
                    .entry(call.direction.clone())
                    .or_default()
                    .add(call);
                out.by_coin.entry(call.coin.clone()).or_default().add(call);
                if let Some(status) = &call.status {
                    out.by_status.entry(status.clone()).or_default().add(call);
                }
                for tag in &call.tags {
                    out.by_tag.entry(tag.clone()).or_default().add(call);
                }
            }
            Kind::Read => {
                out.reads += 1;
                match call.right {
                    Some(true) => out.reads_right += 1,
                    Some(false) => out.reads_wrong += 1,
                    None => {}
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(direction: &str, entry: f64, stop: f64, t1: f64, t2: Option<f64>) -> Call {
        Call {
            id: "s1".to_owned(),
            recorded_ms: 0,
            kind: Kind::Setup,
            coin: "BTC".to_owned(),
            market: "perp".to_owned(),
            exchange: "okx".to_owned(),
            direction: direction.to_owned(),
            status: Some("WATCH".to_owned()),
            price: entry,
            entry: Some(entry),
            stop: Some(stop),
            t1: Some(t1),
            t2,
            bull_level: None,
            bear_level: None,
            tags: vec!["with 1W trend".to_owned()],
            note: String::new(),
        }
    }

    fn bars(ranges: &[(f64, f64)]) -> Vec<Bar> {
        ranges
            .iter()
            .enumerate()
            .map(|(i, &(low, high))| Bar {
                time: i as i64 * HOUR_MS,
                high,
                low,
                close: (low + high) / 2.0,
            })
            .collect()
    }

    #[test]
    fn a_long_that_fills_and_reaches_t2() {
        let call = setup("long", 100.0, 95.0, 105.0, Some(110.0));
        let graded = grade(
            &call,
            &bars(&[
                (101.0, 103.0),
                (99.0, 102.0),
                (101.0, 106.0),
                (104.0, 111.0),
            ]),
        );
        assert_eq!(graded.outcome, "t2");
        assert_eq!(graded.r, Some(2.0));
        assert_eq!(graded.filled_ms, Some(HOUR_MS));
        assert_eq!(graded.best_r, Some(2.2));
        assert_eq!(graded.worst_r, Some(-0.2));
    }

    #[test]
    fn a_short_stopped_before_its_target_and_a_bar_with_both_is_the_stop() {
        let call = setup("short", 100.0, 104.0, 96.0, None);
        let graded = grade(&call, &bars(&[(99.0, 101.0), (98.0, 105.0)]));
        assert_eq!(graded.outcome, "stopped");
        assert_eq!(graded.r, Some(-1.0));
        let graded = grade(&call, &bars(&[(99.5, 100.5), (95.0, 104.5)]));
        assert_eq!(graded.outcome, "stopped");
    }

    #[test]
    fn unfilled_open_and_t1_then_stop() {
        let call = setup("long", 100.0, 95.0, 105.0, Some(110.0));
        assert_eq!(grade(&call, &bars(&[(101.0, 104.0)])).outcome, "not filled");
        let open = grade(&call, &bars(&[(99.0, 101.0), (101.0, 103.0)]));
        assert_eq!(open.outcome, "open");
        assert_eq!(open.r, Some(0.4));
        let t1 = grade(
            &call,
            &bars(&[(99.0, 101.0), (102.0, 106.0), (94.0, 103.0)]),
        );
        assert_eq!((t1.outcome.as_str(), t1.r), ("t1", Some(1.0)));
        assert!(t1.closed_ms.is_some());
    }

    #[test]
    fn reads_are_graded_by_the_first_level_hit() {
        let mut call = setup("long", 100.0, 95.0, 105.0, None);
        call.kind = Kind::Read;
        call.direction = "bearish".to_owned();
        call.bull_level = Some(108.0);
        call.bear_level = Some(92.0);
        let graded = grade(&call, &bars(&[(95.0, 101.0), (91.0, 99.0), (100.0, 109.0)]));
        assert_eq!(graded.outcome, "bear level first");
        assert_eq!(graded.right, Some(true));
        let graded = grade(&call, &bars(&[(99.0, 101.0)]));
        assert_eq!(
            (graded.outcome.as_str(), graded.right),
            ("neither level", None)
        );
    }

    #[test]
    fn record_skips_duplicates_and_checks_numbers() {
        let dir = std::env::temp_dir().join(format!("orbit-tape-journal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(JOURNAL_FILE);
        let first = setup("long", 100.0, 95.0, 105.0, None);
        let mut again = first.clone();
        again.id = "s2".to_owned();
        again.entry = Some(100.3);
        again.recorded_ms = 2 * HOUR_MS;
        let mut later = again.clone();
        later.id = "s3".to_owned();
        later.recorded_ms = 30 * HOUR_MS;
        let out = record(&path, vec![first, again, later]).unwrap();
        assert_eq!(
            out,
            [
                ("s1".to_owned(), false),
                ("s1".to_owned(), true),
                ("s3".to_owned(), false)
            ]
        );
        assert_eq!(read(&path).unwrap().len(), 2);
        let wrong = setup("long", 100.0, 101.0, 105.0, None);
        assert!(
            record(&path, vec![wrong])
                .unwrap_err()
                .contains("wrong side")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 100 with a stop at 90 and T1 at 120: 2R, less 0.01R of costs.
    fn confirmed(status: &str, ranges: &[(f64, f64)], mss: &[usize]) -> Graded {
        let mut call = setup("long", 100.0, 90.0, 120.0, Some(150.0));
        call.status = Some(status.to_owned());
        let flags: Vec<bool> = (0..ranges.len())
            .map(|index| mss.contains(&index))
            .collect();
        grade_confirmed(&call, &bars(ranges), &flags).unwrap()
    }

    #[test]
    fn a_touch_without_an_mss_is_no_trade() {
        // Touched, then stopped: the touch grade loses 1R, this one nothing.
        let graded = confirmed("WATCH", &[(99.0, 105.0), (89.0, 101.0)], &[]);
        assert_eq!((graded.outcome.as_str(), graded.r), ("no entry", None));
        assert_eq!(graded.filled_ms, None);
        // Touched, then straight to the target: missed.
        let graded = confirmed("WATCH", &[(99.0, 105.0), (101.0, 121.0)], &[]);
        assert_eq!(graded.outcome, "no entry");
        // Touched and nothing since.
        let graded = confirmed("WATCH", &[(99.0, 105.0), (101.0, 104.0)], &[]);
        assert_eq!(graded.outcome, "waiting");
        // An MSS before any touch, or too long after it, does not count.
        let graded = confirmed("WATCH", &[(104.0, 108.0), (99.0, 105.0)], &[0]);
        assert_eq!(graded.outcome, "waiting");
        let mut late = vec![(99.0, 105.0)];
        late.resize(CONFIRM_BARS + 1, (102.0, 108.0));
        let graded = confirmed("WATCH", &late, &[CONFIRM_BARS]);
        assert_eq!(graded.outcome, "waiting");
        let graded = confirmed("WATCH", &late, &[CONFIRM_BARS - 1]);
        assert_eq!(graded.outcome, "open");
    }

    #[test]
    fn an_mss_entry_pays_its_close_and_costs_and_leaves_at_t1() {
        // Entry at the MSS bar's close, (108 + 102) / 2 = 105: 15 risked.
        let ranges = [(99.0, 105.0), (102.0, 108.0), (104.0, 155.0)];
        let graded = confirmed("WATCH", &ranges, &[1]);
        assert_eq!(graded.outcome, "t1");
        // T1, not the T2 the same bar reached: (120 - 105 - 0.105) / 15.
        assert!((graded.r.unwrap() - 0.993).abs() < 1e-9, "{graded:?}");
        let graded = confirmed("WATCH", &[ranges[0], ranges[1], (89.0, 121.0)], &[1]);
        assert_eq!(graded.outcome, "stopped");
        assert!((graded.r.unwrap() + 1.007).abs() < 1e-9, "{graded:?}");
        // The close is past T1: nothing left to earn.
        let graded = confirmed("WATCH", &[(99.0, 105.0), (114.0, 128.0)], &[1]);
        assert_eq!(graded.outcome, "no entry");
    }

    #[test]
    fn a_live_setup_fills_on_a_touch_while_its_mss_is_fresh() {
        let graded = confirmed("LIVE", &[(104.0, 108.0), (99.0, 121.0)], &[]);
        // The bar's high may have come before the fill.
        assert_eq!(graded.outcome, "open");
        let graded = confirmed("LIVE", &[(99.0, 105.0), (101.0, 121.0)], &[]);
        assert_eq!(graded.outcome, "t1");
        assert!((graded.r.unwrap() - 1.99).abs() < 1e-9, "{graded:?}");
        let graded = confirmed("LIVE", &[(89.0, 105.0)], &[]);
        assert_eq!(graded.outcome, "stopped");
        // A day later the MSS is old: a new one is needed.
        let mut late = vec![(104.0, 108.0); CONFIRM_BARS];
        late.push((99.0, 105.0));
        assert_eq!(confirmed("LIVE", &late, &[]).outcome, "waiting");
    }

    #[test]
    fn a_confirmed_short_mirrors_the_long() {
        let mut call = setup("short", 100.0, 110.0, 80.0, None);
        call.status = Some("WATCH".to_owned());
        let ranges = [(95.0, 101.0), (92.0, 98.0), (79.0, 96.0)];
        let graded = grade_confirmed(&call, &bars(&ranges), &[false, true, false]).unwrap();
        assert_eq!(graded.outcome, "t1");
        // Entry 95, 15 risked, 15 to T1, 0.095 of costs.
        assert!((graded.r.unwrap() - 14.905 / 15.0).abs() < 1e-9);
    }

    #[test]
    fn the_likely_range_narrows_with_more_setups() {
        let (low, high) = win_rate_range(24, 40).unwrap();
        assert!((low - 44.6).abs() < 0.1 && (high - 73.7).abs() < 0.1);
        let (more_low, more_high) = win_rate_range(240, 400).unwrap();
        assert!(more_low > low && more_high < high);
        assert_eq!(win_rate_range(0, 0), None);
    }

    #[test]
    fn the_summary_counts_by_tag() {
        let win = setup("long", 100.0, 95.0, 105.0, None);
        let loss = setup("long", 100.0, 95.0, 105.0, None);
        let graded = [
            grade(&win, &bars(&[(99.0, 101.0), (102.0, 106.0)])),
            grade(&loss, &bars(&[(99.0, 101.0), (94.0, 99.0)])),
        ];
        let summary = summary(&graded);
        assert_eq!((summary.setups.wins, summary.setups.losses), (1, 1));
        assert_eq!(summary.setups.win_rate_pct, Some(50.0));
        assert_eq!(summary.setups.total_r, 0.0);
        assert_eq!(summary.by_tag["with 1W trend"].calls, 2);
    }
}
