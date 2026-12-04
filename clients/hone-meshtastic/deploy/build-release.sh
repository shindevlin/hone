#!/usr/bin/env bash
# Build the three files honemesh.net serves for outside node owners:
#   install-node.sh          <- install.sh
#   join-node (HTML)         <- web/join.html
#   hone-meshtastic.tar.gz   <- this package (the installer pip-installs it)
# Usage: deploy/build-release.sh [outdir]   (default: ./release)
set -euo pipefail
cd "$(dirname "$0")/.."
OUT="${1:-release}"
mkdir -p "$OUT"
cp install.sh "$OUT/install-node.sh"
cp web/join.html "$OUT/join-node.html"
tar czf "$OUT/hone-meshtastic.tar.gz" -C .. \
  --exclude='*.egg-info' --exclude='__pycache__' --exclude='.pytest_cache' --exclude='release' \
  hone-meshtastic
( cd "$OUT" && sha256sum install-node.sh join-node.html hone-meshtastic.tar.gz )
