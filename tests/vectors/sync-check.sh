#!/bin/sh
# The golden vectors here are a copy of hone-firmware tests/vectors/. They are never edited
# here: new vectors land in hone-firmware first (scripts/hone_vectors.c gen / live captures)
# and are copied over. This checks the copy is byte for byte the firmware's.
#
#   tests/vectors/sync-check.sh [path to a hone-firmware checkout]   (default: $HONE_FIRMWARE)
#   tests/vectors/sync-check.sh --copy <path>                        refresh the copy
set -eu
here=$(cd "$(dirname "$0")" && pwd)
copy=0
if [ "${1:-}" = "--copy" ]; then copy=1; shift; fi
fw=${1:-${HONE_FIRMWARE:-}}
[ -n "$fw" ] || { echo "usage: $0 [--copy] <hone-firmware checkout>  (or set HONE_FIRMWARE)" >&2; exit 2; }
status=0
for f in "$fw"/tests/vectors/*.jsonl; do
    [ -e "$f" ] || { echo "no vectors in $fw/tests/vectors" >&2; exit 2; }
    n=$(basename "$f")
    if [ "$copy" = 1 ]; then cp "$f" "$here/$n"; echo "copied $n"; continue; fi
    a=$(sha256sum < "$f" | cut -d' ' -f1)
    b=$(sha256sum < "$here/$n" 2>/dev/null | cut -d' ' -f1 || true)
    if [ "$a" = "$b" ]; then echo "in sync  $n  $a"; else echo "DIFFERS  $n  firmware $a  here ${b:-missing}"; status=1; fi
done
for f in "$here"/*.jsonl; do
    [ -e "$fw/tests/vectors/$(basename "$f")" ] || { echo "ONLY HERE $(basename "$f")"; status=1; }
done
exit $status
