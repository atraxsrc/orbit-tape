//! `orbit-tape replay`: the routine's Roman Setup rules over a year of
//! closed 1h candles, for every coin of the plan. It answers whether the
//! rules made money after costs, and which filters helped, on candles that
//! were not used to pick them. Places nothing and changes no settings.
//!
//! Two ways in, both by [`super::setups`]' own rules on the candles closed by
//! then: the daily report's LIVE and WATCH calls, entered like the track
//! record's stricter grade, and every bias-aligned 1h MSS that closes on a
//! LIVE setup. One trade at a time per coin; followed like the track record
//! ([`journal::Position`]).

use super::{HOUR_MS, OrbitTapeMcp, STRUCTURE_FRAMES, Snapshot, journal, setups, structure};
use crate::headless::{self, PerpExchange, Series};
use crate::mcp::{CandleSource, LiveCandles, Paths, indicator_config, number, perp_exchange};
use data::config::plan::Plan;
use exchange::{Kline, Ticker, TickerInfo, Timeframe};
use indicator_engine::CompiledIndicator;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const DAY_MS: i64 = 24 * HOUR_MS;
const WEEK_MS: i64 = 7 * DAY_MS;
/// Bars before the first trade: the indicator's and the averages' history.
const WARM_UP: usize = 2000;
/// Hours handed to [`Snapshot`]: the last month and some.
const RECENT_HOURS: usize = 800;
const RECENT_DAYS: usize = 260;
const DEFAULT_DAYS: usize = 365;
/// The daily report is taken to be written at this hour (UTC).
const REPORT_HOUR: i64 = 10;
/// The share of the period the filter is picked on; the rest checks it.
const OLDER_SHARE: f64 = 2.0 / 3.0;
/// A filter needs this many older trades to be picked.
const MIN_PICK: usize = 100;
const RESAMPLES: usize = 2000;
/// Random entries per real trade, within this many bars of it.
const RANDOM_ENTRIES: u64 = 5;
const RANDOM_BARS: u64 = 720;

pub const USAGE: &str = "\
usage: orbit-tape replay [--days <n>] [--candles <folder>] [--trades <file.csv>]

Replays the Roman Setup rules of your plan (plan.toml) over past 1h candles of
every coin in its universe, two ways: the daily report's LIVE and WATCH calls,
entered like the app's track record (after a 1H MSS), and every 1H MSS that
closes on a LIVE setup. Costs are taken off. Filters are compared on the older
two thirds of the period and the best one is checked on the newer third.
Places nothing and changes no settings.

  --days      days to replay (default 365, at most 1000)
  --candles   folder the candles are saved in and read from again. Default:
              the replay folder in the data folder. Delete it for fresh ones
              or for more days
  --trades    also write every trade to this CSV file

The first run downloads the candles, which takes several minutes.";

struct Arguments {
    days: usize,
    candles: PathBuf,
    trades: Option<PathBuf>,
}

fn parse(arguments: &[String]) -> Result<Arguments, String> {
    let mut out = Arguments {
        days: DEFAULT_DAYS,
        candles: data::data_path(Some("replay")),
        trades: None,
    };
    let mut rest = arguments.iter();
    while let Some(argument) = rest.next() {
        let mut value = || {
            rest.next()
                .ok_or_else(|| format!("{argument} needs a value"))
        };
        match argument.as_str() {
            "--days" => {
                let text = value()?;
                out.days = text
                    .parse()
                    .ok()
                    .filter(|days| (30..=1000).contains(days))
                    .ok_or_else(|| format!("--days must be 30 to 1000, not '{text}'"))?;
            }
            "--candles" => out.candles = value()?.into(),
            "--trades" => out.trades = Some(value()?.into()),
            other => return Err(format!("unknown option '{other}' (see --help)")),
        }
    }
    Ok(out)
}

/// Runs the replay and prints the result; returns the exit code.
pub fn run(arguments: &[String]) -> i32 {
    if arguments
        .iter()
        .any(|argument| argument == "--help" || argument == "-h")
    {
        println!("{USAGE}");
        return 0;
    }
    match parse(arguments).and_then(|arguments| replay(&arguments)) {
        Ok(text) => {
            println!("{text}");
            0
        }
        Err(error) => {
            eprintln!("orbit-tape replay: {error}");
            1
        }
    }
}

fn replay(arguments: &Arguments) -> Result<String, String> {
    // Volume in the quote currency, like the app's charts.
    exchange::unit::qty::set_preferred_currency(exchange::SizeUnit::Quote);
    let source = Arc::new(LiveCandles::default());
    let server = OrbitTapeMcp::new(Paths::installed(), source.clone());
    let plan = server.plan()?;
    let (_, roman) = server.roman()?;
    let exchange = perp_exchange(&plan.universe.exchange)?;
    let mut coins = plan.universe.coins.clone();
    // BTC's bias is one of the filters.
    if !coins.iter().any(|coin| coin == "BTC") {
        coins.push("BTC".to_owned());
    }
    let hours = arguments.days * 24;
    let candles = load(
        source.as_ref(),
        exchange,
        &coins,
        hours + WARM_UP,
        &arguments.candles,
    )?;
    let (markets, mut errors) = read_markets(&candles.series, &roman, &plan, hours);
    errors.extend(candles.errors);
    let report = Report::new(&markets, &plan);
    if let Some(path) = &arguments.trades {
        std::fs::write(path, report.trades_csv(&markets))
            .map_err(|error| format!("could not write {}: {error}", path.display()))?;
    }
    Ok(report.text(&markets, &errors))
}

// ------------------------------------------------------------------- candles

struct Loaded {
    /// Coin, 1h and weekly candles.
    series: Vec<(String, Series, Series)>,
    errors: Vec<String>,
}

