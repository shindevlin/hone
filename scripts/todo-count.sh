#!/usr/bin/env bash
# Project-owned TODO/FIXME count. Skips vendored ludicrous/ (Warp fork), the
# retired Node.js prototype under _archived/, and research prose under reports/.
#
# Usage:
#   scripts/todo-count.sh          # print the count
#   scripts/todo-count.sh --list   # print each matching line
set -uo pipefail

cd "$(dirname "$0")/.."
PATHS=(. ':(exclude)ludicrous' ':(exclude)_archived' ':(exclude)reports')

if [[ "${1:-}" == "--list" ]]; then
  git grep -nIE 'TODO|FIXME' -- "${PATHS[@]}"
else
  git grep -nIE 'TODO|FIXME' -- "${PATHS[@]}" | wc -l | tr -d ' '
fi
