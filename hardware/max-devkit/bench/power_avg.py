#!/usr/bin/env python3
"""Average watts from a USB-C meter log between two epoch times.

Usage: power_avg.py LOG.csv START_EPOCH END_EPOCH
LOG.csv has a header with a time column (time/timestamp, epoch seconds or ISO 8601)
and a watts column (watts/power/W). Prints the time-weighted average, or "null".
"""
import csv
import sys
from datetime import datetime


def parse_time(s):
    s = s.strip()
    try:
        return float(s)
    except ValueError:
        return datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp()


def main():
    path, start, end = sys.argv[1], float(sys.argv[2]), float(sys.argv[3])
    with open(path, newline="") as f:
        rows = list(csv.DictReader(f))
    if not rows:
        print("null")
        return
    keys = {k.lower().strip(): k for k in rows[0]}
    tk = next((keys[k] for k in ("time", "timestamp", "t") if k in keys), None)
    wk = next((keys[k] for k in ("watts", "power", "w") if k in keys), None)
    if not tk or not wk:
        sys.exit("log needs a time column and a watts column")
    pts = sorted((parse_time(r[tk]), float(r[wk])) for r in rows if r[tk] and r[wk])
    pts = [p for p in pts if start <= p[0] <= end]
    if len(pts) < 2:
        print("null")
        return
    energy = sum((t2 - t1) * (w1 + w2) / 2 for (t1, w1), (t2, w2) in zip(pts, pts[1:]))
    print(round(energy / (pts[-1][0] - pts[0][0]), 4))


if __name__ == "__main__":
    main()
