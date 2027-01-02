use super::*;
use data::config::alert_store::{AlertSide, Creator, PriceCross};
use exchange::adapter::Exchange;
use std::path::Path;

const FIXTURE: &str = "indicators/market/tests/binance-btcusdt-perp-1h-20250601-20260115.csv";
const HOUR: u64 = 3_600_000;

/// Fires on every bar that closed above its open.
const UP_BAR: &str = r#"language(1)
indicator("Up Bar", id = "test.up-bar", max_bars_back = 1)
display(view = "plot", attachment = "overlay", layer_name = "Up Bar")
plot(chart.close > chart.open, id = "up", title = "Up bar", alert = true)
plot(chart.close < chart.open, id = "down", title = "Down bar", alert = true)
"#;

/// One condition that only reads 12H candles, and one that is true on every
/// opening tick (open = close) but not on a real bar.
const HTF_BAR: &str = r#"language(1)
indicator("HTF Bar", id = "test.htf-bar", max_bars_back = 1)
display(view = "plot", attachment = "overlay", layer_name = "HTF Bar")
htfTf = input.string("720", "HTF timeframe")
plot(htf.new_bar(htfTf), id = "htf_new", title = "New HTF candle", alert = true)
plot(chart.close == chart.open, id = "flat", title = "Flat bar", alert = true)
"#;

fn ticker_info() -> TickerInfo {
    TickerInfo::new(
        Ticker::new("BTCUSDT", Exchange::BinanceLinear),
        0.1,
        0.001,
        None,
    )
}

