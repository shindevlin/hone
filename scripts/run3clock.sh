#!/usr/bin/env bash
# Isolated three-clock lag gate. Prints raw observations only; never a verdict.
#
# This harness creates three throwaway Linux network namespaces and applies
# netem ONLY to their uniquely named veth interfaces. It never targets a host
# interface and never discovers or kills unrelated hone-node processes.
set -euo pipefail

require() { command -v "$1" >/dev/null || { echo "missing required command: $1" >&2; exit 2; }; }
for cmd in ip tc curl grep sed mktemp; do require "$cmd"; done
[ "$(id -u)" -eq 0 ] || { echo "run as root (network namespaces/netem require it)" >&2; exit 2; }

BIN=${HONE_3CLOCK_BIN:?set HONE_3CLOCK_BIN to the gate-only hone-node binary}
GEN=${HONE_3CLOCK_GENESIS:?set HONE_3CLOCK_GENESIS to a throwaway 3-account genesis}
TS=${HONE_3CLOCK_GENESIS_TIMESTAMP:?set HONE_3CLOCK_GENESIS_TIMESTAMP}
CHAIN=${HONE_3CLOCK_CHAIN_ID:-hone-3clock-gate}
WAIT_SECS=${HONE_3CLOCK_WAIT_SECS:-240}
DELAY=${HONE_3CLOCK_NETEM_DELAY:-250ms}
JITTER=${HONE_3CLOCK_NETEM_JITTER:-75ms}
LOSS=${HONE_3CLOCK_NETEM_LOSS:-0.5%}

# Throwaway gate credentials only. Never use live-clock or wallet credentials.
: "${HONE_TEST_CLOCKA_SEED:?set throwaway clock A seed}"
: "${HONE_TEST_CLOCKB_SEED:?set throwaway clock B seed}"
: "${HONE_TEST_CLOCKC_SEED:?set throwaway clock C seed}"

[ -x "$BIN" ] || { echo "gate binary is not executable: $BIN" >&2; exit 2; }
[ -f "$GEN" ] || { echo "gate genesis not found: $GEN" >&2; exit 2; }

RUN_ID="h3g-$$"
BR="${RUN_ID}-br"
WORK=$(mktemp -d "/tmp/${RUN_ID}.XXXXXX")
PIDS=()
NAMESPACES=("${RUN_ID}-a" "${RUN_ID}-b" "${RUN_ID}-c")
HOST_VETH=("${RUN_ID}-ha" "${RUN_ID}-hb" "${RUN_ID}-hc")
NS_VETH=("${RUN_ID}-na" "${RUN_ID}-nb" "${RUN_ID}-nc")
IPS=(10.77.31.11 10.77.31.12 10.77.31.13)
APIS=(4253 4254 4255)
P2PS=(6953 6954 6955)
WSS=(4953 4954 4955)
ACCOUNTS=(clocka clockb clockc)

cleanup() {
  set +e
  for pid in "${PIDS[@]:-}"; do kill "$pid" 2>/dev/null; done
  for pid in "${PIDS[@]:-}"; do wait "$pid" 2>/dev/null; done
  for ns in "${NAMESPACES[@]}"; do ip netns del "$ns" 2>/dev/null; done
  ip link del "$BR" 2>/dev/null
  echo "work_dir=$WORK"
  echo "cleanup=complete"
}
trap cleanup EXIT INT TERM

ip link show "$BR" >/dev/null 2>&1 && { echo "refusing existing bridge: $BR" >&2; exit 2; }
ip link add "$BR" type bridge
ip addr add 10.77.31.1/24 dev "$BR"
ip link set "$BR" up

for i in 0 1 2; do
  ns=${NAMESPACES[$i]}; hv=${HOST_VETH[$i]}; nv=${NS_VETH[$i]}; ipaddr=${IPS[$i]}
  ip netns add "$ns"
  ip link add "$hv" type veth peer name "$nv"
  ip link set "$hv" master "$BR"
  ip link set "$hv" up
  ip link set "$nv" netns "$ns"
  ip -n "$ns" link set lo up
  ip -n "$ns" addr add "$ipaddr/24" dev "$nv"
  ip -n "$ns" link set "$nv" up
  # The qdisc target is a freshly-created throwaway veth inside this run's
  # namespace. No host/live interface name can be supplied by an environment variable.
  ip netns exec "$ns" tc qdisc add dev "$nv" root netem \
    delay "$DELAY" "$JITTER" distribution normal loss "$LOSS"