/// The candles of every coin from `folder`, downloading and saving the ones
/// that are not there.
fn load(
    source: &LiveCandles,
    exchange: PerpExchange,
    coins: &[String],
    bars: usize,
    folder: &Path,
) -> Result<Loaded, String> {
    use iced::futures::StreamExt;
    std::fs::create_dir_all(folder)
        .map_err(|error| format!("could not create {}: {error}", folder.display()))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("could not start the runtime: {error}"))?;
    let done = AtomicUsize::new(0);
    let results: Vec<_> = runtime.block_on(
        iced::futures::stream::iter(coins)
            .map(|coin| {
                let done = &done;
                async move {
                    let hours =
                        saved_or_fetched(source, exchange, coin, Timeframe::H1, bars, folder).await;
                    let weeks =
                        saved_or_fetched(source, exchange, coin, Timeframe::W1, 200, folder).await;
                    eprint!(
                        "\rcandles: {} of {} coins",
                        done.fetch_add(1, Ordering::Relaxed) + 1,
                        coins.len()
                    );
                    (coin.clone(), hours, weeks)
                }
            })
            .buffered(super::COINS_PARALLEL)
            .collect(),
    );
    eprintln!();
    let mut loaded = Loaded {
        series: Vec::new(),
        errors: Vec::new(),
    };
    for (coin, hours, weeks) in results {
        match (hours, weeks) {
            (Ok(hours), Ok(weeks)) => loaded.series.push((coin, hours, weeks)),
            (Err(error), _) | (_, Err(error)) => loaded.errors.push(format!("{coin}: {error}")),
        }
    }
    if loaded.series.is_empty() {
        return Err(format!("no candles ({})", loaded.errors.join("; ")));
    }
    Ok(loaded)
}

async fn saved_or_fetched(
    source: &LiveCandles,
    exchange: PerpExchange,
    coin: &str,
    timeframe: Timeframe,
    bars: usize,
    folder: &Path,
) -> Result<Series, String> {
    let name = if timeframe == Timeframe::H1 {
        "1h"
    } else {
        "1w"
    };
    let path = folder.join(format!("{coin}-{name}.csv"));
    if path.exists() {
        let mut series = read_series(&path, exchange)?;
        let extra = series.klines.len().saturating_sub(bars);
        series.klines.drain(..extra);
        return Ok(series);
    }
    let series = source
        .closed_candles(exchange, coin.to_owned(), timeframe, bars)
        .await?;
    write_series(&path, &series)?;
    Ok(series)
}

/// `# instrument tick`, a header, then one closed candle a line.
fn write_series(path: &Path, series: &Series) -> Result<(), String> {
    use std::fmt::Write;
    let mut text = format!(
        "# {} {}\ntime,open,high,low,close,volume\n",
        series.instrument,
        series.ticker_info.min_ticksize.as_f32()
    );
    for kline in &series.klines {
        let _ = writeln!(
            text,
            "{},{},{},{},{},{}",
            kline.time.as_u64(),
            kline.open.to_f64(),
            kline.high.to_f64(),
            kline.low.to_f64(),
            kline.close.to_f64(),
            kline.volume.total().to_f64()
        );
    }
    std::fs::write(path, text)
        .map_err(|error| format!("could not write {}: {error}", path.display()))
}

fn read_series(path: &Path, exchange: PerpExchange) -> Result<Series, String> {
    let bad = |what: &str| format!("{}: {what}", path.display());
    let text = std::fs::read_to_string(path).map_err(|error| bad(&error.to_string()))?;
    let mut lines = text.lines();
    let (instrument, tick) = lines
        .next()
        .and_then(|line| line.strip_prefix("# "))
        .and_then(|line| line.split_once(' '))
        .and_then(|(instrument, tick)| Some((instrument, tick.parse::<f32>().ok()?)))
        .ok_or_else(|| bad("no '# instrument tick' line"))?;
    let ticker = Ticker::new(instrument, exchange.exchange());
    let ticker_info = TickerInfo::new(ticker, tick, 1.0, None);
    let klines = lines
        .skip(1)
        .map(|line| {
            let mut fields = line.split(',');
            let time = fields.next()?.parse::<u64>().ok()?;
            let mut next = || fields.next()?.parse::<f64>().ok();
            Some(Kline::new(
                time,
                next()?,
                next()?,
                next()?,
                next()?,
                exchange::Volume::TotalOnly(exchange::unit::Qty::from_f64(next()?)),
                ticker_info.min_ticksize,
            ))
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| bad("a line is not a candle"))?;
    Ok(Series {
        instrument: instrument.to_owned(),
        ticker_info,
        klines,
    })
}

// ------------------------------------------------------------------- signals

/// A setup at the close of a bar, with what the filters look at.
#[derive(Debug, Clone)]
struct Signal {
    /// The bar it was read on; a trade can start on the next.
    bar: usize,
    status: setups::Status,
    /// When that bar closed.
    time: i64,
    long: bool,
    close: f64,
    /// The setup's own entry: the level, for a retest.
    level: f64,
    stop: f64,
    t1: Option<f64>,
    t2: Option<f64>,
    leverage: f64,
    entry_distance_pct: f64,
    /// The weekly trend goes the trade's way (none when it has none).
    with_week: Option<bool>,
    /// BTC's 12H bias goes the trade's way. Filled in once BTC is read.
    with_btc: Option<bool>,
    /// The daily chart already ran far this way (the report's "chasing").
    extended: bool,
}

impl Signal {
    /// T1's distance over the stop's, from the price at the signal.
    fn reward(&self) -> f64 {
        self.t1.map_or(0.0, |t1| {
            (t1 - self.close).abs() / (self.close - self.stop).abs()
        })
    }
}

/// One coin's bars and signals.
struct CoinMarket {
    coin: String,
    bars: Vec<journal::Bar>,
    /// The first bar of the replayed period.
    first: usize,
    /// LIVE setups at the close of their MSS bar.
    signals: Vec<Signal>,
    /// The LIVE and WATCH setups of each day's report.
    calls: Vec<Signal>,
    /// Bias-aligned MSS up and down, per bar.
    shifts: Vec<(bool, bool)>,
    /// The 12H bias at each bar's close.
    bias: Vec<i8>,
}

/// Reads every coin's signals, several at once.
fn read_markets(
    series: &[(String, Series, Series)],
    roman: &CompiledIndicator,
    plan: &Plan,
    hours: usize,
) -> (Vec<CoinMarket>, Vec<String>) {
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(1, |cores| (cores.get() / 2).max(1));
    let mut results: Vec<(usize, Result<CoinMarket, String>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut out = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some((coin, hourly, weekly)) = series.get(index) else {
                            return out;
                        };
                        eprint!("\rreplaying: {} of {} coins", index + 1, series.len());
                        out.push((index, read_coin(coin, hourly, weekly, roman, plan, hours)));
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap_or_default())
            .collect()
    });
    eprintln!();
    results.sort_by_key(|(index, _)| *index);
    let mut markets = Vec::new();
    let mut errors = Vec::new();
    for (index, result) in results {
        match result {
            Ok(market) => markets.push(market),
            Err(error) => errors.push(format!("{}: {error}", series[index].0)),
        }
    }
    let btc: HashMap<i64, i8> = markets
        .iter()
        .find(|market| market.coin == "BTC")
        .map(|btc| {
            btc.bars
                .iter()
                .zip(&btc.bias)
                .map(|(bar, bias)| (bar.time + HOUR_MS, *bias))
                .collect()
        })
        .unwrap_or_default();
    for signal in markets
        .iter_mut()
        .flat_map(|market| market.signals.iter_mut().chain(&mut market.calls))
    {
        signal.with_btc = btc
            .get(&signal.time)
            .filter(|bias| **bias != 0)
            .map(|bias| (*bias > 0) == signal.long);
    }
    (markets, errors)
}

