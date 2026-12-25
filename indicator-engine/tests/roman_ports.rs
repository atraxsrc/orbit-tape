//! Regression tests for the Roman indicator ports in `indicators/roman`.
//!
//! The candles are 3000 Binance perpetual 1H bars per fixture. Roman Setup is
//! checked against values exported from the original Pine script on
//! TradingView: a rev 5 export (rev 6 additions switched off) and rev 7
//! exports with every default on, with and without counter-trend mode. The
//! TRXUSDT export covers HTF pivots with equal highs or lows, which pins down
//! the pivot tie rule. Two 4H counter-trend exports (3000 bars each) cover
//! what the 1H windows never hit: counter-trend shorts (ETHUSDT) and HTF
//! pivots tied with a newer bar (ADAUSDT). Rev 8 changed only which bars count
//! as taps; the rev 7 comparisons apply that rule to TradingView's own zones
//! and levels. Two rev 8 exports (OKX 1H, every default on) are compared as
//! they are: BTCUSDT covers the broken-level rule, ENAUSDT the breaker rule.
//! Enhanced OB is checked against an independent re-implementation
//! of its Pine logic.

use orbit_tape_indicator_engine::{
    ChartFrame, FrameOutput, IndicatorConfig, IndicatorFrame, InputValue, InstrumentContext,
    TimeOrTick, Value, compile,
};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../indicators/roman")
        .join(name)
}

fn read_csv(name: &str) -> Vec<BTreeMap<String, String>> {
    let text = std::fs::read_to_string(fixture(name)).expect("fixture should exist");
    let mut lines = text.lines();
    let header = lines
        .next()
        .expect("fixture has a header")
        .split(',')
        .map(str::to_owned)
        .collect::<Vec<_>>();
    lines
        .filter(|line| !line.is_empty())
        .map(|line| {
            header
                .iter()
                .cloned()
                .zip(line.split(',').map(str::to_owned))
                .collect()
        })
        .collect()
}

/// Each candle's low and high by time.
fn lows_and_highs(candles: &str) -> BTreeMap<i64, (f64, f64)> {
    read_csv(candles)
        .iter()
        .map(|bar| {
            let field = |name: &str| bar[name].parse::<f64>().unwrap();
            (field("time") as i64, (field("low"), field("high")))
        })
        .collect()
}

const BTC_CANDLES: &str = "tests/binance-btcusdt-perp-1h.csv";

/// Runs a script over a candle fixture and returns each bar's output by time.
fn run(script: &str, candles: &str, config: IndicatorConfig) -> BTreeMap<i64, FrameOutput> {
    let source = std::fs::read_to_string(fixture(script)).expect("script should exist");
    let mut instance = compile(&source, script)
        .unwrap_or_else(|diagnostics| panic!("{script} should compile: {diagnostics:?}"))
        .instantiate(config)
        .expect("inputs should bind");
    let field = |bar: &BTreeMap<String, String>, name: &str| -> f64 {
        bar[name].parse().expect("candle values are numbers")
    };
    read_csv(candles)
        .iter()
        .enumerate()
        .map(|(index, bar)| {
            let time = bar["time"].parse().expect("times are integers");
            let frame = IndicatorFrame {
                index,
                time,
                basis: TimeOrTick::Time,
                instrument: InstrumentContext {
                    min_tick: Some(0.1),
                },
                chart: ChartFrame {
                    open: Some(field(bar, "open")),
                    high: Some(field(bar, "high")),
                    low: Some(field(bar, "low")),
                    close: Some(field(bar, "close")),
                    volume: Some(field(bar, "volume")),
                    directional_volume_available: false,
                    buy_qty: 0.0,
                    sell_qty: 0.0,
                    trade: None,
                },
                open_interest: None,
                series_inputs: Vec::new().into(),
            };
            let output = instance
                .evaluate_closed(frame)
                .unwrap_or_else(|error| panic!("bar {index} failed: {error}"));
            (time, output)
        })
        .collect()
}

