#!/usr/bin/env bash
# Hone recorder for your own Meshtastic radios, on a Raspberry Pi (or any Debian/Ubuntu box).
#
#   curl -fsSL https://honemesh.net/install-node.sh | bash -s -- --owner yourname
#   bash install.sh --owner yourname                       # from a hone checkout
#   bash install.sh --owner yourname --tcp 192.168.1.50    # a radio on WiFi (ThinkNode M5)
#
# What it does, all in your user's home except the service file:
#   1. installs Python's venv (apt), and the recorder into ~/.hone-meshtastic/venv
#   2. makes this Pi's bridge key (~/.hone-meshtastic/bridge.key; it never leaves the Pi)
#   3. looks for programs it can record (Meshtastic radios, gpsd, rnsd, rtl_tcp, ADS-B
#      feeders, Home Assistant) and asks you, one by one, which to record
#   4. finds your radios and prints a request code for the Hone join page
#   5. starts the recorder as a system service (hone-meshtastic), so it runs after reboots
# Nothing is recorded unless you said yes to it. Chat programs give counts and signal
# data only, never the words, unless you allow it. Turn anything off at once with
#   hone-hooks off <id>      (hone-hooks list shows what is recorded)
# Until you enroll, readings wait on the Pi and go to the chain once you finish joining.
# It never changes your radios' or programs' settings.
#
# Options:
#   --owner NAME       your Hone account (new names are fine: the join page creates it)
#   --tcp HOST[:PORT]  radio on WiFi (Meshtastic TCP API, port 4403); repeatable
#   --ble ADDRESS      radio over Bluetooth (beta; pair it first); repeatable
#   --port DEVICE      one USB radio at this path (default: every radio on USB)
#   --node-url URL     Hone node to submit to (default https://honemesh.net/chain)
#   --src SPEC         where pip gets the recorder (default: this checkout, else GitHub)
#   --no-scan          don't look for programs (record only radios named with --tcp/--port/--ble)
#   --no-service       install only; don't start the service
set -euo pipefail

OWNER="${HONE_MESH_OWNER:-}"
NODE_URL="${HONE_NODE_URL:-https://honemesh.net/chain}"
CHAIN_ID="${HONE_CHAIN_ID:-hone}"
REF="${HONE_REF:-main}"
SRC="${HONE_SRC:-}"
TARGETS=()
PORT=""
SERVICE=1
SCAN=1
BIN_DIR="${HONE_BIN_DIR:-/usr/local/bin}"
UNIT_DIR="${HONE_UNIT_DIR:-/etc/systemd/system}"

die() { echo "hone install: $*" >&2; exit 1; }
say() { printf '\n== %s\n' "$*"; }

while [ $# -gt 0 ]; do
  case "$1" in
    --owner) OWNER="${2:-}"; shift 2 ;;
    --tcp) TARGETS+=("${2:?--tcp needs a host}"); shift 2 ;;
    --ble) TARGETS+=("ble:${2:?--ble needs an address}"); shift 2 ;;
    --port) PORT="${2:?--port needs a device}"; shift 2 ;;
    --node-url) NODE_URL="${2:?}"; shift 2 ;;
    --chain-id) CHAIN_ID="${2:?}"; shift 2 ;;
    --src) SRC="${2:?}"; shift 2 ;;
    --no-service) SERVICE=0; shift ;;
    --no-scan) SCAN=0; shift ;;
    -h|--help) sed -n '2,32p' "$0" 2>/dev/null || true; exit 0 ;;
    *) die "unknown option $1 (try --help)" ;;
  esac
done

[ "$(uname -s)" = Linux ] || die "this installer is for Linux (Raspberry Pi OS, Debian, Ubuntu)"
[ "$(id -u)" -ne 0 ] || die "run it as your normal user, not root (it asks for sudo when needed)"
command -v systemctl >/dev/null || die "systemd is needed to keep the recorder running"

if [ -z "$OWNER" ] && [ -r /dev/tty ]; then
  printf 'Your Hone account name (a new one is fine): ' > /dev/tty
  read -r OWNER < /dev/tty
fi
OWNER="$(printf '%s' "$OWNER" | tr 'A-Z' 'a-z' | tr -d ' ')"
printf '%s' "$OWNER" | grep -Eq '^[a-z][a-z0-9-]{2,31}$' \
  || die "account names are 3 to 32 characters: lowercase letters, digits, dashes; start with a letter"

DATA="$HOME/.hone-meshtastic"
VENV="$DATA/venv"
HM="$VENV/bin/hone-meshtastic"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" 2>/dev/null && pwd || true)"
if [ -z "$SRC" ]; then
  if [ -n "$HERE" ] && [ -f "$HERE/pyproject.toml" ] && grep -q 'name = "hone-meshtastic"' "$HERE/pyproject.toml"; then
    SRC="$HERE"
  else
    SRC="git+https://github.com/shindevlin/hone.git@${REF}#subdirectory=clients/hone-meshtastic"
  fi
fi

say "Installing system packages (python3-venv, git)"
PKGS="python3-venv python3-pip git"
for t in "${TARGETS[@]:-}"; do case "$t" in ble:*) PKGS="$PKGS bluez" ;; esac; done
# shellcheck disable=SC2086
sudo apt-get update -qq && sudo apt-get install -y -qq $PKGS >/dev/null