fn read_coin(
    coin: &str,
    hourly: &Series,
    weekly: &Series,
    roman: &CompiledIndicator,
    plan: &Plan,
    hours: usize,
) -> Result<CoinMarket, String> {
    let first = hourly.klines.len().saturating_sub(hours).max(WARM_UP);
    if first >= hourly.klines.len() {
        return Err(format!("only {} 1h candles", hourly.klines.len()));
    }
    let inputs: Vec<(String, String)> = plan.roman.inputs_for(coin).into_iter().collect();
    let config = indicator_config(roman, &inputs)?;
    let mut bias = Vec::with_capacity(hourly.klines.len());
    let mut shifts = Vec::with_capacity(hourly.klines.len());
    // The bars to read a setup on, with the indicator's values there.
    let mut wanted: Vec<(usize, BTreeMap<String, Option<f64>>)> = Vec::new();
    let is_report = |time: i64| (time + HOUR_MS).rem_euclid(DAY_MS) == REPORT_HOUR * HOUR_MS;
    headless::run_closed(
        roman,
        &config,
        hourly.ticker_info,
        &hourly.klines,
        |bar, output| {
            let plot = |id: &str| output.plots.iter().find(|plot| plot.id == id);
            let fired = |id: &str| {
                plot(id)
                    .is_some_and(|plot| matches!(plot.value, indicator_engine::Value::Bool(true)))
            };
            bias.push(
                plot("x_bias")
                    .and_then(|plot| number(&plot.value))
                    .unwrap_or(0.0) as i8,
            );
            let (up, down) = (fired("ltf_mss_up"), fired("ltf_mss_down"));
            shifts.push((up, down));
            let time = hourly.klines[bar].time.as_u64() as i64;
            if bar >= first && (up || down || is_report(time)) {
                let values = output
                    .plots
                    .iter()
                    .filter(|plot| plot.id.starts_with("x_"))
                    .map(|plot| (plot.id.clone(), number(&plot.value)))
                    .collect();
                wanted.push((bar, values));
            }
        },
    )?;

    let days = daily(hourly);
    let rules = setups::Rules {
        max_stop_pct: plan.prop.max_stop_pct,
        leverage: plan.prop.leverage_of(coin),
        risk_pct: plan.prop.risk_pct,
        counter_trend_risk_pct: plan.prop.counter_trend_risk_pct,
    };
    let (mut signals, mut calls) = (Vec::new(), Vec::new());
    for (bar, values) in wanted {
        let open = hourly.klines[bar].time.as_u64() as i64;
        let time = open + HOUR_MS;
        let hours = part(hourly, bar + 1, RECENT_HOURS);
        let days = part(&days, closed_before(&days, DAY_MS, time), RECENT_DAYS);
        let weeks = part(weekly, closed_before(weekly, WEEK_MS, time), 200);
        let Some(signal) = read_setup(bar, time, values, &hours, &days, &weeks, &rules) else {
            continue;
        };
        if is_report(open) {
            calls.push(signal.clone());
        }
        let (up, down) = shifts[bar];
        let shifted = if signal.long { up } else { down };
        // A 12H candle that closes with this bar can flip the bias. The next
        // bar shows it, and so did the chart at the moment of the entry.
        let keeps = bias
            .get(bar + 1)
            .is_some_and(|bias| *bias == if signal.long { 1 } else { -1 });
        if shifted && keeps && signal.status == setups::Status::Live {
            signals.push(signal);
        }
    }
    Ok(CoinMarket {
        coin: coin.to_owned(),
        bars: super::journal_bars(hourly),
        first,
        signals,
        calls,
        shifts,
        bias,
    })
}