fn temp_paths(name: &str) -> Paths {
    let dir = std::env::temp_dir().join(format!("orbit-tape-engine-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let indicators = dir.join("indicators/test");
    std::fs::create_dir_all(&indicators).unwrap();
    std::fs::write(indicators.join("up-bar.ind"), UP_BAR).unwrap();
    std::fs::write(indicators.join("htf-bar.ind"), HTF_BAR).unwrap();
    Paths {
        store: dir.join("alerts.json"),
        history: dir.join("alert-history.json"),
        indicator_folders: vec![dir.join("indicators")],
    }
}

fn candles() -> Vec<Kline> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
    let info = ticker_info();
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .skip(1)
        .map(|line| {
            let field: Vec<f64> = line
                .split(',')
                .map(|value| value.parse().unwrap())
                .collect();
            Kline::new(
                field[0] as u64,
                field[1],
                field[2],
                field[3],
                field[4],
                exchange::Volume::TotalOnly(exchange::unit::Qty::from_f64(field[5])),
                info.min_ticksize,
            )
        })
        .collect()
}

fn alert(id: &str, kind: AlertKind, frequency: Frequency) -> StoredAlert {
    StoredAlert {
        id: id.to_owned(),
        ticker: ticker_info().ticker,
        timeframe: Timeframe::H1,
        kind,
        message: String::new(),
        frequency,
        channel: Channel::Desktop,
        enabled: true,
        created_by: Creator::Claude,
        side: None,
        stop: None,
        expires_at: None,
        created_at: 0,
        fired_at: None,
        error: None,
    }
}

fn up_bar(plot: Option<&str>) -> AlertKind {
    AlertKind::Indicator {
        indicator: "test.up-bar".to_owned(),
        plot: plot.map(str::to_owned),
        inputs: BTreeMap::new(),
    }
}

fn core_with(paths: &Paths, alerts: Vec<StoredAlert>, started_at: u64) -> Core {
    let mut store = AlertStore::default();
    for alert in alerts {
        store.add(alert).unwrap();
    }
    data::config::shared_file::update(&paths.store, |saved: &mut AlertStore| {
        *saved = store.clone();
    })
    .unwrap();
    let mut core = Core::new(paths.clone(), started_at);
    core.set_ticker_info(ticker_info());
    core.set_store(store);
    core
}

/// Claims without sending anything: what `deliver` keeps, minus the
/// notification.
fn claim(paths: &Paths, firings: Vec<Firing>) -> Vec<Firing> {
    let candidates = firings.iter().map(|firing| firing.fired.clone()).collect();
    let (claimed, _) = AlertHistory::claim_in(&paths.history, candidates).unwrap();
    firings
        .into_iter()
        .filter(|firing| claimed.contains(&firing.fired))
        .collect()
}

// ------------------------------------------------------------------ price

#[test]
fn price_alert_fires_on_recorded_trades_then_turns_off() {
    let paths = temp_paths("price");
    let price = |cross| AlertKind::Price {
        cross,
        level: 100_000.0,
    };
    let mut core = core_with(
        &paths,
        vec![
            alert("up", price(PriceCross::Above), Frequency::Once),
            alert("either", price(PriceCross::Cross), Frequency::EveryBar),
        ],
        0,
    );
    let ticker = ticker_info().ticker;
    let trades = [
        (HOUR, 99_990.0),
        (HOUR + 1_000, 100_000.5), // crosses up
        (HOUR + 2_000, 99_999.0),  // crosses down, same hour
        (HOUR + 3_000, 100_001.0), // up again: `up` is off now
        (2 * HOUR + 5, 100_010.0), // next hour, still above: nothing
        (2 * HOUR + 10, 99_990.0), // crosses down in the next hour
    ];
    let fired = core.on_trades(ticker, &trades, 10);
    let summary: Vec<(&str, &str)> = fired
        .iter()
        .map(|firing| (firing.alert_id.as_str(), firing.fired.condition.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            ("up", "crossed above 100000.0"),
            ("either", "crossed above 100000.0"),
            ("either", "crossed below 100000.0"),
        ]
    );
    assert!(!core.store().get("up").unwrap().enabled);
    assert_eq!(fired[0].outgoing.summary, "BTCUSDT: crossed above 100000.0");
    // Every-bar alerts are keyed by the bar, so two programs that both saw
    // the cross deliver it once.
    assert_eq!(fired[1].fired.bar_time, Some(HOUR));
    assert_eq!(claim(&paths, fired.clone()).len(), 3);
    assert!(claim(&paths, fired).is_empty());
}

#[test]
fn a_gap_after_a_reconnect_is_checked_with_candles() {
    let paths = temp_paths("gap");
    let mut core = core_with(
        &paths,
        vec![alert(
            "up",
            AlertKind::Price {
                cross: PriceCross::Above,
                level: 100_000.0,
            },
            Frequency::Once,
        )],
        0,
    );
    let ticker = ticker_info().ticker;
    assert!(core.on_trades(ticker, &[(HOUR, 99_000.0)], 0).is_empty());
    let info = ticker_info();
    let minute = |n: u64, high: f64| {
        Kline::new(
            HOUR + n * 60_000,
            99_000.0,
            high,
            98_500.0,
            99_100.0,
            exchange::Volume::TotalOnly(exchange::unit::Qty::from_f64(1.0)),
            info.min_ticksize,
        )
    };
    let fired = core.on_gap(ticker, &[minute(1, 99_500.0), minute(2, 100_200.0)], 0);
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].fired.bar_time, Some(HOUR + 2 * 60_000));
}

fn long(id: &str) -> StoredAlert {
    StoredAlert {
        side: Some(AlertSide::Long),
        stop: Some(98_000.0),
        message: "BTC long WATCH. Entry 100000, stop 98000.".to_owned(),
        ..alert(
            id,
            AlertKind::Price {
                cross: PriceCross::Below,
                level: 100_000.0,
            },
            Frequency::Once,
        )
    }
}

#[test]
fn a_trade_alert_starts_with_its_side_and_its_text() {
    let paths = temp_paths("side");
    let mut core = core_with(&paths, vec![long("long")], 0);
    let ticker = ticker_info().ticker;
    let fired = core.on_trades(ticker, &[(HOUR, 100_010.0), (HOUR + 1, 99_990.0)], 10);
    assert_eq!(fired.len(), 1);
    assert_eq!(
        fired[0].outgoing.summary,
        "LONG BTC: crossed below 100000.0"
    );
    assert!(
        fired[0]
            .outgoing
            .body
            .starts_with("BTC long WATCH. Entry 100000, stop 98000.\nPrice alert\nLast 99990.0")
    );
    assert_eq!(fired[0].fired.symbol, "BTCUSDT");
    assert_eq!(fired[0].fired.condition, "LONG: crossed below 100000.0");
}

