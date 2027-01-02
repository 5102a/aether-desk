#!/usr/bin/env bash
# Local-only weak-network / packet-loss / temporary-outage harness for AetherDesk.
#
# Two independent mechanisms, neither persistent, neither destructive:
#
# 1) `userspace-smoke` (no sudo): a userspace UDP proxy on 127.0.0.1 forwards
#    real aether-host/aether-viewer loopback QUIC datagrams while injecting
#    packet loss + one-way delay + an optional blackout window. Nothing outside
#    127.0.0.1 is touched; the proxy is a child process and is killed on exit.
#
# 2) `dnctl-apply` / `dnctl-revert` (sudo, opt-in): configures a dedicated
#    dummynet pipe (id 4242) with loss/delay/bandwidth for the macOS loopback.
#    It NEVER rewrites /etc/pf.conf or flushes the active pf ruleset. A pipe has
#    no effect until a pf rule references it; `print-pf-anchor` prints the
#    one-line anchor snippet the device owner may add manually (requires local
#    authorization). `dnctl-revert` deletes only pipe 4242.
#
# Usage:
#   scripts/local/weak-net-loopback.sh userspace-smoke [--frames 10] [--loss 0.05]
#       [--delay-ms 30] [--outage-ms 0] [--out FILE]
#   scripts/local/weak-net-loopback.sh dnctl-apply [--loss 0.05] [--delay-ms 30] [--bw 50Mbit]
#   scripts/local/weak-net-loopback.sh dnctl-revert
#   scripts/local/weak-net-loopback.sh print-pf-anchor
#
# Exit: 0 on success / smoke pass, 1 otherwise, 2 usage/environment error.

set -uo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
HOST_BIN="$ROOT_DIR/target/release/aether-host"
VIEWER_BIN="$ROOT_DIR/target/release/aether-viewer"
PIPE_ID=4242
ANCHOR_NAME="aetherdesk-local-weaknet"

cmd="${1:-}"; shift || true

case "$cmd" in
  dnctl-apply)
    LOSS="0.05"; DELAY_MS="30"; BW="50Mbit"
    while [ $# -gt 0 ]; do
      case "$1" in
        --loss) LOSS="$2"; shift 2 ;;
        --delay-ms) DELAY_MS="$2"; shift 2 ;;
        --bw) BW="$2"; shift 2 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
      esac
    done
    if ! ls /usr/sbin/dnctl >/dev/null 2>&1 && ! command -v dnctl >/dev/null 2>&1; then
      echo "dnctl not available" >&2; exit 2
    fi
    # Recreate only our own pipe; existing pipes are untouched.
    sudo dnctl pipe "$PIPE_ID" delete >/dev/null 2>&1 || true
    sudo dnctl pipe "$PIPE_ID" config bw "$BW" delay "${DELAY_MS}ms" plr "$LOSS" || exit 1
    echo "configured dummynet pipe $PIPE_ID: bw=$BW delay=${DELAY_MS}ms plr=$LOSS"
    echo "NOTE: pipe is inert until pf references it. Run 'print-pf-anchor' and add the"
    echo "anchor line to /etc/pf.conf yourself (not modified by this script)."
    echo "Revert with: $0 dnctl-revert"
    ;;
  dnctl-revert)
    sudo dnctl pipe "$PIPE_ID" delete 2>/dev/null || true
    # Only remove our own anchor if it exists; never touch other anchors or the main ruleset.
    sudo pfctl -a "$ANCHOR_NAME" -F rules 2>/dev/null || true
    echo "reverted: removed dummynet pipe $PIPE_ID and anchor '$ANCHOR_NAME' rules (if any)"
    ;;
  print-pf-anchor)
    cat <<EOF