/// The setup at the close of `bar`, if the daily report would call it LIVE
/// or WATCH.
fn read_setup(
    bar: usize,
    time: i64,
    values: BTreeMap<String, Option<f64>>,
    hours: &Series,
    days: &Series,
    weeks: &Series,
    rules: &setups::Rules,
) -> Option<Signal> {
    let snapshot = Snapshot::new(hours, days, None, None);
    let input = setups::CoinInput {
        close: snapshot.close,
        atr: snapshot.atr_1d,
        high_24h: snapshot.high_24h,
        low_24h: snapshot.low_24h,
        high_1m: snapshot.high_1m,
        low_1m: snapshot.low_1m,
        values,
    };
    let setup = input.setup(rules);
    let status = [setups::Status::Live, setups::Status::Watch]
        .into_iter()
        .find(|status| setup.statuses.contains(status))?;
    let trade = setup.trade?;
    let long = trade.direction == setups::Direction::Long;
    let width = |timeframe: Timeframe| {
        STRUCTURE_FRAMES
            .iter()
            .find(|(frame, ..)| *frame == timeframe)
            .map_or(3, |(_, width, _)| *width)
    };
    let week = structure::analyze(&super::structure_bars(weeks), width(Timeframe::W1));
    let day = structure::analyze(&super::structure_bars(days), width(Timeframe::D1));
    let sign = if long { 1.0 } else { -1.0 };
    let extended = day.is_some_and(|day| {
        let stretch = day.stretch;
        stretch.vs_sma20_atr.is_some_and(|value| value * sign > 2.0)
            || stretch
                .move_5_bars_atr
                .is_some_and(|value| value * sign > 2.5)
            || stretch
                .rsi
                .is_some_and(|rsi| if long { rsi > 70.0 } else { rsi < 30.0 })
    });
    Some(Signal {
        bar,
        status,
        time,
        long,
        close: snapshot.close,
        level: trade.entry,
        stop: trade.stop,
        t1: trade.t1,
        t2: trade.t2,
        leverage: rules.leverage,
        entry_distance_pct: trade.entry_distance_pct,
        with_week: match week.map(|week| week.trend) {
            Some("up") => Some(long),
            Some("down") => Some(!long),
            _ => None,
        },
        with_btc: None,
        extended,
    })
}

/// How many candles of `series` had closed by `time`.
fn closed_before(series: &Series, span: i64, time: i64) -> usize {
    series
        .klines
        .partition_point(|kline| kline.time.as_u64() as i64 + span <= time)
}

/// The last `count` candles before index `end`.
fn part(series: &Series, end: usize, count: usize) -> Series {
    Series {
        instrument: series.instrument.clone(),
        ticker_info: series.ticker_info,
        klines: series.klines[end.saturating_sub(count)..end].to_vec(),
    }
}

/// UTC days made of the hourly candles; only whole ones.
fn daily(hours: &Series) -> Series {
    let day = |kline: &Kline| kline.time.as_u64() / DAY_MS as u64;
    let klines = hours
        .klines
        .chunk_by(|a, b| day(a) == day(b))
        .filter(|group| group.len() == 24)
        .map(|group| {
            let volume = group.iter().map(|k| k.volume.total().to_f64()).sum();
            Kline::new(
                group[0].time.as_u64(),
                group[0].open.to_f64(),
                group
                    .iter()
                    .map(|k| k.high.to_f64())
                    .fold(f64::MIN, f64::max),
                group
                    .iter()
                    .map(|k| k.low.to_f64())
                    .fold(f64::MAX, f64::min),
                group[group.len() - 1].close.to_f64(),
                exchange::Volume::TotalOnly(exchange::unit::Qty::from_f64(volume)),
                hours.ticker_info.min_ticksize,
            )
        })
        .collect();
    Series {
        instrument: hours.instrument.clone(),
        ticker_info: hours.ticker_info,
        klines,
    }
}

// -------------------------------------------------------------------- trades

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    /// The daily report's calls, graded like the track record.
    Report,
    /// In at the MSS close, out at T1: the track record's rules.
    CloseToT1,
    /// In at the MSS close, out at T2.
    CloseToT2,
    /// In at the level within a day of the MSS, out at T1.
    RetestToT1,
}

const STYLES: [(&str, Style); 4] = [
    ("Daily report's calls, exit at T1", Style::Report),
    ("Any MSS, at its close, exit at T1", Style::CloseToT1),
    ("Any MSS, at its close, exit at T2", Style::CloseToT2),
    ("Any MSS, level again, exit at T1", Style::RetestToT1),
];

type Filter = (&'static str, fn(&Signal) -> bool);

/// Fixed before the first run. More of them, or tuned numbers, would find a
/// winner by luck.
const FILTERS: [Filter; 10] = [
    ("Every setup", |_| true),
    ("With the weekly trend", |s| s.with_week == Some(true)),
    ("Not against the weekly trend", |s| {
        s.with_week != Some(false)
    }),
    ("Against the weekly trend", |s| s.with_week == Some(false)),
    ("With BTC's 12H bias", |s| s.with_btc == Some(true)),
    ("T1 at least 1R from the price", |s| s.reward() >= 1.0),
    ("Bigger coins (plan leverage 5+)", |s| s.leverage >= 5.0),
    ("Not chasing a daily move", |s| !s.extended),
    ("Longs only", |s| s.long),
    ("Shorts only", |s| !s.long),
];

/// A trade the replay took and closed.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Taken {
    market: usize,
    long: bool,
    entry: f64,
    stop: f64,
    target: f64,
    /// The first bar it could close on.
    bar: usize,
    opened: i64,
    closed: i64,
    r: f64,
    entry_distance_pct: f64,
}