#[test]
fn a_fired_alert_is_followed_to_its_stop_then_deleted() {
    let paths = temp_paths("stop");
    let own = alert(
        "own",
        AlertKind::Price {
            cross: PriceCross::Above,
            level: 120_000.0,
        },
        Frequency::EveryBar,
    );
    let mut core = core_with(&paths, vec![long("long"), own], 0);
    let ticker = ticker_info().ticker;
    let saved = || data::config::shared_file::read::<AlertStore>(&paths.store).unwrap();

    let fired = core.on_trades(ticker, &[(HOUR, 100_010.0), (HOUR + 1, 99_990.0)], 10);
    assert_eq!(fired.len(), 1);
    clean_up(&paths, &mut core, 10);
    assert!(core.store().get("long").unwrap().is_done());
    assert_eq!(saved().alerts.len(), 2);

    core.on_trades(ticker, &[(HOUR + 2, 98_000.1)], 20);
    clean_up(&paths, &mut core, 20);
    assert_eq!(saved().alerts.len(), 2);

    core.on_trades(ticker, &[(HOUR + 3, 97_999.0)], 30);
    clean_up(&paths, &mut core, 30);
    for store in [core.store(), &saved()] {
        assert!(store.get("long").is_none() && store.get("own").is_some());
    }
}

#[test]
fn prices_are_still_read_for_a_fired_alert_with_a_stop() {
    let paths = temp_paths("stop-stream");
    let fired = |id: &str, stop| StoredAlert {
        enabled: false,
        fired_at: Some(5),
        stop,
        ..long(id)
    };
    let core = core_with(&paths, vec![fired("with", Some(98_000.0))], 0);
    assert_eq!(core.price_streams().len(), 1);
    let core = core_with(&paths, vec![fired("without", None)], 0);
    assert!(core.price_streams().is_empty());
}

#[test]
fn a_stop_reached_during_a_gap_counts() {
    let paths = temp_paths("stop-gap");
    let mut core = core_with(&paths, vec![long("long")], 0);
    let ticker = ticker_info().ticker;
    core.on_trades(ticker, &[(HOUR, 100_500.0)], 0);
    let crash = Kline::new(
        HOUR + 60_000,
        100_400.0,
        100_450.0,
        97_500.0,
        98_500.0,
        exchange::Volume::TotalOnly(exchange::unit::Qty::from_f64(1.0)),
        ticker_info().min_ticksize,
    );
    // The entry was crossed on the way: told first, then deleted.
    assert_eq!(core.on_gap(ticker, &[crash], 0).len(), 1);
    clean_up(&paths, &mut core, 1);
    assert!(core.store().alerts.is_empty());
}

#[test]
fn an_alert_is_deleted_when_its_time_is_up() {
    let paths = temp_paths("expiry");
    let mut limited = long("limited");
    limited.expires_at = Some(1_000);
    let mut core = core_with(&paths, vec![limited, long("unlimited")], 0);
    clean_up(&paths, &mut core, 999);
    assert_eq!(core.store().alerts.len(), 2);
    clean_up(&paths, &mut core, 1_000);
    assert_eq!(core.store().alerts.len(), 1);
    assert!(core.store().get("unlimited").is_some());
}

// -------------------------------------------------------------- indicator

/// Index of the first bar after `start` where the bar closed up (or down).
fn find_bar(klines: &[Kline], start: usize, up: bool) -> usize {
    (start..klines.len())
        .find(|&index| (klines[index].close > klines[index].open) == up)
        .unwrap()
}