# One-time, manually authorized pf attachment for the loopback weak-net pipe.
# This script does not edit /etc/pf.conf or reload the main ruleset.
#
# WARNING: a bare rule matching all of lo0 ("on lo0 all") delays/drops EVERY
# loopback packet on this Mac, including local databases/dev servers/other
# services on 127.0.0.1. Do NOT use the unrestricted form unless you accept that
# blast radius. Scope the rule to the exact UDP ports used by your test:
#
# Add to /etc/pf.conf (after the existing com.apple anchors):
#   dummynet-anchor "$ANCHOR_NAME"
#   load anchor "$ANCHOR_NAME" from "/etc/pf.anchors/$ANCHOR_NAME"
#
# Create /etc/pf.anchors/$ANCHOR_NAME containing port-scoped rules, replacing
# <RELAY_PORT> / <HOST_PORT> with the two ports under test:
dummynet out quick on lo0 proto udp to 127.0.0.1 port <RELAY_PORT> pipe $PIPE_ID
dummynet out quick on lo0 proto udp to 127.0.0.1 port <HOST_PORT> pipe $PIPE_ID
#
# Unrestricted fallback (shapes ALL loopback traffic; only with explicit consent):
# dummynet out quick on lo0 all pipe $PIPE_ID
#
# Then: sudo pfctl -f /etc/pf.conf && $0 dnctl-apply --loss 0.05 --delay-ms 30
# Revert: $0 dnctl-revert  (and remove the two pf.conf lines when done)
EOF
    ;;
  userspace-smoke)
    FRAMES=10; LOSS="0.05"; DELAY_MS="30"; OUTAGE_MS=0; OUT_FILE=""
    while [ $# -gt 0 ]; do
      case "$1" in
        --frames) FRAMES="$2"; shift 2 ;;
        --loss) LOSS="$2"; shift 2 ;;
        --delay-ms) DELAY_MS="$2"; shift 2 ;;
        --outage-ms) OUTAGE_MS="$2"; shift 2 ;;
        --out) OUT_FILE="$2"; shift 2 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
      esac
    done
    [ -x "$HOST_BIN" ] || { echo "missing $HOST_BIN (cargo build --release -p aether-host -p aether-viewer)" >&2; exit 2; }
    [ -x "$VIEWER_BIN" ] || { echo "missing $VIEWER_BIN" >&2; exit 2; }

    T="$(mktemp -d "${TMPDIR:-/tmp}/aetherdesk-weaknet-XXXXXX")"
    HP=""; PP=""
    cleanup() {
      [ -n "$PP" ] && kill "$PP" 2>/dev/null
      [ -n "$HP" ] && kill "$HP" 2>/dev/null
      wait 2>/dev/null
      rm -rf "$T"
    }
    trap cleanup EXIT
    export AETHER_CONFIG_DIR="$T/config" RUST_LOG="info"
    mkdir -p "$AETHER_CONFIG_DIR"

    VID="$("$VIEWER_BIN" --key-file "$T/viewer.key" --print-id 2>/dev/null)"
    "$HOST_BIN" --key-file "$T/host.key" --allow-peer "$VID" --loopback \
      --demo-frames "$FRAMES" --once --print-addr-file "$T/addr.txt" \
      --device-name WeakNetHost >"$T/host.log" 2>&1 &
    HP=$!
    for _ in $(seq 1 100); do [ -s "$T/addr.txt" ] && break; sleep 0.1; done
    if [ ! -s "$T/addr.txt" ]; then echo "host did not start" >&2; tail -5 "$T/host.log" >&2; exit 1; fi
    HID="$(sed -n 's/^endpoint_id=//p' "$T/addr.txt")"
    DADDR="$(sed -n 's/^direct_addr=//p' "$T/addr.txt")"

    PROXY_PORT="$(python3 -c 'import socket;s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM);s.bind(("127.0.0.1",0));print(s.getsockname()[1]);s.close()')"
    cat > "$T/udp_proxy.py" <<'PYPROXY'
import heapq, random, select, socket, sys, time
listen_port = int(sys.argv[1]); target_host, target_port = sys.argv[2].rsplit(":", 1)
loss = float(sys.argv[3]); delay = float(sys.argv[4]) / 1000.0
outage_ms = float(sys.argv[5])
up = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); up.bind(("127.0.0.1", 0))
down = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); down.bind(("127.0.0.1", listen_port))
target = ("127.0.0.1", int(target_port))
client = None
queue = []
seq = 0
start = time.time()
stats = {"up": 0, "down": 0, "dropped": 0}