/// The trades of one coin, one at a time. Those still open at the end are
/// left out.
fn trades(
    index: usize,
    market: &CoinMarket,
    style: Style,
    filter: fn(&Signal) -> bool,
    max_stop_pct: f64,
) -> Vec<Taken> {
    let source = if style == Style::Report {
        &market.calls
    } else {
        &market.signals
    };
    let mut positions: Vec<(&Signal, journal::Position)> = source
        .iter()
        .filter(|signal| filter(signal))
        .filter_map(|signal| Some((signal, position(market, signal, style)?)))
        // The track record takes a call's stop as it is.
        .filter(|(_, position)| {
            let stop_pct = (position.entry - position.stop).abs() / position.entry * 100.0;
            style == Style::Report || stop_pct <= max_stop_pct
        })
        .collect();
    // A call can wait for days. When several enter on one bar, the newest
    // one's numbers count.
    positions.sort_by_key(|(signal, position)| (position.bar, std::cmp::Reverse(signal.bar)));
    // The first bar a new trade may be entered on.
    let mut free_from = 0;
    let mut out = Vec::new();
    for (signal, position) in positions {
        let Some(target) = position.target.filter(|_| position.bar >= free_from) else {
            continue;
        };
        let Some(run) = position.run(&market.bars) else {
            continue;
        };
        free_from = run.closed.map_or(usize::MAX, |bar| bar + 1);
        if let Some(closed) = run.closed {
            let opened = market.bars[position.bar].time;
            out.push(Taken {
                market: index,
                long: signal.long,
                entry: position.entry,
                stop: position.stop,
                target,
                bar: position.bar,
                opened: if position.mid_bar {
                    opened
                } else {
                    opened + HOUR_MS
                },
                closed: market.bars[closed].time + HOUR_MS,
                r: run.r,
                entry_distance_pct: signal.entry_distance_pct,
            });
        }
    }
    out
}

/// A report call's trade by the track record's stricter grade.
fn report_position(market: &CoinMarket, signal: &Signal) -> Option<journal::Position> {
    let call = journal::Call {
        id: String::new(),
        recorded_ms: signal.time,
        kind: journal::Kind::Setup,
        coin: market.coin.clone(),
        market: "perp".to_owned(),
        exchange: String::new(),
        direction: if signal.long { "long" } else { "short" }.to_owned(),
        status: Some(
            if signal.status == setups::Status::Live {
                "LIVE"
            } else {
                "WATCH"
            }
            .to_owned(),
        ),
        price: signal.close,
        entry: Some(signal.level),
        stop: Some(signal.stop),
        t1: signal.t1,
        t2: signal.t2,
        bull_level: None,
        bear_level: None,
        tags: Vec::new(),
        note: String::new(),
    };
    let first = signal.bar + 1;
    // The track record follows a call this long.
    let last = (first + super::MAX_TRACK_DAYS as usize * 24).min(market.bars.len());
    let confirms: Vec<bool> = market.shifts[first..last]
        .iter()
        .map(|(up, down)| if signal.long { *up } else { *down })
        .collect();
    let position =
        journal::confirmed_position(&call, &market.bars[first..last], &confirms).ok()??;
    Some(journal::Position {
        bar: position.bar + first,
        ..position
    })
}

fn position(market: &CoinMarket, signal: &Signal, style: Style) -> Option<journal::Position> {
    let target = match style {
        Style::Report => return report_position(market, signal),
        Style::CloseToT2 => signal.t2?,
        Style::CloseToT1 | Style::RetestToT1 => signal.t1?,
    };
    let at = |entry, bar, mid_bar| journal::Position {
        long: signal.long,
        entry,
        bar,
        mid_bar,
        stop: signal.stop,
        target: Some(target),
    };
    if style != Style::RetestToT1 {
        return Some(at(signal.close, signal.bar, false));
    }
    let next = signal.bar + 1;
    let last = (next + journal::CONFIRM_BARS).min(market.bars.len());
    for (offset, bar) in market.bars[next..last].iter().enumerate() {
        let (reached, gone) = if signal.long {
            (bar.low <= signal.level, bar.high >= target)
        } else {
            (bar.high >= signal.level, bar.low <= target)
        };
        if reached {
            return Some(at(signal.level, next + offset, true));
        }
        if gone {
            return None;
        }
    }
    None
}

/// The same stop and target distances from random hours near each trade: what
/// the market gave anyone trading that way then, setup or not.
fn random_entries(markets: &[CoinMarket], trades: &[Taken]) -> Vec<Taken> {
    let mut random = Random(7);
    let mut out = Vec::new();
    for trade in trades {
        let market = &markets[trade.market];
        let from = trade
            .bar
            .saturating_sub(RANDOM_BARS as usize)
            .max(market.first);
        let to = (trade.bar + RANDOM_BARS as usize).min(market.bars.len() - 1);
        for _ in 0..RANDOM_ENTRIES {
            let bar = from + random.below((to - from).max(1) as u64) as usize;
            let entry = market.bars[bar].close;
            let scale = entry / trade.entry;
            let run = journal::Position {
                long: trade.long,
                entry,
                bar,
                mid_bar: false,
                stop: trade.stop * scale,
                target: Some(trade.target * scale),
            }
            .run(&market.bars);
            if let Some(run) = run
                && run.closed.is_some()
            {
                out.push(Taken { r: run.r, ..*trade });
            }
        }
    }
    out
}

/// SplitMix64: the same numbers on every run.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % limit
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Score {
    trades: usize,
    right_pct: f64,
    average_r: f64,
    /// Where the true average probably lies (95%).
    low: f64,
    high: f64,
}

impl Score {
    /// Coins move together, so the range comes from redrawing whole weeks,
    /// not single trades.
    fn new(trades: &[Taken]) -> Self {
        if trades.is_empty() {
            return Self::default();
        }
        let mut weeks: BTreeMap<i64, (f64, usize)> = BTreeMap::new();
        for trade in trades {
            let week = weeks.entry(trade.opened.div_euclid(WEEK_MS)).or_default();
            week.0 += trade.r;
            week.1 += 1;
        }
        let weeks: Vec<(f64, usize)> = weeks.into_values().collect();
        let mut random = Random(1);
        let mut averages: Vec<f64> = (0..RESAMPLES)
            .map(|_| {
                let (sum, count) = (0..weeks.len()).fold((0.0, 0), |(sum, count), _| {
                    let (r, trades) = weeks[random.below(weeks.len() as u64) as usize];
                    (sum + r, count + trades)
                });
                sum / count as f64
            })
            .collect();
        averages.sort_by(f64::total_cmp);
        let count = trades.len() as f64;
        Self {
            trades: trades.len(),
            right_pct: trades.iter().filter(|trade| trade.r > 0.0).count() as f64 / count * 100.0,
            average_r: trades.iter().map(|trade| trade.r).sum::<f64>() / count,
            low: averages[RESAMPLES * 25 / 1000],
            high: averages[RESAMPLES * 975 / 1000],
        }
    }

