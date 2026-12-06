#!/usr/bin/env python3
"""Rebuilds src/mcp/routine/history/btc_usd_weekly.csv, the BTC price
history that `btc_cycle` compares the current cycle with.

Source: Bitstamp BTC/USD daily candles (public API, no key), from the first
full UTC week (Monday 2011-09-05) to the week of the 2024-04-20 halving, the
end of the last completed cycle. Weeks open on Monday 00:00 UTC, like OKX's
1Wutc candles. high_day and low_day are the day of the week (0 = Monday) the
week's high and low were made, so cycle dates stay exact to the day.

Usage: python3 scripts/btc-history.py [output.csv]
"""

import csv
import datetime as dt
import json
import sys
import urllib.request

URL = "https://www.bitstamp.net/api/v2/ohlc/btcusd/?step=86400&limit=1000&start={start}"
FIRST_WEEK = dt.date(2011, 9, 5)
# The week after the 2024-04-20 halving: weeks before it are written.
END_WEEK = dt.date(2024, 4, 22)
DAY = 86400


def days():
    start = int(dt.datetime(2011, 9, 1, tzinfo=dt.timezone.utc).timestamp())
    end = int(dt.datetime.combine(END_WEEK, dt.time(), dt.timezone.utc).timestamp())
    rows = {}
    while start < end:
        request = urllib.request.Request(URL.format(start=start), headers={"User-Agent": "orbit-tape"})
        with urllib.request.urlopen(request, timeout=30) as response:
            batch = json.load(response)["data"]["ohlc"]
        if not batch:
            break
        for row in batch:
            rows[int(row["timestamp"])] = row
        start = int(batch[-1]["timestamp"]) + DAY
    return rows


def weeks(rows):
    out = []
    week = FIRST_WEEK
    while week < END_WEEK:
        bars = []
        for offset in range(7):
            day = week + dt.timedelta(days=offset)
            stamp = int(dt.datetime.combine(day, dt.time(), dt.timezone.utc).timestamp())
            if stamp not in rows:
                sys.exit(f"missing day {day}")
            bars.append(rows[stamp])
        highs = [float(bar["high"]) for bar in bars]
        lows = [float(bar["low"]) for bar in bars]
        high_day = highs.index(max(highs))
        low_day = lows.index(min(lows))
        out.append(
            [
                week.isoformat(),
                bars[0]["open"],
                bars[high_day]["high"],
                bars[low_day]["low"],
                bars[-1]["close"],
                high_day,
                low_day,
            ]
        )
        week += dt.timedelta(days=7)
    return out


def main():
    path = sys.argv[1] if len(sys.argv) > 1 else "src/mcp/routine/history/btc_usd_weekly.csv"
    rows = weeks(days())
    with open(path, "w", newline="", encoding="utf-8") as file:
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow(["week", "open", "high", "low", "close", "high_day", "low_day"])
        for row in rows:
            writer.writerow(row)
    print(f"{len(rows)} weeks written to {path}")


if __name__ == "__main__":
    main()
