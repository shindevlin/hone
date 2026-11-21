#!/usr/bin/env bash
# B12: LTE data per day. Counts bytes on the modem's network interface while the
# normal record flow runs (start hone-relay with the spec's LTE rules first).
#   bench/b12_lte_bytes.sh [IFACE=wwan0] [SECONDS=86400] [RECORDS_PER_DAY=1000]
# Pass: <= 0.5 MB a day at 1,000 records a day.
. "$(dirname "$0")/lib.sh"
parse_common "$@"
IFACE=${ARGS[0]:-wwan0}
DUR=${ARGS[1]:-86400}
RPD=${ARGS[2]:-1000}
S=/sys/class/net/$IFACE/statistics
[[ -r $S/rx_bytes ]] || { echo "no interface $IFACE (mmcli -L, ip link)" >&2; exit 1; }

rx0=$(<"$S/rx_bytes") tx0=$(<"$S/tx_bytes")
sleep "$DUR"
rx1=$(<"$S/rx_bytes") tx1=$(<"$S/tx_bytes")

fields=$(python3 - <<EOF
import json
total = ($rx1 - $rx0) + ($tx1 - $tx0)
per_day_mb = total / 1e6 * 86400 / $DUR
print(json.dumps({
    "iface": "$IFACE", "seconds": $DUR, "records_per_day": $RPD,
    "rx_bytes": $rx1 - $rx0, "tx_bytes": $tx1 - $tx0,
    "mb_per_day": round(per_day_mb, 3), "mb_per_month": round(per_day_mb * 30, 1),
    "pass": per_day_mb <= 0.5,
    "pass_rule": "<= 0.5 MB a day at 1,000 records a day",
}))
EOF
)
write_result b12_lte_bytes "$fields"
