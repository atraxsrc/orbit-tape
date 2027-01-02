//! MCP tools for the daily routine: the user's plan, a market snapshot of
//! the plan's universe, the Roman setups and the spot status built on it.

pub(crate) mod cycle;
pub(crate) mod journal;
mod math;
pub(crate) mod replay;
pub(crate) mod setups;
pub(crate) mod spot;
pub(crate) mod structure;

use super::{
    DEFAULT_RUN_BARS, OrbitTapeMcp, Precision, Series, coin, exchange_id, indicator_config, number,
    perp_exchange, round_decimals, to_text, utc, with_warnings,
};
use crate::headless::{self, PerpExchange};
use data::config::alert_store::REPORT_ALERT_HOURS;
use data::config::plan::Plan;
use exchange::Timeframe;
use indicator_engine::CompiledIndicator;
use rmcp::{handler::server::wrapper::Parameters, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

/// The Roman Setup indicator the routine runs.
pub(crate) const ROMAN: &str = "roman.roman-setup";
/// Setup values the routine cannot work without.
const ROMAN_VALUES: [&str; 3] = ["x_bias", "x_bullFlip", "x_bearFlip"];
/// Coins worked on at once (each fetches several timeframes; the candle
/// source caps requests per exchange).
const COINS_PARALLEL: usize = 4;
/// The longest track record: older calls are not graded.
pub(crate) const MAX_TRACK_DAYS: u32 = 120;
const RSI_LENGTH: usize = 14;
const ATR_LENGTH: usize = 14;
const SMA_LENGTH: usize = 200;
const DAILY_BARS: usize = 260;
const H4_BARS: usize = 300;
const WEEKLY_BARS: usize = 260;
const HOURS_PER_DAY: usize = 24;
const HOURS_PER_WEEK: usize = 168;
/// The pair `btc_cycle` reads, and its weekly bars (200 for the average,
/// the rest to settle the RSI).
const CYCLE_PAIR: &str = "BTC-USDT";
const CYCLE_WEEKLY_BARS: usize = 300;
/// market_structure timeframes: swing width (bars each side) and bars read.
const STRUCTURE_FRAMES: [(Timeframe, usize, usize); 4] = [
    (Timeframe::W1, 2, 200),
    (Timeframe::D1, 3, 300),
    (Timeframe::H4, 3, 300),
    (Timeframe::H1, 3, 300),
];

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SpotParams {
    /// The day to check, YYYY-MM-DD. Default: today (local time).
    pub date: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetupsParams {
    /// Coins, e.g. ["BTC", "ETH"]. Default: the plan's universe.
    pub coins: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CallInput {
    /// setup (a trade idea with entry and stop) or read (a view of the
    /// market with the levels that would confirm it).
    pub kind: String,
    /// The coin, e.g. "BTC".
    pub coin: String,
    /// perp (default) or spot.
    pub market: Option<String>,
    /// binance or okx, for perps. Default: the plan's exchange.
    pub exchange: Option<String>,
    /// long or short (setups); bullish, bearish or neutral (reads).
    pub direction: String,
    /// The setup's status, e.g. LIVE or WATCH.
    pub status: Option<String>,
    /// Price when the call was made. Default: the last closed 1h close.
    pub price: Option<f64>,
    pub entry: Option<f64>,
    pub stop: Option<f64>,
    pub t1: Option<f64>,
    pub t2: Option<f64>,
    /// Reads: the level whose break up confirms the bull case.
    pub bull_level: Option<f64>,
    /// Reads: the level whose break down confirms the bear case.
    pub bear_level: Option<f64>,
    /// Context labels to compare later, e.g. "with 1W trend",
    /// "against 1W trend", "extended", "divergence".
    pub tags: Option<Vec<String>>,
    /// One short line: why.
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RecordParams {
    pub calls: Vec<CallInput>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TrackParams {
    /// Calls recorded in the last this many days. Default 60, at most 120.
    pub days: Option<u32>,
    /// Only this coin.
    pub coin: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StructureParams {
    /// The coin, e.g. "BTC" or "SOL".
    pub coin: String,
    /// perp (USDT perpetual, default) or spot (OKX <COIN>-USDT).
    pub market: Option<String>,
    /// binance or okx, for perps. Default: the plan's exchange.
    pub exchange: Option<String>,
    /// Timeframes from 1h, 4h, 1d, 1w. Default: ["1w", "1d", "4h"].
    pub timeframes: Option<Vec<String>>,
}

/// Roman Setup's x_* values for one coin, see [`OrbitTapeMcp::roman_values`].
pub(crate) struct RomanRead {
    pub values: BTreeMap<String, Option<f64>>,
    /// When the newest closed bar ended an HTF candle: the time it closed
    /// (Unix ms), read on the next bar's opening tick.
    pub htf_close: Option<i64>,
}

const HOUR_MS: i64 = 3_600_000;

/// The start of the current UTC hour (Unix ms). A multi-coin run takes it
/// once and reads only bars closed by then, so every coin is on the same 1h
/// bar even when the run crosses an hour.
fn run_cutoff() -> i64 {
    let now = chrono::Utc::now().timestamp_millis();
    now - now.rem_euclid(HOUR_MS)
}

/// `series` without the bars that closed after `cutoff` (Unix ms).
fn closed_by(mut series: Series, timeframe: Timeframe, cutoff: i64) -> Series {
    let span = timeframe.to_milliseconds() as i64;
    series
        .klines
        .retain(|kline| kline.time.as_u64() as i64 + span <= cutoff);
    series
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SnapshotParams {
    /// Coins, e.g. ["BTC", "ETH"]. Default: the plan's universe.
    pub coins: Option<Vec<String>>,
    /// binance or okx. Default: the plan's exchange.
    pub exchange: Option<String>,
}

/// The recorded calls with their grades.
#[derive(Debug, Clone, Default)]
pub(crate) struct TrackRecord {
    /// Newest first.
    pub calls: Vec<GradedCall>,
    /// Coins that could not be graded, or not fully: name and reason.
    pub errors: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub(crate) struct GradedCall {
    /// Filled as soon as price touches the entry, no costs.
    pub touch: journal::Graded,
    /// Entered only with a 1h MSS, costs off (see
    /// [`journal::grade_confirmed`]). None for reads, and when the
    /// indicator could not run.
    pub confirmed: Option<journal::Graded>,
}

impl TrackRecord {
    pub fn touch_summary(&self) -> journal::Summary {
        journal::summary(self.calls.iter().map(|call| &call.touch))
    }

    /// Setups only: reads are graded one way.
    pub fn confirmed_summary(&self) -> journal::Summary {
        journal::summary(self.calls.iter().filter_map(|call| call.confirmed.as_ref()))
    }
}

/// The Roman 1h MSS signals of one bar.
#[derive(Debug, Clone, Copy, Default)]
struct StructureShift {
    up: bool,
    down: bool,
    counter_up: bool,
    counter_down: bool,
}

impl StructureShift {
    /// Whether this bar's MSS goes the setup's way. Counter-trend signals
    /// only count for a counter-trend setup.
    fn confirms(self, call: &journal::Call) -> bool {
        let counter = call.status.as_deref() == Some("COUNTER-TREND");
        if call.direction == "long" {
            self.up || (counter && self.counter_up)
        } else {
            self.down || (counter && self.counter_down)
        }
    }
}

/// Every bar's 1h MSS signals, with the plan's inputs for the coin.
fn structure_shifts(
    roman: &CompiledIndicator,
    coin: &str,
    plan: Option<&Plan>,
    series: &Series,
) -> Result<Vec<StructureShift>, String> {
    let inputs: Vec<(String, String)> = plan
        .map(|plan| plan.roman.inputs_for(coin).into_iter().collect())
        .unwrap_or_default();
    let config = indicator_config(roman, &inputs)?;
    let mut shifts = Vec::with_capacity(series.klines.len());
    headless::run_closed(
        roman,
        &config,
        series.ticker_info,
        &series.klines,
        |_, output| {
            let fired = |id: &str| {
                output.plots.iter().any(|plot| {
                    plot.id == id && matches!(plot.value, indicator_engine::Value::Bool(true))
                })
            };
            shifts.push(StructureShift {
                up: fired("ltf_mss_up"),
                down: fired("ltf_mss_down"),
                counter_up: fired("ltf_ct_mss_up"),
                counter_down: fired("ltf_ct_mss_down"),
            });
        },
    )?;
    Ok(shifts)
}

fn structure_bars(series: &Series) -> Vec<structure::Bar> {
    series
        .klines
        .iter()
        .map(|kline| structure::Bar {
            time: kline.time.as_u64() as i64,
            open: kline.open.to_f64(),
            high: kline.high.to_f64(),
            low: kline.low.to_f64(),
            close: kline.close.to_f64(),
            volume: kline.volume.total().to_f64(),
        })
        .collect()
}

fn journal_bars(series: &Series) -> Vec<journal::Bar> {
    series
        .klines
        .iter()
        .map(|kline| journal::Bar {
            time: kline.time.as_u64() as i64,
            high: kline.high.to_f64(),
            low: kline.low.to_f64(),
            close: kline.close.to_f64(),
        })
        .collect()
}

impl OrbitTapeMcp {
    pub(crate) fn plan(&self) -> Result<Plan, String> {
        Plan::load_from(&self.paths.plan)
    }

    /// The coins and exchange to work on: the parameters, else the plan.
    pub(crate) fn universe(
        &self,
        coins: Option<Vec<String>>,
        exchange: Option<&str>,
        plan: Option<&Plan>,
    ) -> Result<(PerpExchange, Vec<String>), String> {
        let exchange = match (exchange, plan) {
            (Some(text), _) => perp_exchange(text)?,
            (None, Some(plan)) => perp_exchange(&plan.universe.exchange)?,
            (None, None) => PerpExchange::Okx,
        };
        let coins = match (coins, plan) {
            (Some(coins), _) => coins,
            (None, Some(plan)) => plan.universe.coins.clone(),
            (None, None) => return Err("no coins given and no plan to take them from".to_owned()),
        };
        let mut unique: Vec<String> = Vec::new();
        for symbol in coins {
            let coin = coin(&symbol);
            if !coin.is_empty() && !unique.contains(&coin) {
                unique.push(coin);
            }
        }
        if unique.is_empty() {
            return Err("no coins to look at".to_owned());
        }
        Ok((exchange, unique))
    }

    /// The last `bars` closed 1h candles of a coin.
    async fn hourly(
        &self,
        coin: &str,
        spot: bool,
        exchange: PerpExchange,
        bars: usize,
    ) -> Result<Series, String> {
        if spot {
            self.candles
                .spot_candles(format!("{coin}-USDT"), Timeframe::H1, bars)
                .await
        } else {
            self.candles
                .closed_candles(exchange, coin.to_owned(), Timeframe::H1, bars)
                .await
        }
    }

    /// The recorded calls of the last `days` days (one coin's, or all),
    /// graded against the 1h candles since, newest first.
    pub(crate) async fn graded_calls(
        &self,
        days: u32,
        coin: Option<&str>,
    ) -> Result<TrackRecord, String> {
        use iced::futures::StreamExt;
        let now = chrono::Utc::now().timestamp_millis();
        let since = now - i64::from(days) * 24 * HOUR_MS;
        let mut groups: BTreeMap<(String, String, String), Vec<journal::Call>> = BTreeMap::new();
        for call in journal::read(&self.paths.journal)? {
            if call.recorded_ms >= since && coin.is_none_or(|coin| call.coin == coin) {
                groups
                    .entry((
                        call.market.clone(),
                        call.exchange.clone(),
                        call.coin.clone(),
                    ))
                    .or_default()
                    .push(call);
            }
        }
        let mut record = TrackRecord::default();
        if groups.is_empty() {
            return Ok(record);
        }
        // Without the indicator the touch grade still works.
        let (roman, plan) = (self.roman(), self.plan().ok());
        let (roman, plan) = (&roman, plan.as_ref());
        let graded: Vec<_> = iced::futures::stream::iter(groups)
            .map(|((market, exchange, coin), calls)| async move {
                let result = self
                    .grade_coin(&market, &exchange, &coin, &calls, roman, plan, now)
                    .await;
                (coin, result)
            })
            .buffered(COINS_PARALLEL)
            .collect()
            .await;
        for (coin, result) in graded {
            match result {
                Ok((calls, error)) => {
                    record.calls.extend(calls);
                    record.errors.extend(error.map(|error| (coin, error)));
                }
                Err(error) => record.errors.push((coin, error)),
            }
        }
        record
            .calls
            .sort_by_key(|call| std::cmp::Reverse(call.touch.recorded_ms));
        Ok(record)
    }

    /// Grades one coin's calls both ways. The second value says why the
    /// confirmed grade is missing, if it is.
    #[allow(clippy::too_many_arguments)]
    async fn grade_coin(
        &self,
        market: &str,
        exchange: &str,
        coin: &str,
        calls: &[journal::Call],
        roman: &Result<(String, CompiledIndicator), String>,
        plan: Option<&Plan>,
        now: i64,
    ) -> Result<(Vec<GradedCall>, Option<String>), String> {
        let oldest = calls.iter().map(|call| call.recorded_ms).min();
        let hours = ((now - oldest.unwrap_or(now)) / HOUR_MS).max(0) as usize + 2;
        let setups = calls.iter().any(|call| call.kind == journal::Kind::Setup);
        // The indicator needs history before the first call.
        let warm_up = if setups { DEFAULT_RUN_BARS } else { 0 };
        let series = self
            .hourly(
                coin,
                market == "spot",
                perp_exchange(exchange)?,
                hours + warm_up,
            )
            .await?;
        let (breaks, error) = match (setups, roman) {
            (false, _) => (None, None),
            (true, Ok((_, roman))) => match structure_shifts(roman, coin, plan, &series) {
                Ok(breaks) => (Some(breaks), None),
                Err(error) => (None, Some(error)),
            },
            (true, Err(error)) => (None, Some(error.clone())),
        };
        let bars = journal_bars(&series);
        let graded = calls
            .iter()
            .map(|call| {
                let first = bars.partition_point(|bar| bar.time < call.recorded_ms);
                let after = &bars[first..];
                let confirmed = breaks.as_ref().and_then(|breaks| {
                    let confirms: Vec<bool> = breaks[first..]
                        .iter()
                        .map(|shift| shift.confirms(call))
                        .collect();
                    journal::grade_confirmed(call, after, &confirms)
                });
                GradedCall {
                    touch: journal::grade(call, after),
                    confirmed,
                }
            })
            .collect();
        Ok((graded, error))
    }

    /// The installed Roman Setup, refused when it predates the x_* setup
    /// values the routine reads (an old copy in the user's folder would
    /// otherwise give every coin a zero bias).
    pub(crate) fn roman(&self) -> Result<(String, CompiledIndicator), String> {
        let (path, roman) = self.indicator(Some(ROMAN))?;
        let missing: Vec<&str> = ROMAN_VALUES
            .iter()
            .copied()
            .filter(|id| !roman.descriptor.plots.iter().any(|plot| plot.id == *id))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "{path} is older than this Orbit Tape: it has no {} plot(s), so every coin \
                 would read as no bias. Copy the current script over it, e.g. `cp \
                 /usr/share/doc/orbit-tape/indicators/roman/roman-setup.ind \
                 ~/.local/share/orbit-tape/indicators/roman/roman-setup.ind`",
                missing.join(", ")
            ));
        }
        Ok((path, roman))
    }

    /// Roman Setup on a coin's closed 1h candles with the plan's inputs for
    /// it: every x_* setup value of the newest closed bar by title.
    ///
    /// When that bar ends a candle of the indicator's HTF timeframe (the 23:00
    /// and 11:00 bars for 12H), the indicator only takes the new HTF candle in
    /// on the next bar. The values then come from that bar's opening tick
    /// (see [`headless::run_closed_then_open_tick`]), the way TradingView shows
    /// them at 00:00 / 12:00, with the `*Ago` bar counts moved back one so they
    /// still count from the newest closed bar.
    pub(crate) fn roman_values(
        &self,
        indicator: &CompiledIndicator,
        coin: &str,
        plan: Option<&Plan>,
        series: &Series,
    ) -> Result<RomanRead, String> {
        let inputs: Vec<(String, String)> = plan
            .map(|plan| plan.roman.inputs_for(coin).into_iter().collect())
            .unwrap_or_default();
        let config = indicator_config(indicator, &inputs)?;
        let last_bar = series.klines.last().ok_or("no candles")?;
        // Roman Setup runs on 1h bars here.
        let next_open = last_bar.time.as_u64() as i64 + Timeframe::H1.to_milliseconds() as i64;
        let htf_close =
            headless::htf_candle_closes_at(indicator, &config, next_open).then_some(next_open);
        let output = match htf_close {
            Some(next_open) => headless::run_closed_then_open_tick(
                indicator,
                &config,
                series.ticker_info,
                &series.klines,
                next_open,
                |_, _| {},
            )?,
            None => {
                let mut last = None;
                headless::run_closed(
                    indicator,
                    &config,
                    series.ticker_info,
                    &series.klines,
                    |_, output| last = Some(output.clone()),
                )?;
                last.ok_or("no candles")?
            }
        };
        let values = output
            .plots
            .iter()
            .filter(|plot| plot.id.starts_with("x_"))
            .map(|plot| {
                let value = number(&plot.value);
                let value = match htf_close {
                    Some(_) if plot.id.ends_with("Ago") => value.map(|ago| (ago - 1.0).max(0.0)),
                    _ => value,
                };
                (plot.id.clone(), value)
            })
            .collect();
        Ok(RomanRead { values, htf_close })
    }

    async fn coin_snapshot(
        &self,
        exchange: PerpExchange,
        coin: String,
        roman: &CompiledIndicator,
        plan: Option<&Plan>,
        cutoff: i64,
    ) -> Result<Json, String> {
        let candles = &self.candles;
        let (hours, days, h4, weeks) = iced::futures::join!(
            candles.closed_candles(exchange, coin.clone(), Timeframe::H1, DEFAULT_RUN_BARS),
            candles.closed_candles(exchange, coin.clone(), Timeframe::D1, DAILY_BARS),
            candles.closed_candles(exchange, coin.clone(), Timeframe::H4, H4_BARS),
            candles.closed_candles(exchange, coin.clone(), Timeframe::W1, WEEKLY_BARS),
        );
        let hours = closed_by(hours?, Timeframe::H1, cutoff);
        let days = closed_by(days?, Timeframe::D1, cutoff);
        let h4 = h4.map(|series| closed_by(series, Timeframe::H4, cutoff));
        let weeks = weeks.map(|series| closed_by(series, Timeframe::W1, cutoff));
        let roman = self.roman_values(roman, &coin, plan, &hours)?;
        let snapshot = Snapshot::new(&hours, &days, h4.ok().as_ref(), weeks.ok().as_ref());
        let mut out = snapshot.to_json(&coin, &hours, roman.values);
        if let Some(time) = roman.htf_close {
            out["htf_close_on_open_tick_utc"] = json!(utc(time));
        }
        Ok(out)
    }
}

impl OrbitTapeMcp {
    async fn coin_setup(
        &self,
        exchange: PerpExchange,
        coin: String,
        roman: &CompiledIndicator,
        plan: &Plan,
        cutoff: i64,
    ) -> Result<CoinSetup, String> {
        let candles = &self.candles;
        let (hours, days) = iced::futures::join!(
            candles.closed_candles(exchange, coin.clone(), Timeframe::H1, DEFAULT_RUN_BARS),
            candles.closed_candles(exchange, coin.clone(), Timeframe::D1, DAILY_BARS),
        );
        let hours = closed_by(hours?, Timeframe::H1, cutoff);
        let days = closed_by(days?, Timeframe::D1, cutoff);
        let roman = self.roman_values(roman, &coin, Some(plan), &hours)?;
        let values = roman.values;
        let snapshot = Snapshot::new(&hours, &days, None, None);
        let input = setups::CoinInput {
            close: snapshot.close,
            atr: snapshot.atr_1d,
            high_24h: snapshot.high_24h,
            low_24h: snapshot.low_24h,
            high_1m: snapshot.high_1m,
            low_1m: snapshot.low_1m,
            values,
        };
        let rules = setups::Rules {
            max_stop_pct: plan.prop.max_stop_pct,
            leverage: plan.prop.leverage_of(&coin),
            risk_pct: plan.prop.risk_pct,
            counter_trend_risk_pct: plan.prop.counter_trend_risk_pct,
        };
        let setup = input.setup(&rules);
        let precision = Precision::of(&hours.ticker_info);
        let mut out = serde_json::to_value(&setup).map_err(|error| error.to_string())?;
        rounded(&mut out, precision);
        out["alerts"] = json!(ready_alerts(&coin, &setup, precision));
        if setup.bias == "none" {
            out["skipped"] = json!(format!(
                "no HTF bias yet (Roman Setup ran on {} closed 1h bars)",
                hours.klines.len()
            ));
        }
        out["base"] = json!(coin);
        out["symbol"] = json!(hours.instrument);
        out["close"] = json!(Precision::of(&hours.ticker_info).price(snapshot.close));
        out["as_of_bar_utc"] = json!(hours.klines.last().map(|k| utc(k.time.as_u64() as i64)));
        if let Some(time) = roman.htf_close {
            out["htf_close_on_open_tick_utc"] = json!(utc(time));
        }
        out["atr_1d"] = json!(
            snapshot
                .atr_1d
                .map(|atr| Precision::of(&hours.ticker_info).price(atr))
        );
        Ok((out, setup))
    }
}

/// One coin's roman_setups row and the setup it was made from.
type CoinSetup = (Json, setups::Setup);

/// A price as the report shows it: to the tick, no trailing zeros.
fn shown(precision: Precision, price: f64) -> String {
    format!("{}", precision.price(price))
}

/// The alerts the routine may create for a coin, ready to pass to
/// create_alert as they are: a WATCH level (entry, stop, targets and the
/// MSS rule in the message) and a FLIP-WATCH bias-flip level.
fn ready_alerts(coin: &str, setup: &setups::Setup, precision: Precision) -> Vec<Json> {
    let mut alerts = Vec::new();
    if setup.statuses.contains(&setups::Status::Watch)
        && let (Some(level), Some(trade)) = (&setup.primary, &setup.trade)
    {
        let (condition, side) = match trade.direction {
            setups::Direction::Short => ("crosses_above", "short"),
            setups::Direction::Long => ("crosses_below", "long"),
        };
        let zone = if level.near == level.far {
            shown(precision, level.near)
        } else {
            format!(
                "{}-{}",
                shown(precision, level.near.min(level.far)),
                shown(precision, level.near.max(level.far))
            )
        };
        let target = |name: &str, price: Option<f64>, r: Option<f64>| match (price, r) {
            (Some(price), Some(r)) => format!(", {name} {} ({r:.1}R)", shown(precision, price)),
            (Some(price), None) => format!(", {name} {}", shown(precision, price)),
            _ => String::new(),
        };
        // Inside the zone the entry is the close, and an alert there fires on
        // the next tick the wrong way. Watch the near edge instead: it fires
        // when price leaves the zone and comes back.
        let inside = level.distance_pct == 0.0 && level.kind != setups::LevelKind::BrokenLevel;
        let (price, note) = if inside {
            (
                level.near,
                format!(
                    " Price was inside the zone; this fires when it leaves and comes back to {}.",
                    shown(precision, level.near)
                ),
            )
        } else {
            (trade.entry, String::new())
        };
        alerts.push(json!({
            "kind": "watch",
            "symbol": coin,
            "side": side,
            "stop": precision.price(trade.stop),
            "frequency": "once",
            "expires_hours": REPORT_ALERT_HOURS,
            "condition": condition,
            "price": precision.price(price),
            "message": format!(
                "{coin} {side} WATCH at the {} {zone} ({}). Entry {}, stop {}{}{}. Only enter after a 1H MSS.{note}",
                level.name,
                level.role,
                shown(precision, trade.entry),
                shown(precision, trade.stop),
                target("T1", trade.t1, trade.t1_r),
                target("T2", trade.t2, trade.t2_r),
            ),
        }));
    }
    // A flip level price already closed through cannot be crossed that way
    // again until price comes back, so a cross alert there would stay silent
    // through the 12H close that decides the flip.
    if setup.statuses.contains(&setups::Status::FlipWatch)
        && let Some(flip) = setup.flip.as_ref().filter(|flip| !flip.past)
    {
        let (condition, beyond) = match flip.to {
            "bullish" => ("crosses_above", "above"),
            _ => ("crosses_below", "below"),
        };
        alerts.push(json!({
            "kind": "flip",
            "symbol": coin,
            "side": flip.to,
            "frequency": "once",
            "expires_hours": REPORT_ALERT_HOURS,
            "condition": condition,
            "price": precision.price(flip.level),
            "message": format!(
                "{coin}: a 12H close {beyond} {} flips the bias to {} - wait for the 12H close, then the pullback.",
                shown(precision, flip.level),
                flip.to
            ),
        }));
    }
    alerts
}

/// Rounds a setup for reading: prices to the tick, percentages and R
/// multiples to 2 decimals, sizes to whole units.
fn rounded(value: &mut Json, precision: Precision) {
    match value {
        Json::Object(map) => {
            for (key, value) in map.iter_mut() {
                if let Some(number) = value.as_f64() {
                    let decimals = match key.as_str() {
                        "near" | "far" | "entry" | "stop" | "t1" | "t2" | "level" => None,
                        key if key.ends_with("_pct") || key.ends_with("_r") => Some(2),
                        "notional_per_10" | "margin_per_10" => Some(0),
                        _ => continue,
                    };
                    *value = json!(match decimals {
                        None => precision.price(number),
                        Some(decimals) => round_decimals(number, decimals),
                    });
                } else {
                    rounded(value, precision);
                }
            }
        }
        Json::Array(items) => items.iter_mut().for_each(|item| rounded(item, precision)),
        _ => {}
    }
}

/// Rounds the structure output: prices to the tick, ratios to 2 decimals,
/// times (Unix ms) to UTC text.
fn structure_rounded(value: &mut Json, precision: Precision) {
    match value {
        Json::Object(map) => {
            for (key, value) in map.iter_mut() {
                let key = key.as_str();
                if matches!(key, "time" | "from_time" | "to_time" | "last_time") {
                    if let Some(time) = value.as_i64() {
                        *value = json!(utc(time));
                    }
                    continue;
                }
                let price = matches!(
                    key,
                    "price"
                        | "level"
                        | "high"
                        | "low"
                        | "close"
                        | "atr"
                        | "period_high"
                        | "period_low"
                );
                let round = |value: &mut Json| {
                    if let Some(number) = value.as_f64().filter(|_| value.is_f64()) {
                        *value = json!(if price {
                            precision.price(number)
                        } else {
                            round_decimals(number, 2)
                        });
                    }
                };
                match value {
                    Json::Array(items) if items.iter().all(Json::is_number) => {
                        items.iter_mut().for_each(round);
                    }
                    Json::Number(_) => round(value),
                    _ => structure_rounded(value, precision),
                }
            }
        }
        Json::Array(items) => items
            .iter_mut()
            .for_each(|item| structure_rounded(item, precision)),
        _ => {}
    }
}

/// Rounds the track record: R and % to 2 decimals, times to UTC text.
fn journal_rounded(value: &mut Json) {
    match value {
        Json::Object(map) => {
            for (key, value) in map.iter_mut() {
                if key.ends_with("_ms") {
                    if let Some(time) = value.as_i64() {
                        *value = json!(utc(time));
                    }
                } else if let Some(number) = value.as_f64().filter(|_| value.is_f64()) {
                    *value = json!(round_decimals(number, 2));
                } else {
                    journal_rounded(value);
                }
            }
        }
        Json::Array(items) => items.iter_mut().for_each(journal_rounded),
        _ => {}
    }
}

/// Rounds the cycle output: percentages and RSI to 1 decimal, prices to
/// 2 (BTC only, so no tick size needed).
fn cycle_rounded(value: &mut Json) {
    match value {
        Json::Object(map) => {
            for (key, value) in map.iter_mut() {
                let decimals = if key.ends_with("_pct") || key.contains("rsi") {
                    1
                } else {
                    2
                };
                let round = |value: &mut Json| {
                    if let Some(number) = value.as_f64().filter(|_| value.is_f64()) {
                        *value = json!(round_decimals(number, decimals));
                    }
                };
                match value {
                    Json::Array(items) if items.iter().all(Json::is_number) => {
                        items.iter_mut().for_each(round);
                    }
                    Json::Number(_) => round(value),
                    _ => cycle_rounded(value),
                }
            }
        }
        Json::Array(items) => items.iter_mut().for_each(cycle_rounded),
        _ => {}
    }
}

/// Rounds the spot status: prices to the tick, percentages and RSI to 2
/// decimals.
fn spot_rounded(value: &mut Json, precision: Precision) {
    match value {
        Json::Object(map) => {
            for (key, value) in map.iter_mut() {
                if let Some(number) = value.as_f64() {
                    let rounded = match key.as_str() {
                        "close" | "low_24h" | "price" | "reference_price" | "sma200_1w" => {
                            precision.price(number)
                        }
                        key if key.ends_with("_pct") || key.starts_with("rsi_") => {
                            round_decimals(number, 2)
                        }
                        _ => continue,
                    };
                    *value = json!(rounded);
                } else {
                    spot_rounded(value, precision);
                }
            }
        }
        Json::Array(items) => items
            .iter_mut()
            .for_each(|item| spot_rounded(item, precision)),
        _ => {}
    }
}

/// One coin's numbers, from its closed candles.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Snapshot {
    pub close: f64,
    pub day_pct: Option<f64>,
    pub week_pct: Option<f64>,
    pub high_24h: Option<f64>,
    pub low_24h: Option<f64>,
    pub rsi_1d: Option<f64>,
    pub rsi_4h: Option<f64>,
    pub rsi_1w: Option<f64>,
    pub atr_1d: Option<f64>,
    pub high_1m: Option<f64>,
    pub low_1m: Option<f64>,
    pub low_3m: Option<f64>,
    pub sma200_1d: Option<f64>,
    pub sma200_1w: Option<f64>,
    /// Values missing for lack of history, and why.
    pub notes: Vec<String>,
}

fn closes(series: &Series) -> Vec<f64> {
    series.klines.iter().map(|k| k.close.to_f64()).collect()
}

impl Snapshot {
    /// `hours` and `days` are needed; 4h and weekly values are left empty
    /// when those could not be fetched.
    pub fn new(hours: &Series, days: &Series, h4: Option<&Series>, weeks: Option<&Series>) -> Self {
        let mut notes = Vec::new();
        let hour_closes = closes(hours);
        let close = hour_closes.last().copied().unwrap_or_default();
        let ago = |bars: usize| {
            hour_closes
                .len()
                .checked_sub(bars + 1)
                .map(|index| hour_closes[index])
        };
        let last_day: Vec<_> = hours.klines.iter().rev().take(HOURS_PER_DAY).collect();
        let full_day = last_day.len() == HOURS_PER_DAY;
        // Highs and lows of the last `count` closed days plus the hours since
        // the newest of them closed.
        let day_ms = Timeframe::D1.to_milliseconds();
        let since_last_day = |count: usize| -> Option<(f64, f64)> {
            if days.klines.len() < count {
                return None;
            }
            let recent = &days.klines[days.klines.len() - count..];
            let after = recent.last().map(|k| k.time.as_u64() + day_ms)?;
            let bars = recent
                .iter()
                .map(|k| (k.high.to_f64(), k.low.to_f64()))
                .chain(
                    hours
                        .klines
                        .iter()
                        .filter(|k| k.time.as_u64() >= after)
                        .map(|k| (k.high.to_f64(), k.low.to_f64())),
                );
            Some(bars.fold((f64::MIN, f64::MAX), |(high, low), (h, l)| {
                (high.max(h), low.min(l))
            }))
        };
        let month = since_last_day(30);
        let quarter = since_last_day(90);
        let day_closes = closes(days);
        let day_bars: Vec<(f64, f64, f64)> = days
            .klines
            .iter()
            .map(|k| (k.high.to_f64(), k.low.to_f64(), k.close.to_f64()))
            .collect();
        let rsi_4h = h4.and_then(|series| math::rsi(&closes(series), RSI_LENGTH));
        let week_closes = weeks.map(closes).unwrap_or_default();
        let sma200_1w = math::sma(&week_closes, SMA_LENGTH);
        let sma200_1d = math::sma(&day_closes, SMA_LENGTH);
        if sma200_1d.is_none() {
            notes.push(format!("sma200_1d: only {} daily bars", day_closes.len()));
        }
        if sma200_1w.is_none() {
            notes.push(match weeks {
                Some(_) => format!("sma200_1w: only {} weekly bars", week_closes.len()),
                None => "sma200_1w, rsi_1w: weekly candles could not be fetched".to_owned(),
            });
        }
        if h4.is_none() {
            notes.push("rsi_4h: 4h candles could not be fetched".to_owned());
        }
        if month.is_none() {
            notes.push(format!(
                "high_1m, low_1m: only {} daily bars",
                days.klines.len()
            ));
        }
        Self {
            close,
            day_pct: ago(HOURS_PER_DAY).and_then(|from| math::pct(from, close)),
            week_pct: ago(HOURS_PER_WEEK).and_then(|from| math::pct(from, close)),
            high_24h: full_day.then(|| {
                last_day
                    .iter()
                    .map(|k| k.high.to_f64())
                    .fold(f64::MIN, f64::max)
            }),
            low_24h: full_day.then(|| {
                last_day
                    .iter()
                    .map(|k| k.low.to_f64())
                    .fold(f64::MAX, f64::min)
            }),
            rsi_1d: math::rsi(&day_closes, RSI_LENGTH),
            rsi_4h,
            rsi_1w: math::rsi(&week_closes, RSI_LENGTH),
            atr_1d: math::atr(&day_bars, ATR_LENGTH),
            high_1m: month.map(|(high, _)| high),
            low_1m: month.map(|(_, low)| low),
            low_3m: quarter.map(|(_, low)| low),
            sma200_1d,
            sma200_1w,
            notes,
        }
    }

    fn to_json(&self, coin: &str, hours: &Series, roman: BTreeMap<String, Option<f64>>) -> Json {
        let precision = Precision::of(&hours.ticker_info);
        let price = |value: Option<f64>| value.map(|value| precision.price(value));
        let two = |value: Option<f64>| value.map(|value| round_decimals(value, 2));
        let vs = |level: Option<f64>| {
            level
                .and_then(|level| math::pct(level, self.close))
                .map(|value| round_decimals(value, 2))
        };
        let bias = match roman.get("x_bias").copied().flatten() {
            Some(value) if value > 0.0 => "bullish",
            Some(value) if value < 0.0 => "bearish",
            _ => "none",
        };
        json!({
            "base": coin,
            "symbol": hours.instrument,
            "last_closed_hour_utc": hours.klines.last().map(|k| utc(k.time.as_u64() as i64)),
            "close": precision.price(self.close),
            "day_pct": two(self.day_pct),
            "week_pct": two(self.week_pct),
            "high_24h": price(self.high_24h),
            "low_24h": price(self.low_24h),
            "rsi_1d": two(self.rsi_1d),
            "rsi_4h": two(self.rsi_4h),
            "rsi_1w": two(self.rsi_1w),
            "atr_1d": price(self.atr_1d),
            "high_1m": price(self.high_1m),
            "low_1m": price(self.low_1m),
            "low_3m": price(self.low_3m),
            "sma200_1d": price(self.sma200_1d),
            "vs_sma200_1d_pct": vs(self.sma200_1d),
            "sma200_1w": price(self.sma200_1w),
            "vs_sma200_1w_pct": vs(self.sma200_1w),
            "roman_12h_bias": bias,
            "notes": self.notes,
        })
    }
}

#[tool_router(router = routine_tool_router, vis = "pub(crate)")]
impl OrbitTapeMcp {
    #[tool(
        description = "The user's trading plan (plan.toml): prop-firm rules (risk %, counter-trend risk %, max correlated positions, max stop %, leverage by coin), the coin universe and exchange, Roman Setup input overrides, the spot accumulation plan (holdings, goal, budget, reference price, heads-up and buy levels with amounts and which were used, monthly-buy dates and skipped dates) and report settings. Read it before market_snapshot, roman_setups or spot_status."
    )]
    pub async fn get_plan(&self) -> Result<String, String> {
        let plan = self.plan()?;
        to_text(&json!({
            "path": self.paths.plan.display().to_string(),
            "plan": plan,
        }))
    }

    #[tool(
        description = "Roman Setup (H12 bias, H1 execution) on every coin of the plan's universe (or the coins given) with the plan's inputs, and the routine's rules applied: the primary bias-aligned level (nearest resistance zone or broken level for a bearish bias, support for a bullish one, on the trade's side of price) and its distance %, entry (its near edge, or the broken level or 50% fib if nearer; the close when price is inside), stop beyond the area + 0.3 daily ATR, T1 (24h low/high) and T2 (1M low/high) with R multiples, notional and margin per $10 risked at the plan's max leverage. Each level has a name and role (e.g. bear-slot breaker (broken bear OB), support: a long from a bear slot is a broken bear order block). Statuses: LIVE (a tap on the bias side in the last 24 1h bars and a bias-aligned 1h MSS after it; the live list is ranked: closest to the entry, then best R to T2, then higher max leverage), RAN (triggered like LIVE but price is at or past T1 or further past the entry than the stop distance: not a trade now; ran says why), WATCH (within 5% of the primary level), FLIP-WATCH (within 3% of the 12H bias-flip level; past is true when the last 1h close is already beyond it and only the 12H close decides), COUNTER-TREND (armed after an HTF SFP against the bias: entry after the next 1h MSS, stop beyond the SFP wick + 0.2 ATR, counter-trend risk). Setups whose stop is over the plan's max stop % are skipped with the reason; so are counter-trend setups (counter_trend_skipped says why). Each coin's alerts list holds ready create_alert arguments (symbol, condition, price, message) for its WATCH level (at the zone's near edge while price is inside the zone) and its FLIP-WATCH flip level unless price is already past it. In the hour after a 12H close (newest closed 1h bar 23:00 or 11:00 UTC) the bias, flip levels and zones already include that 12H candle, read on the next bar's opening tick like TradingView at 00:00 / 12:00; htf_close_on_open_tick_utc says so. Every coin is read on the same 1h bar: as_of_bar_utc, the last one closed when the run started. Script output, not advice."
    )]
    pub async fn roman_setups(
        &self,
        Parameters(params): Parameters<SetupsParams>,
    ) -> Result<String, String> {
        use iced::futures::StreamExt;
        let plan = self.plan()?;
        let (exchange, coins) = self.universe(params.coins, None, Some(&plan))?;
        let (roman_path, roman) = self.roman()?;
        let cutoff = run_cutoff();
        let results: Vec<(String, Result<CoinSetup, String>)> = iced::futures::stream::iter(coins)
            .map(|coin| {
                let (roman, plan) = (&roman, &plan);
                async move {
                    let result = self
                        .coin_setup(exchange, coin.clone(), roman, plan, cutoff)
                        .await;
                    (coin, result)
                }
            })
            .buffered(COINS_PARALLEL)
            .collect()
            .await;
        let mut live: Vec<(String, setups::Trade)> = results
            .iter()
            .filter_map(|(coin, result)| {
                let (_, setup) = result.as_ref().ok()?;
                setup
                    .statuses
                    .contains(&setups::Status::Live)
                    .then(|| setup.trade.clone().map(|trade| (coin.clone(), trade)))
                    .flatten()
            })
            .collect();
        setups::rank_live(&mut live);
        let rows: Vec<Json> = results
            .into_iter()
            .map(|(coin, result)| match result {
                Ok((row, _)) => row,
                Err(error) => json!({ "base": coin, "error": error }),
            })
            .collect();
        let group = |status: &str| -> Vec<Json> {
            rows.iter()
                .filter(|row| {
                    row["statuses"]
                        .as_array()
                        .is_some_and(|list| list.iter().any(|s| s == status))
                })
                .map(|row| row["base"].clone())
                .collect()
        };
        let warnings = self.indicator_warnings(ROMAN);
        to_text(&with_warnings(
            json!({
                "exchange": exchange_id(exchange),
                "indicator": roman_path,
                "as_of_bar_utc": utc(cutoff - HOUR_MS),
                "live": live.iter().map(|(coin, _)| coin).collect::<Vec<_>>(),
                "ran": group("RAN"),
                "watch": group("WATCH"),
                "flip_watch": group("FLIP-WATCH"),
                "counter_trend": group("COUNTER-TREND"),
                "failed": rows.iter().filter(|row| row.get("error").is_some()).count(),
                "rules": {
                    "risk_pct": plan.prop.risk_pct,
                    "counter_trend_risk_pct": plan.prop.counter_trend_risk_pct,
                    "max_correlated": plan.prop.max_correlated,
                    "max_stop_pct": plan.prop.max_stop_pct,
                    "live_tap_bars": setups::LIVE_BARS,
                    "watch_pct": setups::WATCH_PCT,
                    "flip_watch_pct": setups::FLIP_PCT,
                },
                "coins": rows,
            }),
            warnings,
        ))
    }

    #[tool(
        description = "The plan's spot accumulation status on OKX spot (e.g. BTC-USDT), from closed candles: price, vs the plan's reference price (%), the next heads-up or unused buy level below price and its distance, RSI(14) 1D and 1W, vs SMA200 1W (%), monthly buys done (skipped dates do not count) and the next date, lump-sum parts with which are used and the amount left, and after the last monthly date the first-Monday buys that spread the unused parts. low_24h is the lowest low of the last 24 closed 1h bars. spot_zone is true on a monthly-buy day, when price is within the plan's zone % of (or below) an unused buy level, or when the last 24 h went through an unused buy level that price is back above (that part's crossed_24h); zone_reasons says why and what the plan says to do. Plan output, not advice."
    )]
    pub async fn spot_status(
        &self,
        Parameters(params): Parameters<SpotParams>,
    ) -> Result<String, String> {
        let plan = self.plan()?;
        let spot_plan = plan.spot.as_ref().ok_or("the plan has no [spot] section")?;
        let today = match params.date.as_deref() {
            Some(text) => chrono::NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d")
                .map_err(|_| format!("'{text}' is not a date like 2027-01-04"))?,
            None => chrono::Local::now().date_naive(),
        };
        let pair = spot_plan.symbol.clone();
        let candles = &self.candles;
        let (hours, days, weeks) = iced::futures::join!(
            candles.spot_candles(pair.clone(), Timeframe::H1, 24),
            candles.spot_candles(pair.clone(), Timeframe::D1, DAILY_BARS),
            candles.spot_candles(pair.clone(), Timeframe::W1, WEEKLY_BARS),
        );
        let hours = hours?;
        let close = hours
            .klines
            .last()
            .map(|kline| kline.close.to_f64())
            .ok_or("no candles")?;
        // The last 24 h: a dip through a buy level that price has already
        // left is still a SPOT ZONE.
        let low_24h = hours
            .klines
            .iter()
            .rev()
            .take(24)
            .map(|kline| kline.low.to_f64())
            .reduce(f64::min);
        let day_closes = days.as_ref().map(closes).unwrap_or_default();
        let week_closes = weeks.as_ref().map(closes).unwrap_or_default();
        let mut notes = Vec::new();
        if let Err(error) = &days {
            notes.push(format!("rsi_1d: {error}"));
        }
        match &weeks {
            Err(error) => notes.push(format!("rsi_1w, sma200_1w: {error}")),
            Ok(_) if week_closes.len() < SMA_LENGTH => {
                notes.push(format!("sma200_1w: only {} weekly bars", week_closes.len()));
            }
            Ok(_) => {}
        }
        let status = spot::status(
            spot_plan,
            spot::Market {
                close,
                low_24h,
                rsi_1d: math::rsi(&day_closes, RSI_LENGTH),
                rsi_1w: math::rsi(&week_closes, RSI_LENGTH),
                sma200_1w: math::sma(&week_closes, SMA_LENGTH),
            },
            today,
        );
        let mut out = serde_json::to_value(&status).map_err(|error| error.to_string())?;
        spot_rounded(&mut out, Precision::of(&hours.ticker_info));
        out["date"] = json!(today.to_string());
        out["as_of_bar_utc"] = json!(hours.klines.last().map(|k| utc(k.time.as_u64() as i64)));
        out["notes"] = json!(notes);
        to_text(&out)
    }

    #[tool(
        description = "BTC's 4-year cycle from closed candles: where the current cycle stands (days since the 2024-04-20 halving and since the all-time high, drawdown from the high, the lowest low since the high, weekly RSI(14), distance from the 200-week average, weeks closed under it; close, drawdown and the 200-week distance use the last closed 1h close, like spot_status) next to the completed cycles (2013-2015, 2017-2018, 2021-2022): halving to high and high to bottom in days, drawdown at the bottom, weekly RSI and 200-week distance at the bottom, the lowest weekly RSI, weeks closed under the average, and each one's values at the same number of days after its high as today (close vs the high, the low so far, whether its bottom was already in, how much further it fell and how many days later). if_this_cycle_matched gives the bottom price and date the current cycle would reach with that cycle's drawdown and timing; ranges sums them up. Past cycles come from a fixed Bitstamp BTC/USD weekly table, the current one from OKX BTC-USDT spot. History, not a forecast: three cycles are a small sample."
    )]
    pub async fn btc_cycle(&self) -> Result<String, String> {
        let today = chrono::Utc::now().date_naive();
        let halving = *cycle::halvings().last().ok_or("no halvings")?;
        // Daily bars back to a week before the halving; weekly bars enough
        // for the 200-week average and a settled RSI.
        let daily = (today - halving).num_days().max(0) as usize + 8;
        let candles = &self.candles;
        let (days, weeks, hours) = iced::futures::join!(
            candles.spot_candles(CYCLE_PAIR.to_owned(), Timeframe::D1, daily),
            candles.spot_candles(CYCLE_PAIR.to_owned(), Timeframe::W1, CYCLE_WEEKLY_BARS),
            candles.spot_candles(CYCLE_PAIR.to_owned(), Timeframe::H1, 2),
        );
        let (days, weeks) = (days?, weeks?);
        // The last closed hour, like spot_status, so both give the same
        // distance from the 200-week average.
        let last_hour = hours.as_ref().ok().and_then(|hours| hours.klines.last());
        let bars = |series: &Series| -> Vec<cycle::Bar> {
            series
                .klines
                .iter()
                .filter_map(|kline| {
                    Some(cycle::Bar {
                        date: chrono::DateTime::from_timestamp_millis(kline.time.as_u64() as i64)?
                            .date_naive(),
                        high: kline.high.to_f64(),
                        low: kline.low.to_f64(),
                        close: kline.close.to_f64(),
                    })
                })
                .collect()
        };
        let week_bars = bars(&weeks);
        let now = cycle::now(
            &bars(&days),
            &week_bars,
            last_hour.map(|kline| kline.close.to_f64()),
        )?;
        let history = cycle::history()?;
        let mut past = cycle::past_cycles(&history);
        cycle::compare(&mut past, &history, &now);
        let mut notes = vec![
            "Past cycles: Bitstamp BTC/USD daily candles, weekly UTC bars (built in). Now: OKX BTC-USDT spot. USD and USDT prices differ slightly.".to_owned(),
            "Weekly RSI and the 200-week average use weekly closes; same_point values are the close of the week holding that date.".to_owned(),
            "The table starts 2011-09, so the 2013-2015 cycle has no 200-week average at its bottom.".to_owned(),
        ];
        match &hours {
            Ok(_) if last_hour.is_some() => notes.push(
                "now.close, drawdown_pct and vs_sma200_1w_pct use the last closed 1h close (as_of_bar_utc), the same price spot_status uses.".to_owned(),
            ),
            Ok(_) => notes.push("no closed 1h candle: now.close is the last closed day's".to_owned()),
            Err(error) => notes.push(format!(
                "1h candles: {error}; now.close is the last closed day's"
            )),
        }
        if week_bars.len() < cycle::SMA_LENGTH {
            notes.push(format!("sma200_1w: only {} weekly bars", week_bars.len()));
        }
        let mut out = json!({
            "pair": CYCLE_PAIR,
            "as_of_day_utc": now.date.to_string(),
            "as_of_bar_utc": last_hour.map(|kline| utc(kline.time.as_u64() as i64)),
            "now": now,
            "past_cycles": past,
            "ranges": cycle::ranges(&past),
            "next_halving": cycle::NEXT_HALVING_ESTIMATE,
            "notes": notes,
        });
        cycle_rounded(&mut out);
        to_text(&out)
    }

    #[tool(
        description = "Market structure of one coin (USDT perpetual on Binance or OKX, or OKX spot) on 1W, 1D and 4H (or the timeframes given), from closed candles, independent of any indicator: swing highs and lows (a bar above or below the 2 (1W) or 3 bars each side) labelled HH, LH, HL or LL; trend (up: higher high and higher low, down: lower high and lower low, range: mixed; a close beyond the last swing low or high overrides it, swing_trend keeps the swing-only read, which lags fast moves); the last break of structure (a close past the last confirmed swing high or low); the range between the last swing high and low and where price sits in it; ATR(14), ATR % and its percentile over 100 bars; stretch (RSI(14), distance from SMA20 in ATRs, 5-bar move in ATRs: large values mean a move that is already extended); volume climaxes in the last 30 bars (volume at least 2.5x the 20 bars before and a range of at least 1.5 ATR, with where the bar closed in its range: a long-wick down climax can mark capitulation); regular RSI divergences at the last two swing lows or highs; support and resistance from swings clustered within 0.5 ATR, nearest 3 each side, with touches. Numbers, not advice."
    )]
    pub async fn market_structure(
        &self,
        Parameters(params): Parameters<StructureParams>,
    ) -> Result<String, String> {
        let coin = super::symbol_coin(&params.coin)?;
        let spot = match params.market.as_deref().map(str::trim) {
            None | Some("perp") => false,
            Some("spot") => true,
            Some(other) => return Err(format!("market must be perp or spot, not '{other}'")),
        };
        let exchange = self.exchange(params.exchange.as_deref())?;
        let timeframes: Vec<Timeframe> = match &params.timeframes {
            None => vec![Timeframe::W1, Timeframe::D1, Timeframe::H4],
            Some(list) => list
                .iter()
                .map(|text| {
                    let timeframe = headless::parse_timeframe(text)?;
                    STRUCTURE_FRAMES
                        .iter()
                        .any(|(tf, ..)| *tf == timeframe)
                        .then_some(timeframe)
                        .ok_or_else(|| format!("timeframe {text}: use 1h, 4h, 1d or 1w"))
                })
                .collect::<Result<_, _>>()?,
        };
        let candles = &self.candles;
        let fetches = timeframes.iter().map(|&timeframe| {
            let (_, width, bars) = STRUCTURE_FRAMES
                .iter()
                .copied()
                .find(|(tf, ..)| *tf == timeframe)
                .unwrap_or((timeframe, 3, 300));
            let coin = coin.clone();
            async move {
                let series = if spot {
                    candles
                        .spot_candles(format!("{coin}-USDT"), timeframe, bars)
                        .await
                } else {
                    candles
                        .closed_candles(exchange, coin, timeframe, bars)
                        .await
                };
                (timeframe, width, series)
            }
        });
        let results = iced::futures::future::join_all(fetches).await;
        let mut frames = serde_json::Map::new();
        let mut trends = serde_json::Map::new();
        let mut instrument = None;
        for (timeframe, width, series) in results {
            let key = timeframe.to_string();
            let series = match series {
                Ok(series) => series,
                Err(error) => {
                    frames.insert(key, json!({ "error": error }));
                    continue;
                }
            };
            let precision = Precision::of(&series.ticker_info);
            instrument.get_or_insert_with(|| series.instrument.clone());
            let bars = structure_bars(&series);
            let Some(frame) = structure::analyze(&bars, width) else {
                frames.insert(key, json!({ "error": "no candles" }));
                continue;
            };
            trends.insert(key.clone(), json!(frame.trend));
            let mut value = serde_json::to_value(&frame).map_err(|error| error.to_string())?;
            structure_rounded(&mut value, precision);
            frames.insert(key, value);
        }
        to_text(&json!({
            "coin": coin,
            "market": if spot { "spot" } else { "perp" },
            "exchange": if spot { "okx" } else { exchange_id(exchange) },
            "symbol": instrument,
            "trends": trends,
            "frames": frames,
        }))
    }

    #[tool(
        description = "Records the report's calls in the track record (journal.jsonl in the app's data folder) so track_record can grade them later: setups (direction long or short, entry, stop, T1, T2, status such as LIVE or WATCH) and reads of a market (bias bullish, bearish or neutral, with the bull_level and bear_level that would confirm each case). tags label the context to compare later (e.g. with 1W trend, against 1W trend, extended). The same call again within 20 hours (same coin, kind, direction and an entry within 0.5%) is not recorded twice and returns duplicate true. Writes only that file; places nothing."
    )]
    pub async fn record_calls(
        &self,
        Parameters(params): Parameters<RecordParams>,
    ) -> Result<String, String> {
        let now = chrono::Utc::now().timestamp_millis();
        let mut calls = Vec::new();
        for input in params.calls {
            let coin = super::symbol_coin(&input.coin)?;
            let kind = match input.kind.trim() {
                "setup" => journal::Kind::Setup,
                "read" => journal::Kind::Read,
                other => return Err(format!("kind must be setup or read, not '{other}'")),
            };
            let spot = match input.market.as_deref().map(str::trim) {
                None | Some("perp") => false,
                Some("spot") => true,
                Some(other) => return Err(format!("market must be perp or spot, not '{other}'")),
            };
            let exchange = self.exchange(input.exchange.as_deref())?;
            let price = match input.price {
                Some(price) if price > 0.0 => price,
                Some(price) => return Err(format!("{coin}: price {price} is not positive")),
                None => self
                    .hourly(&coin, spot, exchange, 2)
                    .await?
                    .klines
                    .last()
                    .map(|kline| kline.close.to_f64())
                    .ok_or_else(|| format!("{coin}: no candles"))?,
            };
            calls.push(journal::Call {
                id: uuid::Uuid::new_v4().simple().to_string()[..8].to_owned(),
                recorded_ms: now,
                kind,
                coin,
                market: if spot { "spot" } else { "perp" }.to_owned(),
                exchange: if spot { "okx" } else { exchange_id(exchange) }.to_owned(),
                direction: input.direction.trim().to_lowercase(),
                status: input.status.map(|status| status.trim().to_uppercase()),
                price,
                entry: input.entry,
                stop: input.stop,
                t1: input.t1,
                t2: input.t2,
                bull_level: input.bull_level,
                bear_level: input.bear_level,
                tags: input.tags.unwrap_or_default(),
                note: input.note.unwrap_or_default(),
            });
        }
        let results = journal::record(&self.paths.journal, calls)?;
        to_text(&json!({
            "journal": self.paths.journal.display().to_string(),
            "calls": results
                .into_iter()
                .map(|(id, duplicate)| json!({ "id": id, "duplicate": duplicate }))
                .collect::<Vec<_>>(),
        }))
    }

    #[tool(
        description = "The track record: the calls record_calls saved in the last 60 days (or the days given), graded against the 1h candles since. Setups: filled when price traded through the entry; then the stop or a target, whichever came first (a bar that reaches both counts as the stop): outcome not filled, open, stopped, t1 or t2, with the R result (-1 when stopped; an open trade's R at the last close), the best and worst excursion in R, and hours. Reads: which confirm level traded first (bull or bear) and whether the bias was right so far. The summary has wins, losses, win rate, total and average R, by direction, by status and by tag, so you can see what worked for this user. confirmed_summary and each setup's confirmed grade apply the rules as they are meant to be traded, and are the ones to quote: a WATCH setup is entered only at the close of a bias-aligned 1h MSS within 24 bars of the touch (a LIVE one already had its MSS and fills on a touch within 24 bars), never after the stop or target came first (no entry), the whole position closes at T1 or the stop, and 0.1% of the size is taken off for fees and slippage; waiting means no entry yet. win_rate_range_pct is the 95% range of the true rate, and enough_setups_to_judge is false below 100 decided setups. Past results, not a promise."
    )]
    pub async fn track_record(
        &self,
        Parameters(params): Parameters<TrackParams>,
    ) -> Result<String, String> {
        let days = params.days.unwrap_or(60).clamp(1, MAX_TRACK_DAYS);
        let coin = params.coin.as_deref().map(super::symbol_coin).transpose()?;
        let record = self.graded_calls(days, coin.as_deref()).await?;
        let calls: Vec<Json> = record
            .calls
            .iter()
            .map(|call| {
                let mut value = json!(call.touch);
                if let Some(confirmed) = &call.confirmed {
                    value["confirmed"] = json!({
                        "outcome": confirmed.outcome,
                        "r": confirmed.r,
                        "filled_ms": confirmed.filled_ms,
                        "closed_ms": confirmed.closed_ms,
                    });
                }
                value
            })
            .collect();
        let errors: Vec<Json> = record
            .errors
            .iter()
            .map(|(coin, error)| json!({ "coin": coin, "error": error }))
            .collect();
        let confirmed = record.confirmed_summary();
        let mut out = json!({
            "days": days,
            "summary": record.touch_summary(),
            "confirmed_summary": {
                "setups": confirmed.setups,
                "by_direction": confirmed.by_direction,
                "by_status": confirmed.by_status,
                "by_tag": confirmed.by_tag,
                "by_coin": confirmed.by_coin,
                "enough_setups_to_judge": confirmed.setups.decided() >= journal::ENOUGH_SETUPS,
            },
            "calls": calls,
            "errors": errors,
        });
        journal_rounded(&mut out);
        to_text(&out)
    }

    #[tool(
        description = "Market snapshot of the plan's universe (or the coins given), USDT perpetuals, from closed candles: close (last closed hour), day % and week % (vs 24 h and 7 days ago), 24h high and low (at the report time just after 00:00 UTC this is the day that closed), RSI(14) on 1D, 4H and 1W, daily ATR(14), 1M high and low and 3M low, SMA200 on 1D and 1W with distance %, and the Roman Setup 12H bias with the plan's inputs. In the hour after a 12H close (newest closed 1h bar 23:00 or 11:00 UTC) the bias, flip levels and zones already include that 12H candle, read on the next bar's opening tick like TradingView at 00:00 / 12:00; htf_close_on_open_tick_utc says so. Every coin is read on the same 1h bar: as_of_bar_utc, the last one closed when the run started. RSI and ATR use Wilder's smoothing like TradingView. Values without enough history are null and named in notes. A coin that fails gets an error row; the rest still return."
    )]
    pub async fn market_snapshot(
        &self,
        Parameters(params): Parameters<SnapshotParams>,
    ) -> Result<String, String> {
        use iced::futures::StreamExt;
        let plan = self.plan();
        let plan = match (&plan, &params.coins) {
            (Ok(plan), _) => Some(plan),
            (Err(error), None) => return Err(error.clone()),
            (Err(_), Some(_)) => None,
        };
        let (exchange, coins) = self.universe(params.coins, params.exchange.as_deref(), plan)?;
        let (roman_path, roman) = self.roman()?;
        let cutoff = run_cutoff();
        let rows: Vec<Json> = iced::futures::stream::iter(coins)
            .map(|coin| {
                let roman = &roman;
                async move {
                    self.coin_snapshot(exchange, coin.clone(), roman, plan, cutoff)
                        .await
                        .unwrap_or_else(|error| json!({ "base": coin, "error": error }))
                }
            })
            .buffered(COINS_PARALLEL)
            .collect()
            .await;
        let failed = rows.iter().filter(|row| row.get("error").is_some()).count();
        let warnings = self.indicator_warnings(ROMAN);
        to_text(&with_warnings(
            json!({
                "exchange": exchange_id(exchange),
                "indicator": roman_path,
                "plan_inputs": plan.is_some(),
                "as_of_bar_utc": utc(cutoff - HOUR_MS),
                "coins": rows,
                "failed": failed,
            }),
            warnings,
        ))
    }
}

#[cfg(test)]
mod tests;