#[test]
fn indicator_alert_fires_on_bar_close_once_per_bar() {
    let paths = temp_paths("indicator");
    let klines = candles();
    let first = find_bar(&klines, 2_100, true);
    let bar = klines[first].time.as_u64();
    let mut core = core_with(
        &paths,
        vec![alert("up", up_bar(Some("up")), Frequency::EveryBar)],
        0,
    );

    // The engine has been running; the bar before was already checked.
    let ticker = ticker_info().ticker;
    let now = bar + HOUR + 5_000;
    let due = core.due(now);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].to, bar + HOUR);
    core.series
        .get_mut(&(ticker, Timeframe::H1))
        .unwrap()
        .checked = Some(bar - HOUR);
    let fired = core.on_candles(ticker, Timeframe::H1, klines[..=first].to_vec(), now);
    assert_eq!(fired.len(), 1);
    let firing = &fired[0];
    assert_eq!(firing.fired.bar_time, Some(bar));
    assert_eq!(firing.fired.condition, "Up bar");
    assert_eq!(firing.fired.source, "Up Bar");
    assert_eq!(firing.fired.condition_key.as_deref(), Some("alert/up/up"));
    assert!(!firing.fired.missed);
    assert!(firing.outgoing.summary.starts_with("BTCUSDT 1h: Up bar"));
    // Not due again until the next bar closes.
    assert!(core.due(now + 60_000).is_empty());
    // Still enabled: every bar.
    assert!(core.store().get("up").unwrap().enabled);
}

#[test]
fn a_missing_bar_is_asked_for_again() {
    let paths = temp_paths("lagging");
    let klines = candles();
    let index = 2_200;
    let bar = klines[index].time.as_u64();
    let mut core = core_with(
        &paths,
        vec![alert("up", up_bar(None), Frequency::EveryBar)],
        0,
    );
    let now = bar + HOUR + 5_000;
    // The exchange answers without the bar that just closed.
    let ticker = ticker_info().ticker;
    assert!(
        core.on_candles(ticker, Timeframe::H1, klines[..index].to_vec(), now)
            .is_empty()
    );
    assert!(core.due(now + 1_000).is_empty());
    let again = core.due(now + RETRY_MS);
    assert_eq!(again.len(), 1);
    // Only the missing bar is asked for.
    assert_eq!((again[0].from, again[0].to), (bar, bar + HOUR));
}

#[test]
fn catch_up_reports_a_missed_bar_only_when_it_is_recent() {
    let paths = temp_paths("catch-up");
    let klines = candles();
    let index = find_bar(&klines, 2_300, true);
    let bar = klines[index].time.as_u64();
    let closed = bar + HOUR;
    let ticker = ticker_info().ticker;

    // Started 20 minutes after the bar closed: delivered as missed.
    let started = closed + 20 * 60_000;
    let mut core = core_with(
        &paths,
        vec![alert("up", up_bar(Some("up")), Frequency::EveryBar)],
        started,
    );
    let fired = core.on_candles(
        ticker,
        Timeframe::H1,
        klines[..=index].to_vec(),
        started + 1_000,
    );
    assert_eq!(fired.len(), 1);
    assert!(fired[0].fired.missed);
    assert!(fired[0].outgoing.summary.ends_with("(missed while closed)"));

    // Started more than one bar after it closed: the first look only sees
    // the newest closed bar (the one after), never this one.
    let late = closed + HOUR + 60_000;
    let mut core = core_with(
        &paths,
        vec![alert("up", up_bar(Some("up")), Frequency::EveryBar)],
        late,
    );
    let fired = core.on_candles(ticker, Timeframe::H1, klines[..=index + 1].to_vec(), late);
    assert!(
        fired
            .iter()
            .all(|firing| firing.fired.bar_time == Some(closed)),
        "{fired:?}"
    );
}