fn plot(output: &FrameOutput, id: &str) -> Option<f64> {
    match output.plots.iter().find(|plot| plot.id == id)?.value {
        Value::Int(value) => Some(value as f64),
        Value::Float(value) => Some(value),
        Value::Bool(value) => Some(if value { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn flag(output: &FrameOutput, id: &str) -> bool {
    plot(output, id) == Some(1.0)
}

fn same(left: Option<f64>, right: Option<f64>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => (left - right).abs() <= 1e-6 * left.abs().max(1.0),
        (None, None) => true,
        _ => false,
    }
}

#[test]
fn roman_setup_matches_tradingview() {
    let config = IndicatorConfig::default()
        .with("mssGate", InputValue::String("None".to_owned()))
        .with("thinBody", InputValue::Float(0.0))
        .with("brkTap", InputValue::Bool(false));
    let outputs = run("roman-setup.ind", BTC_CANDLES, config);
    let expected = read_csv("tests/tradingview-roman-setup-rev5.csv");
    assert!(expected.len() > 900);

    let mut mismatches = Vec::new();
    for row in &expected {
        let time: i64 = row["time"].parse().unwrap();
        let output = outputs
            .get(&time)
            .expect("TradingView bar is in the fixture");
        let value = |name: &str| row[name].parse::<f64>().ok();
        let mut check = |what: &str, ours: Option<f64>, theirs: Option<f64>| {
            if !same(ours, theirs) {
                mismatches.push(format!(
                    "{time} {what}: ours {ours:?}, TradingView {theirs:?}"
                ));
            }
        };
        check("bias", plot(output, "x_bias"), value("x_bias"));
        check("fib50", plot(output, "x_fib50"), value("x_fib50"));
        for age in ["x_htfMssAgo", "x_sfpAgo", "x_mssAgo"] {
            check(age, plot(output, age), value(age));
        }
        for slot in ["b1", "b2", "s1", "s2"] {
            check(
                &format!("{slot} top"),
                plot(output, &format!("x_{slot}Top")),
                value(&format!("x_{slot}Top")),
            );
            check(
                &format!("{slot} bottom"),
                plot(output, &format!("x_{slot}Bot")),
                value(&format!("x_{slot}Bot")),
            );
            // State: 0 order block, 1 breaker, +2 hidden, as TradingView's.
            check(
                &format!("{slot} state"),
                plot(output, &format!("x_{slot}St")),
                value(&format!("x_{slot}St")),
            );
        }
        let event = |name: &str| value(name) == Some(0.0);
        let htf_mss = flag(output, "htf_bias_bullish") || flag(output, "htf_bias_bearish");
        let ltf_mss = flag(output, "ltf_mss_up") || flag(output, "ltf_mss_down");
        let sfp = flag(output, "htf_sfp_bullish") || flag(output, "htf_sfp_bearish");
        for (what, ours, theirs) in [
            ("HTF MSS", htf_mss, event("x_htfMssAgo")),
            ("LTF MSS", ltf_mss, event("x_mssAgo")),
            ("SFP", sfp, event("x_sfpAgo")),
        ] {
            if ours != theirs {
                mismatches.push(format!("{time} {what}: ours {ours}, TradingView {theirs}"));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} mismatches, first: {:#?}",
        mismatches.len(),
        &mismatches[..mismatches.len().min(10)]
    );
}

/// The rev 8 tap rules, worked out from a rev 7 TradingView export's own zones,
/// levels and SFPs plus the candles (not from the port's values).
#[derive(Default)]
struct Rev8Gate {
    /// Each side's zones on the previous bar: top, bottom, breaker.
    zones: [Vec<(f64, f64, bool)>; 2],
    tap: [Option<usize>; 2],
    sfp: Option<(usize, usize)>,
}

impl Rev8Gate {
    const WINDOW: usize = 24;

    /// Reads one bar; returns whether the filter lets an MSS [up, down] pass.
    fn update(
        &mut self,
        row: usize,
        value: impl Fn(&str) -> Option<f64>,
        bar: (f64, f64),
    ) -> [bool; 2] {
        const UP: usize = 0;
        const DOWN: usize = 1;
        let (low, high) = bar;
        let on = |name: &str| value(name) == Some(1.0);
        for (side, slots) in [["b1", "b2"], ["s1", "s2"]].into_iter().enumerate() {
            let zones: Vec<_> = slots
                .iter()
                .filter_map(|slot| {
                    let top = value(&format!("x_{slot}Top"))?;
                    let bottom = value(&format!("x_{slot}Bot"))?;
                    // Rev 7 exports a breaker flag, rev 5 a state (+2 = hidden).
                    let breaker = value(&format!("x_{slot}Brk"))
                        .or_else(|| value(&format!("x_{slot}St")).map(|state| state % 2.0));
                    Some((top, bottom, breaker == Some(1.0)))
                })
                .collect();
            for &(top, bottom, breaker) in &zones {
                let broke_now = breaker && self.zones[side].contains(&(top, bottom, false));
                if low <= top && high >= bottom && !broke_now {
                    let acts = if breaker { 1 - side } else { side };
                    self.tap[acts] = Some(row);
                }
            }
            self.zones[side] = zones;
        }
        if on("x_brkAway") && value("x_brkLvl").is_some_and(|level| low <= level && high >= level) {
            let side = if value("x_bias") == Some(1.0) {
                UP
            } else {
                DOWN
            };
            self.tap[side] = Some(row);
        }
        // A bias flip drops the other side's SFP.
        for (event, stale) in [("x_evBull", DOWN), ("x_evBear", UP)] {
            if on(event) && self.sfp.is_some_and(|(side, _)| side == stale) {
                self.sfp = None;
            }
        }
        for (event, side) in [("x_sfpBull", UP), ("x_sfpBear", DOWN)] {
            if on(event) {
                self.sfp = Some((side, row));
            }
        }
        [UP, DOWN].map(|side| {
            self.tap[side].is_some_and(|tap| row - tap <= Self::WINDOW)
                || self
                    .sfp
                    .is_some_and(|(of, at)| of == side && row - at <= Self::WINDOW)
        })
    }
}

/// Compares the port with a rev 7 TradingView export. Rev 8 only tightened
/// the taps, so an aligned MSS is expected where TradingView has one and the
/// rev 8 filter passes; "dropped MSS" counts the others.
fn check_rev7(
    candles: &str,
    export: &str,
    config: IndicatorConfig,
) -> BTreeMap<&'static str, usize> {
    check_export(candles, export, config, false)
}

/// Compares the port with a rev 7 or rev 8 TradingView export (closed bars
/// only) and returns how often each event fired, so callers can check
/// coverage. A rev 8 export is compared as it is, tap ages and armed flags
/// included.
fn check_export(
    candles: &str,
    export: &str,
    config: IndicatorConfig,
    rev8: bool,
) -> BTreeMap<&'static str, usize> {
    let outputs = run("roman-setup.ind", candles, config);
    let expected = read_csv(export);
    assert!(expected.len() > 900);
    let bars = lows_and_highs(candles);
    let mut gate = Rev8Gate::default();

    let mut series = [
        ("x_bias", "x_bias"),
        ("x_fib50", "x_fib50"),
        ("x_brkLvl", "x_brkLvl"),
        ("x_brkAway", "x_brkAway"),
        ("x_bullFlip", "x_upFlip"),
        ("x_bearFlip", "x_dnFlip"),
    ]
    .map(|(ours, theirs)| (ours.to_owned(), theirs.to_owned()))
    .to_vec();
    for slot in ["b1", "b2", "s1", "s2"] {
        for field in ["Top", "Bot"] {
            series.push((format!("x_{slot}{field}"), format!("x_{slot}{field}")));
        }
    }
    if rev8 {
        for name in ["x_tapUpAgo", "x_tapDnAgo", "x_armUp", "x_armDn"] {
            series.push((name.to_owned(), name.to_owned()));
        }
    }
    let events = [
        ("HTF MSS up", "htf_bias_bullish", "x_evBull"),
        ("HTF MSS down", "htf_bias_bearish", "x_evBear"),
        ("SFP up", "htf_sfp_bullish", "x_sfpBull"),
        ("SFP down", "htf_sfp_bearish", "x_sfpBear"),
        ("MSS up", "ltf_mss_up", "x_alnUp"),
        ("MSS down", "ltf_mss_down", "x_alnDn"),
        ("CT MSS up", "ltf_ct_mss_up", "x_mssCtUp"),
        ("CT MSS down", "ltf_ct_mss_down", "x_mssCtDn"),
    ];

    let mut counts = BTreeMap::from([("dropped MSS", 0)]);
    let mut mismatches = Vec::new();
    for (index, row) in expected.iter().enumerate() {
        let time: i64 = row["time"].parse().unwrap();
        let output = outputs
            .get(&time)
            .expect("TradingView bar is in the candles");
        let value = |name: &str| row.get(name)?.parse::<f64>().ok();
        let passes = gate.update(index, value, bars[&time]);
        for (ours, theirs) in &series {
            let (ours_value, theirs_value) = (plot(output, ours), value(theirs));
            if !same(ours_value, theirs_value) {
                mismatches.push(format!(
                    "{time} {ours}: ours {ours_value:?}, TradingView {theirs_value:?}"
                ));
            }
        }
        // Values the export keeps in another form: breaker 0/1 (no hidden
        // bit) and the counter-trend arm as two flags.
        let mut derived = vec![
            (
                "x_ctArm up".to_owned(),
                Some(f64::from(u8::from(plot(output, "x_ctArm") == Some(1.0)))),
                value("x_ctArmUp"),
            ),
            (
                "x_ctArm down".to_owned(),
                Some(f64::from(u8::from(plot(output, "x_ctArm") == Some(-1.0)))),
                value("x_ctArmDn"),
            ),
        ];
        for slot in ["b1", "b2", "s1", "s2"] {
            derived.push((
                format!("x_{slot}St breaker"),
                plot(output, &format!("x_{slot}St")).map(|state| (state as i64 % 2) as f64),
                value(&format!("x_{slot}Brk")),
            ));
        }
        for (what, ours_value, theirs_value) in derived {
            if !same(ours_value, theirs_value) {
                mismatches.push(format!(
                    "{time} {what}: ours {ours_value:?}, TradingView {theirs_value:?}"
                ));
            }
        }
        for (what, ours, theirs) in events {
            let (ours, mut theirs) = (flag(output, ours), value(theirs) == Some(1.0));
            let passes = match what {
                "MSS up" => passes[0],
                "MSS down" => passes[1],
                _ => true,
            };
            if theirs && !passes && !rev8 {
                // Taps from before the export starts are unknown.
                if index <= Rev8Gate::WINDOW {
                    continue;
                }
                theirs = false;
                *counts.entry("dropped MSS").or_default() += 1;
            }
            if ours != theirs {
                mismatches.push(format!("{time} {what}: ours {ours}, TradingView {theirs}"));
            }
            *counts.entry(what).or_default() += usize::from(theirs);
        }
        if value("x_brkAway") == Some(1.0) {
            *counts.entry("broken away").or_default() += 1;
        }
    }
    assert!(
        mismatches.is_empty(),
        "{export}: {} mismatches, first: {:#?}",
        mismatches.len(),
        &mismatches[..mismatches.len().min(10)]
    );
    counts
}

#[test]
fn roman_setup_rev7_matches_tradingview() {
    let counts = check_rev7(
        "tests/binance-btcusdt-perp-1h-20261123.csv",
        "tests/tradingview-roman-setup-rev7-btc.csv",
        IndicatorConfig::default(),
    );
    assert!(counts["MSS down"] > 10, "{counts:?}");
    // MSS signals that only passed because price was beyond a lost level.
    assert!(counts["dropped MSS"] > 0, "{counts:?}");
    assert!(counts["broken away"] > 0, "{counts:?}");
    assert_eq!(counts["CT MSS up"] + counts["CT MSS down"], 0);
}

#[test]
fn roman_setup_rev7_counter_trend_matches_tradingview() {
    for (candles, export) in [
        (
            "tests/binance-btcusdt-perp-1h-20261123.csv",
            "tests/tradingview-roman-setup-rev7-btc-ct.csv",
        ),
        (
            "tests/binance-trxusdt-perp-1h-20261123.csv",
            "tests/tradingview-roman-setup-rev7-trx-ct.csv",
        ),
    ] {
        let config = IndicatorConfig::default().with("ctMode", InputValue::Bool(true));
        let counts = check_rev7(candles, export, config);
        assert!(
            counts["CT MSS up"] + counts["CT MSS down"] > 0,
            "{export}: {counts:?}"
        );
    }
}

#[test]
fn roman_setup_rev7_4h_matches_tradingview() {
    let config = || IndicatorConfig::default().with("ctMode", InputValue::Bool(true));
    let eth = check_rev7(
        "tests/binance-ethusdt-perp-4h-20261124.csv",
        "tests/tradingview-roman-setup-rev7-eth-4h-ct.csv",
        config(),
    );
    assert!(eth["CT MSS down"] > 0, "{eth:?}");
    // ADAUSDT has two 12H swing lows tied with a newer bar inside the window.
    let ada = check_rev7(
        "tests/binance-adausdt-perp-4h-20261124.csv",
        "tests/tradingview-roman-setup-rev7-ada-4h-ct.csv",
        config(),
    );
    assert!(ada["HTF MSS down"] > 0, "{ada:?}");
}

/// Rev 8 itself, every default on. Rev 7 fired five more MSS on BTC (price
/// beyond a lost level) and one more on ENA (the bar that broke a zone).
#[test]
fn roman_setup_rev8_matches_tradingview_on_okx() {
    let btc = check_export(
        "tests/okx-btcusdt-perp-1h-20261225.csv",
        "tests/tradingview-roman-setup-rev8-okx-btc.csv",
        IndicatorConfig::default(),
        true,
    );
    assert_eq!((btc["MSS up"], btc["MSS down"]), (0, 10), "{btc:?}");
    assert!(btc["broken away"] > 0, "{btc:?}");
    let ena = check_export(
        "tests/okx-enausdt-perp-1h-20261225.csv",
        "tests/tradingview-roman-setup-rev8-okx-ena.csv",
        IndicatorConfig::default(),
        true,
    );
    assert_eq!((ena["MSS up"], ena["MSS down"]), (3, 2), "{ena:?}");
}

#[test]
fn enhanced_ob_matches_the_reference() {
    let outputs = run("enhanced-ob.ind", BTC_CANDLES, IndicatorConfig::default());
    let expected = read_csv("tests/reference-enhanced-ob.csv");
    let mut events = 0;
    for row in &expected {
        let time: i64 = row["time"].parse().unwrap();
        let output = &outputs[&time];
        for name in ["bull_formed", "bear_formed", "mitigated"] {
            let theirs = row[name] == "true";
            assert_eq!(flag(output, name), theirs, "{time} {name}");
            events += usize::from(theirs);
        }
    }
    assert!(events > 300, "the fixture should contain plenty of events");
}

/// Every x_* setup value of the TradingView script (rev 5) on OKX 1h with the
/// daily profile (Zone tap or SFP; major-coin max distance 5 and zone height
/// 2), against the port on the same OKX candles, bar for bar. The tap ages
/// and the armed flags are the export's own with the rev 8 rule applied: the
/// bar that breaks a zone is not a tap of the new breaker.
fn check_setup_values(candles: &str, export: &str) {
    let config = IndicatorConfig::default()
        .with("mssGate", InputValue::String("Zone tap or SFP".to_owned()))
        .with("maxDist", InputValue::Float(5.0))
        .with("maxHeight", InputValue::Float(2.0))
        // rev 5 has neither
        .with("thinBody", InputValue::Float(0.0))
        .with("brkTap", InputValue::Bool(false));
    let outputs = run("roman-setup.ind", candles, config);
    let expected = read_csv(export);
    assert!(expected.len() > 900);
    let columns: Vec<String> = expected[0]
        .keys()
        .filter(|name| name.starts_with("x_"))
        .cloned()
        .collect();
    assert!(columns.len() >= 23, "{columns:?}");

    let bars = lows_and_highs(candles);
    let mut gate = Rev8Gate::default();
    let mut dropped_taps = 0;
    let mut mismatches = Vec::new();
    for (index, row) in expected.iter().enumerate() {
        let time: i64 = row["time"].parse().unwrap();
        let value = |name: &str| row.get(name)?.parse::<f64>().ok();
        let output = outputs
            .get(&time)
            .expect("TradingView bar is in the candles");
        gate.update(index, value, bars[&time]);
        let tap_ages = ["x_tapUpAgo", "x_tapDnAgo"].map(value);
        let ages = [0, 1].map(|side| match gate.tap[side] {
            Some(tap) => Some((index - tap) as f64),
            // No tap in the export yet: the last one is older than its first
            // bar, so TradingView's first age still counts on.
            None => expected[0][["x_tapUpAgo", "x_tapDnAgo"][side]]
                .parse::<f64>()
                .ok()
                .map(|age| age + index as f64),
        });
        dropped_taps += (0..2)
            .filter(|&side| tap_ages[side] == Some(0.0) && ages[side] != Some(0.0))
            .count();
        let armed = |side: usize, direction: f64| {
            let recent = |age: Option<f64>| age.is_some_and(|age| age <= Rev8Gate::WINDOW as f64);
            let sfp = value("x_sfpDir") == Some(direction) && recent(value("x_sfpAgo"));
            let on = value("x_bias") == Some(direction) && (recent(ages[side]) || sfp);
            Some(f64::from(u8::from(on)))
        };
        for column in &columns {
            let theirs = match column.as_str() {
                "x_tapUpAgo" => ages[0],
                "x_tapDnAgo" => ages[1],
                "x_armUp" => armed(0, 1.0),
                "x_armDn" => armed(1, -1.0),
                _ => value(column),
            };
            let ours = plot(output, column);
            if !same(ours, theirs) {
                mismatches.push(format!(
                    "{time} {column}: ours {ours:?}, TradingView {theirs:?}"
                ));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "{export}: {} mismatches, first: {:#?}",
        mismatches.len(),
        &mismatches[..mismatches.len().min(12)]
    );
    assert!(dropped_taps > 0, "the export should cover a breaking bar");
}

#[test]
fn roman_setup_values_match_tradingview_on_okx_btc() {
    check_setup_values(
        "tests/okx-btcusdt-perp-1h-20261125.csv",
        "tests/tradingview-roman-setup-rev5-okx-btc.csv",
    );
}

#[test]
fn roman_setup_values_match_tradingview_on_okx_eth() {
    check_setup_values(
        "tests/okx-ethusdt-perp-1h-20261125.csv",
        "tests/tradingview-roman-setup-rev5-okx-eth.csv",
    );
}
