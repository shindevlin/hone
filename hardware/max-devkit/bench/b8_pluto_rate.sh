#!/usr/bin/env bash
# B8: highest drop-free receive rate from a PlutoSDR (AD9363, USB 2) into this board.
# Streams complex 16-bit samples (I and Q, 4 bytes per sample) at rising rates.
#   bench/b8_pluto_rate.sh [SECONDS_PER_RATE=60]
#   PLUTO_URI=usb: (default) or ip:192.168.2.1
#   RATES_MSPS="2.5 3 4 5 6 8 10 12 15 20"
# No pass/fail: this is the USB 2 baseline that B9 (USB 3) must beat.
. "$(dirname "$0")/lib.sh"
parse_common "$@"
SECS=${ARGS[0]:-60}
URI=${PLUTO_URI:-usb:}
RATES=${RATES_MSPS:-"2.5 3 4 5 6 8 10 12 15 20"}
command -v iio_readdev >/dev/null || { echo "iio_readdev missing (libiio-utils)" >&2; exit 1; }

results=()
best=0
for r in $RATES; do
  hz=$(python3 -c "print(int($r * 1e6))")
  iio_attr -u "$URI" -c ad9361-phy voltage0 sampling_frequency "$hz" >/dev/null
  iio_attr -u "$URI" -c ad9361-phy voltage0 rf_bandwidth "$hz" >/dev/null
  t0=$(now)
  bytes=$(timeout "$SECS" iio_readdev -u "$URI" -b 262144 cf-ad9361-lpc voltage0 voltage1 2>/dev/null | wc -c || true)
  t1=$(now)
  got=$(python3 -c "print(round($bytes / 4 / ($t1 - $t0) / 1e6, 3))")
  ok=$(python3 -c "print('true' if $got >= 0.995 * $r else 'false')")
  echo "requested ${r} MS/s, got ${got} MS/s, drop-free: $ok"
  results+=("{\"requested_msps\":$r,\"got_msps\":$got,\"drop_free\":$ok}")
  [[ $ok == true ]] && best=$r
done

fields=$(printf '%s\n' "${results[@]}" | jq -s --argjson best "$best" --argjson secs "$SECS" \
  '{seconds_per_rate:$secs, runs:., best_drop_free_msps:$best, pass:null,
    pass_rule:"baseline only; B9 on USB 3 must reach 61.44 MS/s"}')
write_result b8_pluto_rate "$fields"