#[test]
fn a_restart_in_the_same_bar_does_not_deliver_again() {
    let paths = temp_paths("restart");
    let klines = candles();
    let index = find_bar(&klines, 2_400, true);
    let bar = klines[index].time.as_u64();
    let now = bar + HOUR + 5_000;
    let ticker = ticker_info().ticker;
    let alerts = || vec![alert("up", up_bar(Some("up")), Frequency::EveryBar)];

    let mut first = core_with(&paths, alerts(), bar);
    first
        .series
        .get_mut(&(ticker, Timeframe::H1))
        .unwrap()
        .checked = Some(bar - HOUR);
    let fired = first.on_candles(ticker, Timeframe::H1, klines[..=index].to_vec(), now);
    assert_eq!(claim(&paths, fired).len(), 1);

    // Restarted 10 seconds later, within the same bar: the catch-up finds the
    // same signal, already in the history.
    let mut second = core_with(&paths, alerts(), now + 10_000);
    let fired = second.on_candles(
        ticker,
        Timeframe::H1,
        klines[..=index].to_vec(),
        now + 12_000,
    );
    assert_eq!(fired.len(), 1);
    assert!(claim(&paths, fired).is_empty());
}

#[test]
fn once_indicator_alert_turns_off_and_deliver_saves_it() {
    let paths = temp_paths("once");
    let klines = candles();
    let index = find_bar(&klines, 2_500, true);
    let bar = klines[index].time.as_u64();
    let ticker = ticker_info().ticker;
    let mut core = core_with(&paths, vec![alert("up", up_bar(None), Frequency::Once)], 0);
    core.series
        .get_mut(&(ticker, Timeframe::H1))
        .unwrap()
        .checked = Some(bar - HOUR);
    let fired = core.on_candles(
        ticker,
        Timeframe::H1,
        klines[..=index].to_vec(),
        bar + HOUR + 5_000,
    );
    assert_eq!(fired.len(), 1);
    assert!(!core.store().get("up").unwrap().enabled);

    // Channel none: deliver claims and saves without a desktop popup in tests.
    let quiet: Vec<Firing> = fired
        .into_iter()
        .map(|firing| Firing {
            channel: Channel::Ntfy,
            ..firing
        })
        .collect();
    assert_eq!(deliver(&paths, &mut core, quiet).len(), 1);
    let saved: AlertStore = data::config::shared_file::read(&paths.store).unwrap();
    let saved = saved.get("up").unwrap();
    assert!(!saved.enabled);
    assert!(saved.fired_at.is_some());
    assert!(saved.is_done());
}

#[test]
fn a_missing_indicator_is_saved_as_the_alerts_error() {
    let paths = temp_paths("missing");
    let klines = candles();
    let bar = klines[2_000].time.as_u64();
    let ticker = ticker_info().ticker;
    let kind = AlertKind::Indicator {
        indicator: "test.nope".to_owned(),
        plot: None,
        inputs: BTreeMap::new(),
    };
    let mut core = core_with(&paths, vec![alert("x", kind, Frequency::EveryBar)], 0);
    core.series
        .get_mut(&(ticker, Timeframe::H1))
        .unwrap()
        .checked = Some(bar - HOUR);
    assert!(
        core.on_candles(
            ticker,
            Timeframe::H1,
            klines[..=2_000].to_vec(),
            bar + HOUR + 5_000
        )
        .is_empty()
    );
    deliver(&paths, &mut core, Vec::new());
    let saved: AlertStore = data::config::shared_file::read(&paths.store).unwrap();
    assert_eq!(
        saved.get("x").unwrap().error.as_deref(),
        Some("indicator test.nope is not installed")
    );
}

#[test]
fn an_alert_added_while_running_does_not_fire_on_an_older_bar() {
    let paths = temp_paths("added-later");
    let klines = candles();
    let index = find_bar(&klines, 2_600, true);
    let bar = klines[index].time.as_u64();
    let ticker = ticker_info().ticker;
    // Running with no alerts, then one is added mid-bar.
    let mut core = core_with(&paths, Vec::new(), 0);
    let mut store = core.store().clone();
    store
        .add(alert("up", up_bar(Some("up")), Frequency::EveryBar))
        .unwrap();
    core.set_store(store);
    let now = bar + HOUR + 20 * 60_000;
    assert!(
        core.on_candles(ticker, Timeframe::H1, klines[..=index].to_vec(), now)
            .is_empty()
    );
    // The next bar closing is checked as usual.
    let next = find_bar(&klines, index + 1, true);
    let fired = core.on_candles(
        ticker,
        Timeframe::H1,
        klines[index + 1..=next].to_vec(),
        klines[next].time.as_u64() + HOUR + 5_000,
    );
    assert!(
        fired
            .iter()
            .any(|firing| firing.fired.bar_time == Some(klines[next].time.as_u64())),
        "{fired:?}"
    );
}