say "Installing the Hone recorder into $VENV"
mkdir -p "$DATA"
chmod 700 "$DATA"
[ -x "$VENV/bin/python" ] || python3 -m venv "$VENV"
"$VENV/bin/pip" install -q --upgrade pip
"$VENV/bin/pip" install -q --upgrade "$SRC"
"$HM" --version

# Serial access for this user (takes effect for the service at once, for your shell at next login).
if ! id -nG | tr ' ' '\n' | grep -qx dialout; then sudo usermod -aG dialout "$USER"; fi

# Radios you named are yours to record: they are added as sources, turned on.
NAMED=()
for t in "${TARGETS[@]:-}"; do [ -n "$t" ] && NAMED+=("$t"); done
[ -n "$PORT" ] && NAMED+=("serial:$PORT")

say "Writing settings to $DATA/env"
if [ -f "$DATA/env" ]; then cp "$DATA/env" "$DATA/env.bak"; fi
cat > "$DATA/env" <<EOF
# Hone recorder settings (no secrets here; the bridge key is in bridge.key)
HONE_MESH_OWNER=$OWNER
HONE_NODE_URL=$NODE_URL
HONE_CHAIN_ID=$CHAIN_ID
HONE_READERS=hooks
HONE_MESH_INTERVAL=300
EOF
chmod 600 "$DATA/env"

HK() { HONE_MESH_OWNER="$OWNER" HONE_MESH_DATA="$DATA" "$HM" hooks "$@"; }
for t in "${NAMED[@]:-}"; do
  [ -n "$t" ] || continue
  case "$t" in
    serial:*|ble:*|*:[0-9]*) ;;
    /*) t="serial:$t" ;;
    *) t="$t:4403" ;;
  esac
  HK add meshtastic "$t" --on
done
if [ "$SCAN" = 1 ]; then
  say "Looking for programs Hone can record (you choose each one)"
  sudo systemctl stop hone-meshtastic 2>/dev/null || true
  if [ -r /dev/tty ]; then HK scan --ask; else HK scan; fi
fi
# Reticulum support only where rnsd is in use.
if HK list --adapters-on 2>/dev/null | grep -qx reticulum; then
  say "Adding Reticulum support (rns)"
  "$VENV/bin/pip" install -q --upgrade "rns>=0.9"
fi

# hone-hooks: see and change what is recorded (list, on, off, scan).
sudo tee "$BIN_DIR/hone-hooks" >/dev/null <<EOF
#!/bin/sh
# hone-hooks list | on <id> | off <id|all> | scan --ask    (see: $HM hooks --help)
set -a; . "$DATA/env"; set +a
exec "$HM" hooks "\$@"
EOF
sudo chmod 755 "$BIN_DIR/hone-hooks"

# hone-join: stops the recorder while joining (one program per radio at a time, and the
# recorder must reload its enrolled sensors), then starts it again.
sudo tee "$BIN_DIR/hone-join" >/dev/null <<EOF
#!/bin/sh
# hone-join request | finish   (see: $HM join --help)
set -a; . "$DATA/env"; set +a
sudo systemctl stop hone-meshtastic 2>/dev/null || true
"$HM" join "\$@"; rc=\$?
sudo systemctl start hone-meshtastic 2>/dev/null || true
exit \$rc
EOF
sudo chmod 755 "$BIN_DIR/hone-join"

# An offline copy of the join page, in case the website is out of reach.
if [ -n "$HERE" ] && [ -f "$HERE/web/join.html" ]; then cp "$HERE/web/join.html" "$HOME/hone-join.html"; fi

if [ "$SERVICE" = 1 ]; then
  say "Installing the hone-meshtastic service"
  sudo tee "$UNIT_DIR/hone-meshtastic.service" >/dev/null <<EOF
[Unit]
Description=Hone recorder for Meshtastic radios
After=network-online.target bluetooth.target
Wants=network-online.target

[Service]
User=$USER
SupplementaryGroups=dialout
EnvironmentFile=$DATA/env
ExecStart=$HM run
Restart=always
RestartSec=15

[Install]
WantedBy=multi-user.target
EOF
  sudo systemctl daemon-reload
  sudo systemctl enable hone-meshtastic >/dev/null
fi

say "Finding your radios and making your request code"
set +e
"$BIN_DIR/hone-join" request
RC=$?
set -e
[ "$SERVICE" = 1 ] && sudo systemctl start hone-meshtastic

cat <<EOF

------------------------------------------------------------------
The recorder is installed$( [ "$SERVICE" = 1 ] && echo " and running" ).
$( [ $RC -eq 0 ] && echo "Next: open the Hone join page, paste the request code above, sign,
then run  hone-join finish  here and paste what the page gives you." \
  || echo "No radio answered. Plug it in (USB data cable) or pass --tcp <its WiFi address>,
then run  hone-join request" )

Useful:
  hone-hooks list            what is recorded, and what it last saw
  hone-hooks off <id>        stop recording something, at once (or: hone-hooks off all)
  hone-hooks scan --ask      look again (after installing gpsd, rnsd, a feeder ...)
  hone-join request          make a new request code (after adding a radio or a source)
  hone-join finish           enroll, with the code from the join page
  $HM status
  journalctl -u hone-meshtastic -f      watch it work
------------------------------------------------------------------
EOF