def blackout():
    return outage_ms > 0 and (time.time() - start) < outage_ms / 1000.0

def schedule(kind, data, dest):
    global seq
    if blackout() or random.random() < loss:
        stats["dropped"] += 1
        return
    seq += 1
    heapq.heappush(queue, (time.time() + delay, seq, kind, data, dest))

while True:
    now = time.time()
    while queue and queue[0][0] <= now:
        _, _, kind, data, dest = heapq.heappop(queue)
        (up if kind == "up" else down).sendto(data, dest)
        stats[kind] += 1
    timeout = min(0.05, max(0.0, queue[0][0] - time.time())) if queue else 0.05
    r, _, _ = select.select([up, down], [], [], timeout)
    if up in r:
        data, _ = up.recvfrom(65535)
        if client:
            schedule("down", data, client)
    if down in r:
        data, addr = down.recvfrom(65535)
        client = addr
        schedule("up", data, target)
PYPROXY
    python3 "$T/udp_proxy.py" "$PROXY_PORT" "127.0.0.1:${DADDR##*:}" "$LOSS" "$DELAY_MS" "$OUTAGE_MS" >"$T/proxy.log" 2>&1 &
    PP=$!
    sleep 0.4

    START_MS="$(python3 -c 'import time;print(int(time.time()*1000))')"
    timeout 40 "$VIEWER_BIN" --key-file "$T/viewer.key" --loopback --connect "$HID" \
      --direct-addr "127.0.0.1:${PROXY_PORT}" --expect-frames "$FRAMES" \
      >"$T/viewer.log" 2>"$T/viewer.err"
    VRC=$?
    END_MS="$(python3 -c 'import time;print(int(time.time()*1000))')"

    RECV="$(grep -c 'received .* video frame' "$T/viewer.log" 2>/dev/null || true)"
    COMPLETE=0
    grep -q 'E2E Route A2 verification completed successfully' "$T/viewer.log" && COMPLETE=1
    STILL=0
    grep -q 'StillRefinementFrame' "$T/viewer.log" && STILL=1
    STATUS="fail"
    if [ "$VRC" -eq 0 ] && [ "$COMPLETE" -eq 1 ] && [ "$STILL" -eq 1 ] && [ "$RECV" -ge "$FRAMES" ]; then
      STATUS="pass"
    fi

    echo "status=$STATUS exit=$VRC frames_received=$RECV/$FRAMES still=$STILL elapsed_ms=$((END_MS - START_MS)) loss=$LOSS delay_ms=$DELAY_MS outage_ms=$OUTAGE_MS"
    if [ -n "$OUT_FILE" ]; then
      mkdir -p "$(dirname "$OUT_FILE")"
      cat > "$OUT_FILE" <<EOF
{
  "schema": "aetherdesk.local-weaknet-smoke/v1",
  "generated_at": "$(date -u +%Y-%m-%dT%H:%M:%SZ)",
  "mechanism": "userspace-udp-proxy-loopback",
  "platform": "$(uname -s)-$(uname -m)",
  "loss": $LOSS,
  "delay_ms_one_way": $DELAY_MS,
  "outage_ms_at_start": $OUTAGE_MS,
  "expected_frames": $FRAMES,
  "frames_received": ${RECV:-0},
  "still_refinement_received": $STILL,
  "e2e_complete": $COMPLETE,
  "viewer_exit_code": $VRC,
  "elapsed_ms": $((END_MS - START_MS)),
  "status": "$STATUS"
}
EOF
      [ "$STATUS" = "pass" ] || echo "evidence written: $OUT_FILE"
    fi
    [ "$STATUS" = "pass" ]
    ;;
  *)
    sed -n '1,25p' "$0"
    exit 2
    ;;
esac