done

mkdir -p "$WORK/a" "$WORK/b" "$WORK/c"

start_node() {
  local i=$1 bootstrap=$2 seed_var seed
  seed_var="HONE_TEST_CLOCK$(printf '%s' "${ACCOUNTS[$i]: -1}" | tr '[:lower:]' '[:upper:]')_SEED"
  case $i in
    0) seed=$HONE_TEST_CLOCKA_SEED;;
    1) seed=$HONE_TEST_CLOCKB_SEED;;
    2) seed=$HONE_TEST_CLOCKC_SEED;;
  esac
  local label=${ACCOUNTS[$i]} dir="$WORK/${ACCOUNTS[$i]: -1}"
  echo "launch=$label ip=${IPS[$i]} api=${APIS[$i]} p2p=${P2PS[$i]}"
  ip netns exec "${NAMESPACES[$i]}" env \
    HONE_CHAIN_ID="$CHAIN" HONE_ACCOUNT="$label" HONE_POSTING_KEY="$seed" \
    HONE_CLOCK=true HONE_MINER=false HONE_WORK_GENERATOR=false HONE_SIM=false \
    HONE_ISOLATED=false HONE_REWARD_DEPTH=20 \
    HONE_GENESIS_FILE="$GEN" HONE_GENESIS_TIMESTAMP="$TS" HONE_DATA_DIR="$dir" \
    HONE_API_PORT="${APIS[$i]}" HONE_P2P_PORT="${P2PS[$i]}" HONE_WS_PORT="${WSS[$i]}" \
    HONE_BOOTSTRAP_PEERS="$bootstrap" \
    "$BIN" >"$dir/run.log" 2>&1 &
  PIDS+=("$!")
}

# A starts without a bootstrap. The namespaces have no default route, so public
# discovery cannot escape even though non-isolated binding is needed for veth P2P.
start_node 0 ""

PEER_ID=""
for _ in $(seq 1 60); do
  PEER_ID=$(grep -oE '12D3KooW[A-Za-z0-9]+' "$WORK/a/run.log" 2>/dev/null | head -1 || true)
  [ -n "$PEER_ID" ] && break
  sleep 1
done
[ -n "$PEER_ID" ] || { echo "startup_error=clocka_peer_id_missing"; exit 1; }
BOOT_A="/ip4/${IPS[0]}/tcp/${P2PS[0]}/p2p/$PEER_ID"
start_node 1 "$BOOT_A"
start_node 2 "$BOOT_A"

echo "netem_delay=$DELAY"
echo "netem_jitter=$JITTER"
echo "netem_loss=$LOSS"
for i in 0 1 2; do
  echo "qdisc_${ACCOUNTS[$i]}=$(ip netns exec "${NAMESPACES[$i]}" tc -s qdisc show dev "${NS_VETH[$i]}" | tr '\n' ' ')"
done
echo "observation_seconds=$WAIT_SECS"
sleep "$WAIT_SECS"

query() { ip netns exec "$1" curl -sS --max-time 5 "http://127.0.0.1:$2$3" || true; }

for i in 0 1 2; do
  ns=${NAMESPACES[$i]}; label=${ACCOUNTS[$i]}; api=${APIS[$i]}; log="$WORK/${label: -1}/run.log"
  echo "clock=$label"
  echo "clock_status=$(query "$ns" "$api" /api/clock/status)"
  echo "state_root=$(query "$ns" "$api" /api/chain/state_root)"
  echo "supply=$(query "$ns" "$api" /api/supply)"
  echo "no_peers_subscribed_count=$(grep -c 'NoPeersSubscribedToTopic' "$log" 2>/dev/null || true)"
  echo "outgoing_connection_error_count=$(grep -c 'Outgoing connection error' "$log" 2>/dev/null || true)"
  echo "seal_line_count=$(grep -cE 'epoch [0-9]+ sealed' "$log" 2>/dev/null || true)"
done

for i in 0 1 2; do
  echo "qdisc_final_${ACCOUNTS[$i]}=$(ip netns exec "${NAMESPACES[$i]}" tc -s qdisc show dev "${NS_VETH[$i]}" | tr '\n' ' ')"
done

echo "raw_output_complete=true"
