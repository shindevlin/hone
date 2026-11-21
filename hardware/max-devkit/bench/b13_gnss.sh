#!/usr/bin/env bash
# B13: GNSS fix time and position spread through gpsd (ZED-F9P on USB or UART).
# For a cold-start time, cold-start the receiver in u-center first, then run this at once.
# OSNMA status is read in u-center (UBX-SEC-OSNMA) for now and noted by hand.
#   bench/b13_gnss.sh [SECONDS=600]
# Pass: 3D fix within 60 s, and outdoors a horizontal spread (2 sigma) within 5 m.
. "$(dirname "$0")/lib.sh"
parse_common "$@"
DUR=${ARGS[0]:-600}
command -v gpspipe >/dev/null || { echo "gpspipe missing (gpsd-clients)" >&2; exit 1; }
RAW="$RESULTS_DIR/b13_tpv-$(date -u +%Y%m%dT%H%M%SZ).jsonl"

start=$(now)
timeout "$DUR" gpspipe -w 2>/dev/null | grep '"class":"TPV"' >"$RAW" || true

fields=$(python3 - "$RAW" "$start" "$DUR" <<'EOF'
import json, math, os, sys
from datetime import datetime
raw, start = sys.argv[1], float(sys.argv[2])
fixes = []
for line in open(raw):
    try:
        t = json.loads(line)
    except ValueError:
        continue
    if t.get("mode", 0) >= 3 and "lat" in t and "time" in t:
        ts = datetime.fromisoformat(t["time"].replace("Z", "+00:00")).timestamp()
        fixes.append((ts, t["lat"], t["lon"], t.get("altHAE", t.get("alt"))))
ttff = round(fixes[0][0] - start, 1) if fixes else None
spread = None
if len(fixes) > 10:
    lat0 = sum(f[1] for f in fixes) / len(fixes)
    lon0 = sum(f[2] for f in fixes) / len(fixes)
    m_lat, m_lon = 111320.0, 111320.0 * math.cos(math.radians(lat0))
    d = [math.hypot((f[1] - lat0) * m_lat, (f[2] - lon0) * m_lon) for f in fixes]
    spread = round(2 * math.sqrt(sum(x * x for x in d) / len(d)), 2)
print(json.dumps({
    "seconds": int(sys.argv[3]), "fixes": len(fixes), "ttff_s": ttff,
    "horizontal_spread_2sigma_m": spread, "tpv_log": os.path.basename(raw),
    "osnma": "read in u-center and note here",
    "pass": ttff is not None and ttff <= 60 and spread is not None and spread <= 5,
    "pass_rule": "3D fix within 60 s and 2-sigma horizontal spread <= 5 m (outdoors)",
}))
EOF
)
write_result b13_gnss "$fields"