    fn cells(&self) -> String {
        if self.trades == 0 {
            return format!("{:>6}{:>7}{:>8}{:>16}", 0, "-", "-", "-");
        }
        let range = format!("{:+.2} to {:+.2}", self.low, self.high);
        format!(
            "{:>6}{:>6.0}%{:>+7.2}R{range:>16}",
            self.trades, self.right_pct, self.average_r
        )
    }
}

/// The account's view: at most `limit` trades open per direction.
#[derive(Debug, Default, PartialEq)]
struct Account {
    trades: usize,
    total_r: f64,
    /// The deepest fall from a high, in R, over closed trades.
    drawdown_r: f64,
    losses_in_a_row: usize,
}

impl Account {
    fn new(trades: &[Taken], limit: usize) -> Self {
        let mut trades = trades.to_vec();
        // At the same hour the one closest to its level first, as the report
        // ranks them.
        trades.sort_by(|a, b| {
            a.opened
                .cmp(&b.opened)
                .then(a.entry_distance_pct.total_cmp(&b.entry_distance_pct))
        });
        let mut taken: Vec<Taken> = Vec::new();
        for trade in trades {
            let open = taken
                .iter()
                .filter(|other| other.long == trade.long && other.closed > trade.opened)
                .count();
            if open < limit {
                taken.push(trade);
            }
        }
        taken.sort_by_key(|trade| trade.closed);
        let mut out = Self {
            trades: taken.len(),
            ..Self::default()
        };
        let (mut high, mut row) = (0.0_f64, 0);
        for trade in &taken {
            out.total_r += trade.r;
            high = high.max(out.total_r);
            out.drawdown_r = out.drawdown_r.max(high - out.total_r);
            row = if trade.r > 0.0 { 0 } else { row + 1 };
            out.losses_in_a_row = out.losses_in_a_row.max(row);
        }
        out
    }
}

// -------------------------------------------------------------------- report

struct Row {
    name: &'static str,
    trades: Vec<Taken>,
    older: Score,
    newer: Score,
}

/// The filters on one way in, and random entries to compare with.
struct Comparison {
    title: &'static str,
    /// The first is every setup.
    filters: Vec<Row>,
    random: Row,
}

impl Comparison {
    /// The filter whose older trades leave the least room for luck.
    fn picked(&self) -> Option<&Row> {
        self.filters[1..]
            .iter()
            .filter(|row| row.older.trades >= MIN_PICK)
            .max_by(|a, b| a.older.low.total_cmp(&b.older.low))
    }
}

fn table<'a>(title: &str, rows: impl Iterator<Item = &'a Row>) -> String {
    let head = format!(
        "{:>6}{:>7}{:>8}{:>16}",
        "trades", "right", "average", "likely range"
    );
    let mut text = format!(
        "\n{:<38}{:<37}   NEWER\n{title:<38}{head}   {head}\n",
        "", "OLDER"
    );
    for row in rows {
        text += &format!(
            "{:<38}{}   {}\n",
            row.name,
            row.older.cells(),
            row.newer.cells()
        );
    }
    text
}

struct Report {
    from: i64,
    split: i64,
    to: i64,
    styles: Vec<Row>,
    comparisons: Vec<Comparison>,
    max_correlated: usize,
    risk_pct: f64,
}

impl Report {
    fn new(markets: &[CoinMarket], plan: &Plan) -> Self {
        let from = markets
            .iter()
            .map(|market| market.bars[market.first].time)
            .min()
            .unwrap_or(0);
        let to = markets
            .iter()
            .filter_map(|market| market.bars.last())
            .map(|bar| bar.time + HOUR_MS)
            .max()
            .unwrap_or(0);
        let split = from + ((to - from) as f64 * OLDER_SHARE) as i64;
        let row = |name, trades: Vec<Taken>| {
            let (older, newer): (Vec<Taken>, Vec<Taken>) =
                trades.iter().partition(|trade| trade.opened < split);
            Row {
                name,
                older: Score::new(&older),
                newer: Score::new(&newer),
                trades,
            }
        };
        let all = |style, filter: fn(&Signal) -> bool| -> Vec<Taken> {
            markets
                .iter()
                .enumerate()
                .flat_map(|(index, market)| {
                    trades(index, market, style, filter, plan.prop.max_stop_pct)
                })
                .collect()
        };
        let comparison = |title, style| {
            let filters = FILTERS.map(|(name, filter)| row(name, all(style, filter)));
            Comparison {
                title,
                random: row(
                    "Random hours, same distances",
                    random_entries(markets, &filters[0].trades),
                ),
                filters: filters.into(),
            }
        };
        Self {
            from,
            split,
            to,
            styles: STYLES
                .map(|(name, style)| row(name, all(style, |_| true)))
                .into(),
            comparisons: vec![
                comparison("Daily report's calls", Style::Report),
                comparison("Any MSS, close to T1", Style::CloseToT1),
            ],
            max_correlated: plan.prop.max_correlated as usize,
            risk_pct: plan.prop.risk_pct,
        }
    }

