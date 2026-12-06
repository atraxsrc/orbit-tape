//! Market structure of one coin on one timeframe, from closed candles:
//! swing highs and lows, the trend they make (higher highs and higher lows,
//! or lower), the last break of structure, the current range, volatility,
//! how stretched price is, volume climaxes, RSI divergences at the swings,
//! and support and resistance from clustered swings. Independent of any
//! indicator script. Numbers only: what they mean is for the reader.

use super::math;
use serde::Serialize;

pub const RSI_LENGTH: usize = 14;
pub const ATR_LENGTH: usize = 14;
const MA_LENGTH: usize = 20;
const VOLUME_LENGTH: usize = 20;
/// A volume climax: this many times the previous bars' average volume...
const CLIMAX_VOLUME_X: f64 = 2.5;
/// ...and a range of at least this many ATRs.
const CLIMAX_RANGE_ATR: f64 = 1.5;
/// Climaxes and divergences are looked for in the last this many bars.
const RECENT_BARS: usize = 30;
/// Bars ranked for the ATR percentile.
const ATR_RANK_BARS: usize = 100;
/// Swings within this many ATRs of each other form one level.
const CLUSTER_ATR: f64 = 0.5;
const LEVELS_EACH_SIDE: usize = 3;
const SWINGS_SHOWN: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    pub time: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    High,
    Low,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Swing {
    #[serde(skip)]
    pub index: usize,
    pub time: i64,
    pub side: Side,
    pub price: f64,
    /// HH or LH for highs, HL or LL for lows, against the swing before;
    /// None for the first of its side.
    pub label: Option<&'static str>,
    pub rsi: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Break {
    /// "up": a close above the last swing high; "down": below the last
    /// swing low.
    pub direction: &'static str,
    pub level: f64,
    pub time: i64,
    pub bars_ago: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Range {
    pub high: f64,
    pub low: f64,
    /// Where the close sits in it: 0 at the low, 100 at the high (can be
    /// outside 0-100 after a break).
    pub position_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Volatility {
    pub atr: f64,
    pub atr_pct: f64,
    /// Rank of the ATR among the last 100 bars' ATRs: 0 the quietest,
    /// 100 the widest.
    pub atr_percentile: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stretch {
    pub rsi: Option<f64>,
    /// (close - SMA20) / ATR.
    pub vs_sma20_atr: Option<f64>,
    /// Close vs the close 5 bars before, in ATRs.
    pub move_5_bars_atr: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Climax {
    pub time: i64,
    pub bars_ago: usize,
    /// "down" (close under open) or "up".
    pub candle: &'static str,
    /// Volume vs the 20 bars before.
    pub volume_x: f64,
    pub range_atr: f64,
    /// Where it closed in its own range: 0 at the low, 100 at the high.
    pub close_in_range_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Divergence {
    /// "bullish": a lower low with a higher RSI low; "bearish": a higher
    /// high with a lower RSI high.
    pub kind: &'static str,
    pub from_time: i64,
    pub to_time: i64,
    pub price: [f64; 2],
    pub rsi: [f64; 2],
    pub bars_ago: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Level {
    pub price: f64,
    pub touches: usize,
    pub last_time: i64,
    pub distance_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Frame {
    pub bars: usize,
    pub close: f64,
    pub time: i64,
    /// `swing_trend`, unless the close is already past the last swing:
    /// "down" below the last swing low, "up" above the last swing high.
    pub trend: &'static str,
    /// From the last two swing highs and lows: "up" (higher high and
    /// higher low), "down" (lower high and lower low), "range" (mixed) or
    /// "unclear" (too few swings). Swings need bars after them to be
    /// confirmed, so this lags a fast move.
    pub swing_trend: &'static str,
    /// "above the last swing high", "below the last swing low" or "inside".
    pub close_vs_swings: &'static str,
    pub last_break: Option<Break>,
    pub swings: Vec<Swing>,
    pub range: Option<Range>,
    pub volatility: Option<Volatility>,
    pub stretch: Stretch,
    pub volume_climaxes: Vec<Climax>,
    pub divergences: Vec<Divergence>,
    pub support: Vec<Level>,
    pub resistance: Vec<Level>,
    pub period_high: f64,
    pub period_low: f64,
}

/// Swing highs and lows: a bar whose high (low) is above (below) the
/// `width` bars before it and not exceeded by the `width` bars after it.
pub fn swings(bars: &[Bar], width: usize, rsi: &[Option<f64>]) -> Vec<Swing> {
    let mut out: Vec<Swing> = Vec::new();
    if width == 0 || bars.len() <= 2 * width {
        return out;
    }
    for index in width..bars.len() - width {
        let before = &bars[index - width..index];
        let after = &bars[index + 1..=index + width];
        let bar = bars[index];
        if before.iter().all(|b| b.high < bar.high) && after.iter().all(|b| b.high <= bar.high) {
            out.push(swing(&out, index, bar.time, Side::High, bar.high, rsi));
        }
        if before.iter().all(|b| b.low > bar.low) && after.iter().all(|b| b.low >= bar.low) {
            out.push(swing(&out, index, bar.time, Side::Low, bar.low, rsi));
        }
    }
    out
}

fn swing(
    before: &[Swing],
    index: usize,
    time: i64,
    side: Side,
    price: f64,
    rsi: &[Option<f64>],
) -> Swing {
    let previous = before.iter().rev().find(|swing| swing.side == side);
    let label = previous.map(|previous| match (side, price > previous.price) {
        (Side::High, true) => "HH",
        (Side::High, false) => "LH",
        (Side::Low, true) => "HL",
        (Side::Low, false) => "LL",
    });
    Swing {
        index,
        time,
        side,
        price,
        label,
        rsi: rsi.get(index).copied().flatten(),
    }
}

fn last_two(swings: &[Swing], side: Side) -> Option<(&Swing, &Swing)> {
    let mut of_side = swings.iter().rev().filter(|swing| swing.side == side);
    let newer = of_side.next()?;
    let older = of_side.next()?;
    Some((older, newer))
}

fn trend(swings: &[Swing]) -> &'static str {
    match (last_two(swings, Side::High), last_two(swings, Side::Low)) {
        (Some((h0, h1)), Some((l0, l1))) => match (h1.price > h0.price, l1.price > l0.price) {
            (true, true) => "up",
            (false, false) => "down",
            _ => "range",
        },
        _ => "unclear",
    }
}

/// The newest close beyond the swing high or low that stood before it.
fn last_break(bars: &[Bar], swings: &[Swing], width: usize) -> Option<Break> {
    let last = bars.len() - 1;
    (0..bars.len()).rev().find_map(|index| {
        // Swings confirmed by this bar: their right side closed before it.
        let confirmed = |side: Side| {
            swings
                .iter()
                .rev()
                .find(|swing| swing.side == side && swing.index + width < index)
        };
        let close = bars[index].close;
        let previous_close = bars[index.checked_sub(1)?].close;
        if let Some(high) = confirmed(Side::High)
            && close > high.price
            && previous_close <= high.price
        {
            return Some(Break {
                direction: "up",
                level: high.price,
                time: bars[index].time,
                bars_ago: last - index,
            });
        }
        if let Some(low) = confirmed(Side::Low)
            && close < low.price
            && previous_close >= low.price
        {
            return Some(Break {
                direction: "down",
                level: low.price,
                time: bars[index].time,
                bars_ago: last - index,
            });
        }
        None
    })
}

fn atr_series(bars: &[Bar], length: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; bars.len()];
    if length == 0 || bars.len() < length {
        return out;
    }
    let ranges: Vec<f64> = bars
        .iter()
        .enumerate()
        .map(
            |(index, bar)| match index.checked_sub(1).map(|i| bars[i].close) {
                None => bar.high - bar.low,
                Some(previous) => (bar.high - bar.low)
                    .max((bar.high - previous).abs())
                    .max((bar.low - previous).abs()),
            },
        )
        .collect();
    let mut average = ranges[..length].iter().sum::<f64>() / length as f64;
    out[length - 1] = Some(average);
    for index in length..bars.len() {
        average = (average * (length - 1) as f64 + ranges[index]) / length as f64;
        out[index] = Some(average);
    }
    out
}

fn divergences(swings: &[Swing], last: usize) -> Vec<Divergence> {
    let mut out = Vec::new();
    for side in [Side::Low, Side::High] {
        let Some((older, newer)) = last_two(swings, side) else {
            continue;
        };
        let (Some(rsi0), Some(rsi1)) = (older.rsi, newer.rsi) else {
            continue;
        };
        if last - newer.index > RECENT_BARS {
            continue;
        }
        let kind = match side {
            Side::Low if newer.price < older.price && rsi1 > rsi0 => "bullish",
            Side::High if newer.price > older.price && rsi1 < rsi0 => "bearish",
            _ => continue,
        };
        out.push(Divergence {
            kind,
            from_time: older.time,
            to_time: newer.time,
            price: [older.price, newer.price],
            rsi: [rsi0, rsi1],
            bars_ago: last - newer.index,
        });
    }
    out
}

/// Swings grouped into levels: each group's swings lie within `tolerance`
/// of the group's first (sorted) price; the level is their average.
fn levels(swings: &[Swing], tolerance: f64, close: f64) -> (Vec<Level>, Vec<Level>) {
    let mut sorted: Vec<&Swing> = swings.iter().collect();
    sorted.sort_by(|a, b| a.price.total_cmp(&b.price));
    let mut groups: Vec<Vec<&Swing>> = Vec::new();
    for swing in sorted {
        match groups.last_mut() {
            Some(group) if swing.price - group[0].price <= tolerance => group.push(swing),
            _ => groups.push(vec![swing]),
        }
    }
    let all: Vec<Level> = groups
        .iter()
        .map(|group| {
            let price = group.iter().map(|s| s.price).sum::<f64>() / group.len() as f64;
            Level {
                price,
                touches: group.len(),
                last_time: group.iter().map(|s| s.time).max().unwrap_or_default(),
                distance_pct: (price - close) / close * 100.0,
            }
        })
        .collect();
    let mut support: Vec<Level> = all.iter().filter(|l| l.price < close).cloned().collect();
    support.sort_by(|a, b| b.price.total_cmp(&a.price));
    support.truncate(LEVELS_EACH_SIDE);
    let mut resistance: Vec<Level> = all.into_iter().filter(|l| l.price > close).collect();
    resistance.sort_by(|a, b| a.price.total_cmp(&b.price));
    resistance.truncate(LEVELS_EACH_SIDE);
    (support, resistance)
}

/// The structure of `bars` (closed, oldest first) with swings `width`
/// bars wide on each side.
pub fn analyze(bars: &[Bar], width: usize) -> Option<Frame> {
    let last_bar = *bars.last()?;
    let last = bars.len() - 1;
    let closes: Vec<f64> = bars.iter().map(|bar| bar.close).collect();
    let rsi = math::rsi_series(&closes, RSI_LENGTH);
    let atr = atr_series(bars, ATR_LENGTH);
    let swings = swings(bars, width, &rsi);
    let close = last_bar.close;
    let current_atr = atr[last];

    let range = match (
        swings.iter().rev().find(|s| s.side == Side::High),
        swings.iter().rev().find(|s| s.side == Side::Low),
    ) {
        (Some(high), Some(low)) if high.price > low.price => Some(Range {
            high: high.price,
            low: low.price,
            position_pct: (close - low.price) / (high.price - low.price) * 100.0,
        }),
        _ => None,
    };
    let volatility = current_atr.map(|value| {
        let recent: Vec<f64> = atr[bars.len().saturating_sub(ATR_RANK_BARS)..]
            .iter()
            .flatten()
            .copied()
            .collect();
        let below = recent.iter().filter(|&&other| other < value).count();
        Volatility {
            atr: value,
            atr_pct: value / close * 100.0,
            atr_percentile: (recent.len() > 1)
                .then(|| below as f64 / (recent.len() - 1) as f64 * 100.0),
        }
    });
    let stretch = Stretch {
        rsi: rsi[last],
        vs_sma20_atr: math::sma(&closes, MA_LENGTH)
            .zip(current_atr)
            .filter(|(_, atr)| *atr > 0.0)
            .map(|(sma, atr)| (close - sma) / atr),
        move_5_bars_atr: last
            .checked_sub(5)
            .zip(current_atr)
            .filter(|(_, atr)| *atr > 0.0)
            .map(|(before, atr)| (close - closes[before]) / atr),
    };
    let volume_climaxes = (bars.len().saturating_sub(RECENT_BARS).max(VOLUME_LENGTH)..bars.len())
        .filter_map(|index| {
            let bar = bars[index];
            let before = &bars[index - VOLUME_LENGTH..index];
            let average = before.iter().map(|b| b.volume).sum::<f64>() / VOLUME_LENGTH as f64;
            let atr = atr[index.checked_sub(1)?]?;
            let range = bar.high - bar.low;
            let volume_x = bar.volume / average;
            (average > 0.0
                && atr > 0.0
                && volume_x >= CLIMAX_VOLUME_X
                && range / atr >= CLIMAX_RANGE_ATR)
                .then(|| Climax {
                    time: bar.time,
                    bars_ago: last - index,
                    candle: if bar.close < bar.open { "down" } else { "up" },
                    volume_x,
                    range_atr: range / atr,
                    close_in_range_pct: if range > 0.0 {
                        (bar.close - bar.low) / range * 100.0
                    } else {
                        50.0
                    },
                })
        })
        .collect();
    let (support, resistance) = current_atr
        .map(|atr| levels(&swings, atr * CLUSTER_ATR, close))
        .unwrap_or_default();
    let swing_trend = trend(&swings);
    let last_high = swings
        .iter()
        .rev()
        .find(|s| s.side == Side::High)
        .map(|s| s.price);
    let last_low = swings
        .iter()
        .rev()
        .find(|s| s.side == Side::Low)
        .map(|s| s.price);
    let (trend, close_vs_swings) = if last_low.is_some_and(|low| close < low) {
        ("down", "below the last swing low")
    } else if last_high.is_some_and(|high| close > high) {
        ("up", "above the last swing high")
    } else {
        (swing_trend, "inside")
    };
    let shown = swings.len().saturating_sub(SWINGS_SHOWN);
    Some(Frame {
        bars: bars.len(),
        close,
        time: last_bar.time,
        trend,
        swing_trend,
        close_vs_swings,
        last_break: last_break(bars, &swings, width),
        divergences: divergences(&swings, last),
        swings: swings[shown..].to_vec(),
        range,
        volatility,
        stretch,
        volume_climaxes,
        support,
        resistance,
        period_high: bars.iter().map(|b| b.high).fold(f64::MIN, f64::max),
        period_low: bars.iter().map(|b| b.low).fold(f64::MAX, f64::min),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(time: i64, close: f64) -> Bar {
        Bar {
            time,
            open: close,
            high: close + 1.0,
            low: close - 1.0,
            close,
            volume: 100.0,
        }
    }

    /// A zigzag: legs of `leg` bars between the given turning closes.
    fn zigzag(turns: &[f64], leg: usize) -> Vec<Bar> {
        let mut closes = Vec::new();
        for pair in turns.windows(2) {
            for step in 0..leg {
                closes.push(pair[0] + (pair[1] - pair[0]) * step as f64 / leg as f64);
            }
        }
        closes.push(*turns.last().unwrap());
        closes
            .into_iter()
            .enumerate()
            .map(|(i, close)| bar(i as i64, close))
            .collect()
    }

    #[test]
    fn higher_highs_and_lows_are_an_uptrend() {
        let bars = zigzag(&[100.0, 120.0, 110.0, 130.0, 120.0, 140.0, 135.0], 5);
        let frame = analyze(&bars, 2).unwrap();
        assert_eq!(frame.trend, "up");
        let labels: Vec<_> = frame.swings.iter().filter_map(|s| s.label).collect();
        assert!(
            labels.iter().all(|label| ["HH", "HL"].contains(label)),
            "{labels:?}"
        );
        let up = frame.last_break.unwrap();
        assert_eq!(up.direction, "up");
        assert_eq!(up.level, 131.0);
    }

    #[test]
    fn lower_highs_and_lows_are_a_downtrend_with_a_break_down() {
        let bars = zigzag(&[140.0, 120.0, 130.0, 110.0, 120.0, 100.0, 105.0], 5);
        let frame = analyze(&bars, 2).unwrap();
        assert_eq!(frame.trend, "down");
        assert_eq!(frame.last_break.unwrap().direction, "down");
        // Support is under the close, resistance over it, nearest first.
        assert!(frame.support.iter().all(|l| l.price < frame.close));
        assert!(frame.resistance.windows(2).all(|w| w[0].price < w[1].price));
        // The broken swing low at 109 is now the nearest resistance.
        assert_eq!(frame.resistance[0].price, 109.0);
        let range = frame.range.unwrap();
        assert_eq!((range.high, range.low), (121.0, 99.0));
    }

    #[test]
    fn a_close_under_the_last_higher_low_overrides_the_uptrend() {
        let bars = zigzag(&[100.0, 120.0, 110.0, 130.0, 120.0, 140.0, 105.0], 5);
        let frame = analyze(&bars, 2).unwrap();
        assert_eq!(frame.swing_trend, "up");
        assert_eq!(frame.trend, "down");
        assert_eq!(frame.close_vs_swings, "below the last swing low");
    }

    #[test]
    fn mixed_swings_are_a_range_and_few_are_unclear() {
        let bars = zigzag(&[100.0, 120.0, 105.0, 118.0, 108.0, 112.0], 5);
        assert_eq!(analyze(&bars, 2).unwrap().trend, "range");
        let bars = zigzag(&[100.0, 120.0, 110.0], 5);
        assert_eq!(analyze(&bars, 2).unwrap().trend, "unclear");
    }

    #[test]
    fn equal_swings_cluster_into_one_level() {
        let bars = zigzag(&[100.0, 120.0, 100.2, 120.1, 99.9, 119.9, 110.0], 5);
        let frame = analyze(&bars, 2).unwrap();
        let support = &frame.support[0];
        assert_eq!(support.touches, 2);
        assert!((support.price - 99.05).abs() < 1e-9, "{}", support.price);
        assert_eq!(frame.resistance[0].touches, 3);
    }

    #[test]
    fn a_lower_low_with_a_higher_rsi_low_is_a_bullish_divergence() {
        // A long fall to 80, a bounce, then a slow drift to a slightly
        // lower low: weaker selling, higher RSI.
        let mut closes: Vec<f64> = (0..20).map(|i| 120.0 - i as f64 * 2.0).collect();
        closes.extend((1..=6).map(|i| 82.0 + i as f64 * 2.0));
        closes.extend((1..=16).map(|i| 94.0 - i as f64 * 0.95));
        closes.extend((1..=4).map(|i| 78.8 + i as f64 * 1.5));
        let bars: Vec<Bar> = closes
            .iter()
            .enumerate()
            .map(|(i, &c)| bar(i as i64, c))
            .collect();
        let frame = analyze(&bars, 3).unwrap();
        let divergence = frame
            .divergences
            .iter()
            .find(|d| d.kind == "bullish")
            .unwrap();
        assert!(divergence.price[1] < divergence.price[0]);
        assert!(divergence.rsi[1] > divergence.rsi[0]);
    }

    #[test]
    fn a_wide_high_volume_bar_is_a_climax() {
        let mut bars: Vec<Bar> = (0..40).map(|i| bar(i, 100.0)).collect();
        bars[35] = Bar {
            time: 35,
            open: 100.0,
            high: 101.0,
            low: 90.0,
            close: 99.0,
            volume: 600.0,
        };
        let frame = analyze(&bars, 2).unwrap();
        let climax = &frame.volume_climaxes[0];
        assert_eq!(
            (climax.time, climax.candle, climax.bars_ago),
            (35, "down", 4)
        );
        assert!((climax.volume_x - 6.0).abs() < 1e-9);
        assert!((climax.close_in_range_pct - 81.818).abs() < 0.01);
    }

    #[test]
    fn stretch_and_volatility() {
        let bars: Vec<Bar> = (0..60).map(|i| bar(i, 100.0 + i as f64)).collect();
        let frame = analyze(&bars, 2).unwrap();
        // Steady 1-point steps: ATR 2 (high-low), 5 bars = 5 points.
        assert!((frame.stretch.move_5_bars_atr.unwrap() - 2.5).abs() < 1e-9);
        assert!(frame.stretch.vs_sma20_atr.unwrap() > 0.0);
        assert!(frame.volatility.unwrap().atr_percentile.is_some());
        assert!(analyze(&[], 2).is_none());
    }
}