// --------------------------------------------------- higher-timeframe closes

fn indicator_kind(indicator: &str, plot: Option<&str>) -> AlertKind {
    AlertKind::Indicator {
        indicator: indicator.to_owned(),
        plot: plot.map(str::to_owned),
        inputs: BTreeMap::new(),
    }
}

/// Index of the first bar from `start` that opens a 12H candle.
fn find_12h_open(klines: &[Kline], start: usize) -> usize {
    (start..klines.len())
        .find(|&index| klines[index].time.as_u64().is_multiple_of(12 * HOUR))
        .unwrap()
}

/// The engine right after the bar before `index` closed, with the bars up to
/// it already checked.
fn at_open_of(core: &mut Core, klines: &[Kline], index: usize) -> Vec<Firing> {
    let ticker = ticker_info().ticker;
    let open = klines[index].time.as_u64();
    core.series
        .get_mut(&(ticker, Timeframe::H1))
        .unwrap()
        .checked = Some(open - 2 * HOUR);
    core.on_candles(
        ticker,
        Timeframe::H1,
        klines[..index].to_vec(),
        open + 5_000,
    )
}

#[test]
fn htf_conditions_fire_at_the_htf_close_and_only_once() {
    let paths = temp_paths("htf-close");
    let klines = candles();
    let index = find_12h_open(&klines, 2_100);
    let open = klines[index].time.as_u64();
    let mut core = core_with(
        &paths,
        vec![alert(
            "htf",
            indicator_kind("test.htf-bar", None),
            Frequency::EveryBar,
        )],
        0,
    );

    let fired = at_open_of(&mut core, &klines, index);
    let early: Vec<&Firing> = fired
        .iter()
        .filter(|firing| firing.fired.bar_time == Some(open))
        .collect();
    // "Flat bar" is true on the opening tick too, but reads the bar itself.
    assert_eq!(early.len(), 1, "{fired:?}");
    assert_eq!(early[0].fired.condition, "New HTF candle");
    assert!(!early[0].fired.missed);
    assert!(early[0].outgoing.body.contains("candle closed"));
    assert!(!claim(&paths, fired).is_empty());

    // The same bar closes an hour later: found again, not delivered again.
    let again = core.on_candles(
        ticker_info().ticker,
        Timeframe::H1,
        klines[index..=index].to_vec(),
        open + HOUR + 5_000,
    );
    assert!(
        again
            .iter()
            .any(|firing| firing.fired.condition == "New HTF candle"
                && firing.fired.bar_time == Some(open)),
        "{again:?}"
    );
    assert!(
        claim(&paths, again)
            .iter()
            .all(|firing| firing.fired.condition != "New HTF candle")
    );
}

#[test]
fn an_htf_close_before_the_start_is_labelled_missed() {
    let paths = temp_paths("htf-missed");
    let klines = candles();
    let index = find_12h_open(&klines, 2_100);
    let open = klines[index].time.as_u64();
    let started = open + 20 * 60_000;
    let mut core = core_with(
        &paths,
        vec![alert(
            "htf",
            indicator_kind("test.htf-bar", Some("htf_new")),
            Frequency::EveryBar,
        )],
        started,
    );
    let fired = core.on_candles(
        ticker_info().ticker,
        Timeframe::H1,
        klines[..index].to_vec(),
        started + 1_000,
    );
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].fired.bar_time, Some(open));
    assert!(fired[0].fired.missed);
}