    fn text(&self, markets: &[CoinMarket], errors: &[String]) -> String {
        let day = |time: i64| {
            chrono::DateTime::from_timestamp_millis(time)
                .map(|time| time.format("%d %b %Y").to_string())
                .unwrap_or_default()
        };
        let mut out = format!(
            "Roman Setup rules on {} coins, {} to {}. One trade per coin at a time,\n\
             {}% off for fees and slippage, funding not counted. Older part: until {}.\n",
            markets.len(),
            day(self.from),
            day(self.to),
            journal::COST_PCT,
            day(self.split),
        );
        out += &table("Ways in and out", self.styles.iter());
        for comparison in &self.comparisons {
            out += &table(
                comparison.title,
                comparison.filters.iter().chain([&comparison.random]),
            );
            out += &self.verdict(comparison);
        }
        if !errors.is_empty() {
            out += &format!("\nNot replayed: {}\n", errors.join("; "));
        }
        out += "\nThe coins are today's list, so ones that failed or were delisted are missing,\n\
                which flatters the result. Past results, not a promise.";
        out
    }

    fn verdict(&self, comparison: &Comparison) -> String {
        let picked = comparison.picked();
        let mut out = match picked {
            Some(row) => {
                let verdict = if row.older.low <= 0.0 {
                    "It was not clearly profitable even there."
                } else if row.newer.low > 0.0 {
                    "It held up on the newer part."
                } else if row.newer.average_r > 0.0 {
                    "On the newer part it stayed positive, but that could be luck."
                } else {
                    "It lost money on the newer part."
                };
                format!("Best filter on the older part: {}. {verdict}\n", row.name)
            }
            None => "Too few trades to pick a filter.\n".to_owned(),
        };
        if let Some(every) = comparison.filters.first() {
            let random = &comparison.random;
            out += &format!(
                "The rules against random hours: {:+.2}R a trade on the older part, {:+.2}R on \
                 the newer.\n",
                every.older.average_r - random.older.average_r,
                every.newer.average_r - random.newer.average_r,
            );
        }
        for row in comparison.filters.first().into_iter().chain(picked) {
            let account = Account::new(&row.trades, self.max_correlated);
            out += &format!(
                "As an account ({}, at most {} open per direction): {} trades, {:+.1}R \
                 ({:+.1}% at {}% risk),\n  deepest fall {:.1}R ({:.1}%), {} losses in a row.\n",
                row.name,
                self.max_correlated,
                account.trades,
                account.total_r,
                account.total_r * self.risk_pct,
                self.risk_pct,
                account.drawdown_r,
                account.drawdown_r * self.risk_pct,
                account.losses_in_a_row,
            );
        }
        out
    }

