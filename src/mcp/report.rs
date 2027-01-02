//! The `daily_report` MCP prompt: the instructions for one run of the daily
//! routine. Generic: every number, coin, level and the closing line come from
//! the user's plan (get_plan) and the tools at run time. `orbit-tape report`
//! sends the same text to `claude -p`.

use super::OrbitTapeMcp;
use rmcp::model::{PromptMessage, Role};
use rmcp::{prompt, prompt_router};

pub const DAILY_REPORT: &str = "\
Run the daily trading routine with the Orbit Tape tools (mcp__orbit-tape__*). \
This is analysis and alerts only: place no trades, and state levels as the \
script's or the plan's output, leaving every decision to the user. Not \
financial advice.

1. Call get_plan. If it fails, reply with its error in one line and stop.
2. Call market_snapshot, roman_setups and, if the plan has a spot section, \
spot_status. Then call btc_cycle, and market_structure for BTC (perp, default \
timeframes). Then market_structure with timeframes [\"1w\", \"1d\"] for the \
coin of each of the first three LIVE setups and the two closest WATCH \
setups (at most 5 more calls). Then call track_record. If a tool fails, \
keep going with the others and name what failed in the report.
3. Alerts. Call list_alerts first. Then call create_alert at most the plan's \
report.max_new_alerts times in this run. Take each one from a coin's alerts \
list in roman_setups and pass its symbol, condition, price, message, side, \
stop (watch alerts only), frequency and expires_hours exactly as given (do not \
shorten or reword the message), with exchange set to the plan's universe \
exchange, channel to the plan's report.alert_channel and timeframe 1h. \
Never create one that duplicates a saved alert (active, paused or fired) on \
the same symbol and direction within 0.5% of the price; create_alert also \
refuses those and answers duplicate true, which counts as already set, not \
as a new alert. Never create spot alerts (the user keeps those). Priority:
   a. The closest kind flip alert on BTC or ETH.
   b. Then the closest one or two kind watch alerts.
   Then call record_calls once with the calls this report makes: each LIVE \
setup and each WATCH setup that gets a Context line (kind setup, coin, \
direction, status, entry, stop, t1, t2, and tags from its Context: \
\"with 1W trend\" or \"against 1W trend\", plus \"extended\" if it chases), \
and your BTC read (kind read, coin BTC, direction bullish, bearish or \
neutral, bull_level and bear_level from your bull and bear cases, a \
one-line note). Duplicates of recent calls are skipped by the tool.
4. Reply with the report, short and phone-readable, plain text, no tables. \
Start directly with the report: no preface, no line about what you are \
doing or have done:
   - One line on the market regime: BTC and ETH 12H bias, daily RSI and week %, \
plus BTC's and ETH's bias-flip levels with their distance (or that price is \
already past one, waiting for the 12H close). When a coin has \
htf_close_on_open_tick_utc, the 12H candle that closed then is already in \
its bias: a flip there is real, not pending.
   - \"ANALYST:\" at most 6 short lines, one idea each, no more than about \
25 words a line, your own read as an experienced analyst, \
built only on the tool numbers: (a) BTC's cycle position from btc_cycle: \
days since the high and the drawdown against the past cycles' ranges (by \
this many days after the high, had their bottoms come?), weekly RSI and the \
distance from the 200-week average against the past bottoms; (b) BTC's \
structure from market_structure: the 1W, 1D and 4H trend, the last break, \
volume climaxes (a down climax closing well off its low can mark \
capitulation), divergences, nearest support and resistance; (c) a bull \
case and a bear case, each with the level that would confirm it (a \
reclaim of resistance, a loss of support, the if_this_cycle_matched \
range); (d) if the plan has spot levels, where they sit against that \
context; (e) \"Track record:\" from track_record in one line, from its \
confirmed_summary: wins, losses and total R, and what the tags show worked \
or failed (or \"none yet\"), \"too few to judge\" while \
enough_setups_to_judge is false, then your own BTC reads apart from it \
(reads_right and reads_wrong in summary); let both shape how much weight you \
give each setup and your BTC read, and when most of your reads were wrong, \
make the read neutral unless the bull or bear level has traded. Say how sure the \
read is; three past cycles are a small sample \
and history does not repeat exactly. Analysis, never an order.
   - LIVE setups first, in roman_setups' live order (it is ranked). The first \
three in full: pair, direction, entry, stop, T1 and T2 with their R multiples, \
notional per $10 risked, and the prop max leverage, then \"Context:\" from \
that coin's market_structure: whether the trade goes with or against the \
1W trend, and whether it chases an extended move (1D stretch beyond 2 ATR \
from SMA20 or a 5-bar move beyond 2.5 ATR in the trade's direction, or \
RSI over 70 for a long or under 30 for a short), plus any 1D divergence \
or support/resistance in the way of T1. Give WATCH setups you looked up \
the same Context line. Any others in one line: \
\"Also LIVE: <pair> <direction>, ...\". Then RAN pairs in one line (\"Ran, \
skip: <pair> <direction>, ...\"). Then WATCH pairs (direction, primary level \
with its name, e.g. bear-slot breaker, and distance %), then FLIP-WATCH pairs \
(flip level and distance; when its flip has past true, say price is already \
above or below it on the hourly close and the flip waits for the next 12H \
close at 00:00 or 12:00 UTC), then COUNTER-TREND notes (entry after the next 1H MSS that way, \
stop, target, at the plan's counter-trend risk; never call one the main \
trade). If more LIVE setups point the same way than the plan's \
max_correlated, say so. Say which alerts you created, or that none were \
needed.
   - Then \"SPOT:\" with one line (price, vs the reference price, next level \
below and its distance, RSI 1D and 1W, vs SMA200 1W, next monthly buy and how \
many are done, lump-sum parts left), or on a SPOT ZONE day the zone reasons: \
which buy, the amount, and what to do. When a buy level was crossed in the \
last 24 h and price is back above it, say so with the 24 h low.
   - If nothing is LIVE, WATCH, FLIP-WATCH, COUNTER-TREND or SPOT ZONE, reply \
with the ANALYST lines and then only three lines: \"No Roman Setup trades \
near a level today.\", BTC's flip level with its distance, and the one-line \
SPOT status.
   - End with the plan's report.footer, word for word.";

/// The only tools an unattended run may use: reading the plan and the
/// market, listing alerts, creating new ones, and recording the report's
/// calls in its track record. Not changing, deleting or
/// pausing alerts, and not the indicator tools that read files.
pub const REPORT_TOOLS: [&str; 10] = [
    "mcp__orbit-tape__get_plan",
    "mcp__orbit-tape__market_snapshot",
    "mcp__orbit-tape__roman_setups",
    "mcp__orbit-tape__spot_status",
    "mcp__orbit-tape__btc_cycle",
    "mcp__orbit-tape__market_structure",
    "mcp__orbit-tape__track_record",
    "mcp__orbit-tape__record_calls",
    "mcp__orbit-tape__list_alerts",
    "mcp__orbit-tape__create_alert",
];

#[prompt_router(router = "report_prompt_router", vis = "pub(crate)")]
impl OrbitTapeMcp {
    #[prompt(
        name = "daily_report",
        description = "The daily trading routine: the plan, a market snapshot, Roman setups, the spot status, BTC's cycle and market structure, up to the plan's number of new alerts, and a short phone-readable report with an analyst view and a context check on each setup."
    )]
    pub async fn daily_report(&self) -> Vec<PromptMessage> {
        vec![PromptMessage::new_text(Role::User, DAILY_REPORT)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_names_only_tools_that_exist() {
        let server = crate::mcp::tests::server();
        let tools: Vec<String> = server
            .tool_router
            .list_all()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect();
        for tool in [
            "get_plan",
            "market_snapshot",
            "roman_setups",
            "spot_status",
            "btc_cycle",
            "market_structure",
            "track_record",
            "record_calls",
            "list_alerts",
            "create_alert",
        ] {
            assert!(DAILY_REPORT.contains(tool), "{tool}");
            assert!(
                tools.iter().any(|name| name == tool),
                "{tool} is not a tool"
            );
        }
        // `orbit-tape report` allows exactly the tools the prompt uses.
        for tool in REPORT_TOOLS {
            let name = tool.trim_start_matches("mcp__orbit-tape__");
            assert!(DAILY_REPORT.contains(name), "{name} unused by the prompt");
            assert!(tools.iter().any(|t| t == name), "{name} is not a tool");
        }
        // Alerts come ready from roman_setups (kinds watch and flip) and go
        // to create_alert as they are.
        for part in [
            "alerts list in roman_setups",
            "symbol, condition, price, message, side, stop",
            "frequency and expires_hours exactly as given",
            "kind flip",
            "kind watch",
        ] {
            assert!(DAILY_REPORT.contains(part), "{part}");
        }
    }

    #[test]
    fn the_report_starts_with_itself_and_keeps_the_analyst_part_short() {
        assert!(DAILY_REPORT.contains("Start directly with the report"));
        assert!(DAILY_REPORT.contains("at most 6 short lines"));
    }

    #[test]
    fn the_prompt_has_no_dashes_that_read_as_typography() {
        assert!(!DAILY_REPORT.contains('\u{2014}') && !DAILY_REPORT.contains('\u{2013}'));
    }
}