#[test]
fn bars_that_end_no_htf_candle_are_not_previewed() {
    let paths = temp_paths("htf-between");
    let klines = candles();
    let index = find_12h_open(&klines, 2_100) + 5;
    let mut core = core_with(
        &paths,
        vec![alert(
            "htf",
            indicator_kind("test.htf-bar", Some("htf_new")),
            Frequency::EveryBar,
        )],
        0,
    );
    assert!(at_open_of(&mut core, &klines, index).is_empty());
}

/// Firing early is only right if the bar never changes its mind: over the
/// recorded candles, every `htf_` alert of Roman Setup reads the same on the
/// opening tick of a 12H candle as on that bar once it closed.
#[test]
fn roman_htf_alerts_are_final_on_the_opening_tick() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let roman = headless::compile(&root.join("indicators/roman/roman-setup.ind")).unwrap();
    let config = headless::indicator_config(&roman, &[]).unwrap();
    let plots: Vec<String> = headless::alert_plots(&roman)
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| id.starts_with(headless::HTF_PLOT_PREFIX))
        .collect();
    assert_eq!(plots.len(), 4);

    let info = ticker_info();
    let klines = candles();
    let mut instance = roman.instantiate(config.clone()).unwrap();
    let mut ticks: HashMap<String, usize> = HashMap::new();
    let mut closes = 0;
    let mut early = None;
    for (index, kline) in klines.iter().enumerate() {
        let closed = instance
            .evaluate_closed(headless::frame(index, kline, info))
            .unwrap();
        if let Some(tick) = early.take() {
            closes += 1;
            for id in &plots {
                assert_eq!(is_true(&tick, id), is_true(&closed, id), "{id} bar {index}");
                *ticks.entry(id.clone()).or_default() += usize::from(is_true(&tick, id));
            }
        } else {
            // Never true away from a 12H close, so nothing is reported late.
            assert!(index == 0 || plots.iter().all(|id| !is_true(&closed, id)));
        }
        let next_open = kline.time.as_u64() as i64 + HOUR as i64;
        if headless::htf_candle_closes_at(&roman, &config, next_open) {
            let close = kline.close.to_f64();
            let mut tick = headless::frame(index + 1, kline, info);
            tick.time = next_open;
            tick.chart.open = Some(close);
            tick.chart.high = Some(close);
            tick.chart.low = Some(close);
            tick.chart.volume = Some(0.0);
            early = Some(instance.preview_open(tick).unwrap());
        }
    }
    assert!(closes > 300, "{closes}");
    assert!(
        plots.iter().all(|id| ticks[id] > 0),
        "every alert fired at least once: {ticks:?}"
    );
}

/// Roman Setup's bias flip reaches the user at the 12H close.
#[test]
fn a_roman_bias_flip_fires_at_the_12h_close() {
    let paths = temp_paths("roman-flip");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let script = root.join("indicators/roman/roman-setup.ind");
    std::fs::copy(
        &script,
        paths.indicator_folders[0].join("test/roman-setup.ind"),
    )
    .unwrap();
    let klines = candles();
    let roman = headless::compile(&script).unwrap();
    let config = headless::indicator_config(&roman, &[]).unwrap();
    let mut flip = None;
    headless::run_closed(&roman, &config, ticker_info(), &klines, |index, output| {
        if index > 2_500 && flip.is_none() && is_true(output, "htf_bias_bullish") {
            flip = Some(index);
        }
    })
    .unwrap();
    let flip = flip.unwrap();
    let mut core = core_with(
        &paths,
        vec![alert(
            "flip",
            indicator_kind("roman.roman-setup", Some("htf_bias_bullish")),
            Frequency::Once,
        )],
        0,
    );
    let fired = at_open_of(&mut core, &klines, flip);
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].fired.bar_time, Some(klines[flip].time.as_u64()));
    assert_eq!(fired[0].outgoing.summary, "BTCUSDT 1h: HTF bias -> Bullish");
    // `once`: off right away, so the bar's close can't fire it again.
    assert!(!core.store().get("flip").unwrap().enabled);
}