    /// Every trade of both ways in.
    fn trades_csv(&self, markets: &[CoinMarket]) -> String {
        let mut out = "way,coin,direction,opened_utc,closed_utc,entry,stop,target,r\n".to_owned();
        let all = self.comparisons.iter().flat_map(|comparison| {
            let trades = &comparison.filters[0].trades;
            trades.iter().map(|trade| (comparison.title, trade))
        });
        for (way, trade) in all {
            out += &format!(
                "\"{way}\",{},{},{},{},{},{},{},{:.3}\n",
                markets[trade.market].coin,
                if trade.long { "long" } else { "short" },
                crate::mcp::utc(trade.opened),
                crate::mcp::utc(trade.closed),
                trade.entry,
                trade.stop,
                trade.target,
                trade.r,
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tests::{csv_series, paths, server, temp_dir};

    const OKX_BTC: &str = "indicators/roman/tests/okx-btcusdt-perp-1h-20261125.csv";

    fn btc(timeframe: Timeframe) -> Series {
        let info = TickerInfo::new(
            Ticker::new("BTC-USDT-SWAP", exchange::adapter::Exchange::OkexLinear),
            0.1,
            0.01,
            None,
        );
        csv_series(OKX_BTC, "BTC-USDT-SWAP", info, timeframe, 20_000).unwrap()
    }

    fn market(hours: &Series) -> CoinMarket {
        let plan = Plan::load_from(&paths().plan).unwrap();
        let (_, roman) = server().roman().unwrap();
        let weeks = btc(Timeframe::W1);
        read_coin("BTC", hours, &weeks, &roman, &plan, 20_000).unwrap()
    }

    #[test]
    fn signals_do_not_change_when_later_candles_arrive() {
        let hours = btc(Timeframe::H1);
        let full = market(&hours);
        assert!(full.signals.len() >= 5, "{}", full.signals.len());
        assert!(full.calls.len() > full.bars.len() / 24 / 10);
        // Cut two bars after a signal in the middle: it needs the next bar.
        let middle = full.signals[full.signals.len() / 2].bar;
        let cut = market(&part(&hours, middle + 2, usize::MAX));
        let until = |signals: &[Signal], last: usize| -> Vec<String> {
            signals
                .iter()
                .filter(|signal| signal.bar <= last)
                .map(|signal| format!("{signal:?}"))
                .collect()
        };
        assert_eq!(
            until(&full.signals, middle),
            until(&cut.signals, usize::MAX)
        );
        assert_eq!(
            until(&full.calls, middle + 1),
            until(&cut.calls, usize::MAX)
        );
        for signal in &full.signals {
            assert!(signal.bar >= full.first);
            assert_eq!(signal.time, full.bars[signal.bar].time + HOUR_MS);
            assert_eq!(signal.close, full.bars[signal.bar].close);
            assert_eq!(signal.stop < signal.close, signal.long);
        }
    }

    #[test]
    fn saved_candles_read_back_the_same() {
        let dir = temp_dir("replay");
        let hours = part(&btc(Timeframe::H1), 50, 50);
        let path = dir.join("BTC-1h.csv");
        write_series(&path, &hours).unwrap();
        let read = read_series(&path, PerpExchange::Okx).unwrap();
        assert_eq!(read.klines, hours.klines);
        assert_eq!(read.instrument, hours.instrument);
        std::fs::write(&path, "time,open\n1,2\n").unwrap();
        assert!(read_series(&path, PerpExchange::Okx).is_err());
    }

    /// Hourly bars from (low, high), closing in the middle.
    fn flat(ranges: &[(f64, f64)], signals: Vec<Signal>) -> CoinMarket {
        CoinMarket {
            coin: "BTC".to_owned(),
            bars: ranges
                .iter()
                .enumerate()
                .map(|(index, &(low, high))| journal::Bar {
                    time: index as i64 * HOUR_MS,
                    high,
                    low,
                    close: (low + high) / 2.0,
                })
                .collect(),
            first: 0,
            calls: signals.clone(),
            signals,
            shifts: vec![(false, false); ranges.len()],
            bias: vec![1; ranges.len()],
        }
    }

    /// A long from 100: level 98, stop 95, T1 105, T2 110.
    fn long(bar: usize) -> Signal {
        Signal {
            bar,
            status: setups::Status::Live,
            time: (bar as i64 + 1) * HOUR_MS,
            long: true,
            close: 100.0,
            level: 98.0,
            stop: 95.0,
            t1: Some(105.0),
            t2: Some(110.0),
            leverage: 5.0,
            entry_distance_pct: 2.0,
            with_week: None,
            with_btc: None,
            extended: false,
        }
    }

    #[test]
    fn one_trade_at_a_time_and_each_style_its_own_entry_and_exit() {
        let bars = [
            (99.0, 101.0),
            (99.0, 101.0),
            (97.0, 101.0),
            (100.0, 106.0),
            (99.0, 101.0),
            (94.0, 101.0),
        ];
        let market = flat(&bars, vec![long(0), long(1), long(4)]);
        let take = |style| trades(0, &market, style, |_| true, 5.0);
        // The second signal comes while the first trade is open.
        let taken = take(Style::CloseToT1);
        assert_eq!(taken.len(), 2);
        assert!((taken[0].r - 0.98).abs() < 1e-9, "{taken:?}");
        assert!((taken[1].r + 1.02).abs() < 1e-9, "{taken:?}");
        assert_eq!((taken[0].opened, taken[0].closed), (HOUR_MS, 4 * HOUR_MS));
        // T2 is never reached: the first trade runs into the stop.
        let taken = take(Style::CloseToT2);
        assert_eq!(taken.len(), 1);
        assert!(taken[0].r < 0.0);
        // The level trades on bar 2: 3 risked for 7.
        let taken = take(Style::RetestToT1);
        assert_eq!((taken[0].entry, taken[0].bar), (98.0, 2));
        assert!((taken[0].r - (7.0 - 0.098) / 3.0).abs() < 1e-9);
        // A 5% stop is over a 4% limit.
        assert!(trades(0, &market, Style::CloseToT1, |_| true, 4.0).is_empty());
    }

    #[test]
    fn a_report_call_waits_for_its_touch_and_mss() {
        let bars = [
            (99.0, 101.0),
            (99.0, 101.0),
            (97.0, 101.0),
            (98.0, 101.0),
            (100.0, 106.0),
        ];
        let mut watch = long(0);
        watch.status = setups::Status::Watch;
        let mut market = flat(&bars, vec![watch.clone(), Signal { bar: 1, ..watch }]);
        let take = |market: &CoinMarket| trades(0, market, Style::Report, |_| true, 5.0);
        assert!(take(&market).is_empty(), "touched, but no MSS");
        market.shifts[1].0 = true; // before the touch
        market.shifts[3].1 = true; // the other way
        assert!(take(&market).is_empty());
        market.shifts[3].0 = true;
        let taken = take(&market);
        // Both days' calls enter on that bar: one trade, at its close.
        assert_eq!(taken.len(), 1);
        assert_eq!((taken[0].bar, taken[0].entry), (3, 99.5));
        assert!((taken[0].r - (5.5 - 0.0995) / 4.5).abs() < 1e-9);
    }

    fn taken(opened: i64, closed: i64, r: f64) -> Taken {
        Taken {
            market: 0,
            long: true,
            entry: 100.0,
            stop: 95.0,
            target: 105.0,
            bar: 0,
            opened,
            closed,
            r,
            entry_distance_pct: 1.0,
        }
    }

    #[test]
    fn the_account_keeps_to_its_limit_and_finds_the_deepest_fall() {
        let trades = [
            taken(0, 10, 1.0),
            taken(0, 20, -1.0),
            taken(5, 30, 9.0), // two are open
            taken(10, 40, -1.0),
            taken(50, 60, 2.0),
        ];
        let account = Account::new(&trades, 2);
        assert_eq!(account.trades, 4);
        assert!((account.total_r - 1.0).abs() < 1e-9);
        assert_eq!((account.drawdown_r, account.losses_in_a_row), (2.0, 2));
    }

    #[test]
    fn the_likely_range_counts_weeks_not_trades() {
        // One good week of 50 trades and one bad one: 100 trades, but only
        // two weeks to learn from.
        let trades: Vec<Taken> = (0..100)
            .map(|index| {
                let good = index < 50;
                taken(
                    if good { 0 } else { WEEK_MS },
                    0,
                    if good { 1.0 } else { -1.0 },
                )
            })
            .collect();
        let score = Score::new(&trades);
        assert_eq!(
            (score.trades, score.right_pct, score.average_r),
            (100, 50.0, 0.0)
        );
        assert_eq!((score.low, score.high), (-1.0, 1.0));
        assert_eq!(score, Score::new(&trades), "the same on every run");
    }

    #[test]
    fn options_are_checked() {
        let args = |list: &[&str]| list.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        assert_eq!(parse(&args(&["--days", "90"])).unwrap().days, 90);
        assert!(parse(&args(&["--days", "5"])).is_err());
        assert!(parse(&args(&["--candles"])).is_err());
        assert!(parse(&args(&["--nope"])).is_err());
    }
}
