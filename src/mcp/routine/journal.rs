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
        self.average_r = (decided > 0).then(|| self.total_r / decided as f64);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Summary {
    pub setups: Tally,
    pub by_direction: std::collections::BTreeMap<String, Tally>,
    pub by_status: std::collections::BTreeMap<String, Tally>,
    pub by_tag: std::collections::BTreeMap<String, Tally>,
    pub reads: usize,
    pub reads_right: usize,
    pub reads_wrong: usize,
}

pub fn summary(graded: &[Graded]) -> Summary {
    let mut out = Summary::default();
    for call in graded {
        match call.kind {
            Kind::Setup => {
                out.setups.add(call);
                out.by_direction
                    .entry(call.direction.clone())
                    .or_default()
                    .add(call);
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
