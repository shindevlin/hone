#!/usr/bin/env bash
# B1: power-off draw and cold-boot cost on the Pi 5 (CM5 stand-in).
# The CM5 has no suspend-to-RAM: Move mode powers it off and cold-boots it per batch.
# Each cycle: halt with the RTC alarm set, stay off SLEEP_S, wake, time the boot.
#   sudo bench/b1_cold_boot.sh start [CYCLES=5] [SLEEP_S=120]   arms cycle 1 and powers off
#   (the board wakes itself; a boot-time unit records each cycle and re-arms)
#   bench/b1_cold_boot.sh report [--meter-log meter.csv]         after the last cycle
# Needs POWER_OFF_ON_HALT=1 in the bootloader config (setup.sh sets it).
# Pass (provisional, see the bench plan): off <= 0.05 W, boot to multi-user <= 20 s.
# Boot energy (J) has no pass line: it feeds the B2 Move-mode budget.
. "$(dirname "$0")/lib.sh"
parse_common "$@"
STATE=/var/lib/hone-bench/b1.json
UNIT=/etc/systemd/system/hone-b1.service
SELF="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"

arm() { # cycles_left sleep_s
  jq --argjson left "$1" --argjson s "$2" --argjson halt "$(now)" \
     '.left = $left | .sleep_s = $s | .halt = $halt' "$STATE" >"$STATE.tmp" && mv "$STATE.tmp" "$STATE"
  sync
  echo 0 >/sys/class/rtc/rtc0/wakealarm
  echo "+$2" >/sys/class/rtc/rtc0/wakealarm
  systemctl halt
}

case "${ARGS[0]:-}" in
  start)
    [[ $EUID -eq 0 ]] || { echo "run with sudo" >&2; exit 1; }
    rpi-eeprom-config | grep -q '^POWER_OFF_ON_HALT=1' || { echo "POWER_OFF_ON_HALT=1 not set; run setup.sh" >&2; exit 1; }
    mkdir -p "$(dirname "$STATE")"
    echo '{"cycles":[]}' >"$STATE"
    cat >"$UNIT" <<EOF
[Unit]
Description=HONE bench B1 cold-boot cycle
After=multi-user.target
[Service]
Type=oneshot
ExecStart=$SELF _next
[Install]
WantedBy=multi-user.target
EOF
    systemctl daemon-reload && systemctl enable -q hone-b1.service
    arm "${ARGS[1]:-5}" "${ARGS[2]:-120}"
    ;;
  _next) # runs at boot from the unit
    systemctl is-system-running --wait >/dev/null 2>&1 || true
    up=$(now)
    wake=$(jq -r '.halt + .sleep_s' "$STATE")
    jq --argjson wake "$wake" --argjson up "$up" \
       '.cycles += [{halt: .halt, wake: $wake, up: $up}] | .left -= 1' "$STATE" >"$STATE.tmp" && mv "$STATE.tmp" "$STATE"
    if (($(jq .left "$STATE") > 0)); then
      sleep 20   # settle, so the meter log shows a clean on-to-off step
      arm "$(jq .left "$STATE")" "$(jq .sleep_s "$STATE")"
    else
      systemctl disable -q hone-b1.service
      echo "B1 cycles done; run: bench/b1_cold_boot.sh report --meter-log meter.csv"
    fi
    ;;
  report)
    rows=()
    while read -r halt wake up; do
      off_w=$(avg_watts "$(python3 -c "print($halt + 10)")" "$(python3 -c "print($wake - 2)")")
      boot_w=$(avg_watts "$wake" "$up")
      rows+=("$halt $wake $up $off_w $boot_w")
    done < <(jq -r '.cycles[] | "\(.halt) \(.wake) \(.up)"' "$STATE")
    fields=$(python3 - "${rows[@]}" <<'EOF'
import json, sys
cyc = []
for r in sys.argv[1:]:
    halt, wake, up, off_w, boot_w = r.split()
    boot_s = round(float(up) - float(wake), 2)
    bw = None if boot_w == "null" else float(boot_w)
    cyc.append({"boot_s": boot_s, "off_w": None if off_w == "null" else float(off_w),
                "boot_avg_w": bw, "boot_j": None if bw is None else round(bw * boot_s, 1)})
offs = [c["off_w"] for c in cyc if c["off_w"] is not None]
joules = [c["boot_j"] for c in cyc if c["boot_j"] is not None]
worst_boot = max(c["boot_s"] for c in cyc) if cyc else None
off_avg = round(sum(offs) / len(offs), 4) if offs else None
print(json.dumps({
    "cycles": cyc, "worst_boot_s": worst_boot, "off_w": off_avg,
    "boot_j_avg": round(sum(joules) / len(joules), 1) if joules else None,
    "pass": bool(cyc) and worst_boot <= 20 and off_avg is not None and off_avg <= 0.05,
    "pass_rule": "provisional: off <= 0.05 W and every boot to multi-user <= 20 s",
}))
EOF
)
    write_result b1_cold_boot "$fields"
    ;;
  *) sed -n '2,11p' "$0"; exit 1 ;;
esac
