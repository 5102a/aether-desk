#!/usr/bin/env bash
# Local-only relay smoke for AetherDesk: runs an iroh-relay 1.6.0 dev server on
# a dynamically chosen free 127.0.0.1 port (plain HTTP, same crate version as
# deploy/relay), starts a real aether-host pointed at it, and runs
# `aether-viewer probe --test-reconnect`.
# Verifies: RelayFallback connection, DirectP2p upgrade, frame decode, reconnect.
#
# No TCC permission is required for the relay/protocol path, but real screen
# capture in `probe` uses the host process's existing Screen Recording grant.
#
# Usage:
#   scripts/local/local-relay-probe.sh [--relay-bin PATH] [--host BIN] [--viewer BIN]
#       [--out FILE] [--duration 2] [--no-reconnect]
# If --relay-bin is omitted, builds iroh-relay 1.6.0 offline from the local
# cargo registry cache into a reusable temp build cache (first run ~90s, later
# runs reuse the binary). The relay binds an ephemeral port per run; set
# AETHER_LOCAL_RELAY_URL to use an already running relay instead.
# Exit: 0 when probe passes, 1 otherwise, 2 environment/usage error.

set -uo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
HOST_BIN="$ROOT_DIR/target/release/aether-host"
VIEWER_BIN="$ROOT_DIR/target/release/aether-viewer"
RELAY_BIN="${AETHER_RELAY_BIN:-}"
OUT_FILE=""
DURATION=2
RECONNECT=1
RELAY_URL="${AETHER_LOCAL_RELAY_URL:-}"

while [ $# -gt 0 ]; do
  case "$1" in
    --relay-bin) RELAY_BIN="$2"; shift 2 ;;
    --host) HOST_BIN="$2"; shift 2 ;;
    --viewer) VIEWER_BIN="$2"; shift 2 ;;
    --out) OUT_FILE="$2"; shift 2 ;;
    --duration) DURATION="$2"; shift 2 ;;
    --no-reconnect) RECONNECT=0; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

[ -x "$HOST_BIN" ] || { echo "missing host binary: $HOST_BIN" >&2; exit 2; }
[ -x "$VIEWER_BIN" ] || { echo "missing viewer binary: $VIEWER_BIN" >&2; exit 2; }

T="$(mktemp -d "${TMPDIR:-/tmp}/aetherdesk-local-relay-XXXXXX")"
RELAY_PID=""; HOST_PID=""
cleanup() {
  if [ -n "$HOST_PID" ]; then kill "$HOST_PID" 2>/dev/null; wait "$HOST_PID" 2>/dev/null; fi
  if [ -n "$RELAY_PID" ]; then kill "$RELAY_PID" 2>/dev/null; sleep 0.2; kill -9 "$RELAY_PID" 2>/dev/null; fi
  rm -rf "$T"
}
trap cleanup EXIT

if [ -z "$RELAY_BIN" ]; then
  SRC="$(ls -d "$HOME"/.cargo/registry/src/*/iroh-relay-1.6.0 2>/dev/null | head -1 || true)"
  if [ -z "$SRC" ]; then
    echo "iroh-relay-1.6.0 source not cached; pass --relay-bin PATH" >&2
    exit 2
  fi
  RELAY_BUILD_DIR="${TMPDIR:-/tmp}/aetherdesk-iroh-relay-1.6.0-build"
  if [ ! -x "$RELAY_BUILD_DIR/target/release/iroh-relay" ]; then
    mkdir -p "$RELAY_BUILD_DIR"
    rm -rf "$RELAY_BUILD_DIR/src"
    cp -R "$SRC" "$RELAY_BUILD_DIR/src"
    if ! (cd "$RELAY_BUILD_DIR/src" && CARGO_TARGET_DIR="$RELAY_BUILD_DIR/target" \
        cargo build --release --offline --features server --bin iroh-relay >"$T/relay-build.log" 2>&1); then
      echo "failed to build iroh-relay offline (see $T/relay-build.log)" >&2
      tail -5 "$T/relay-build.log" >&2
      exit 2
    fi
  fi
  RELAY_BIN="$RELAY_BUILD_DIR/target/release/iroh-relay"
fi
[ -x "$RELAY_BIN" ] || { echo "relay binary missing: $RELAY_BIN" >&2; exit 2; }

if [ -z "$RELAY_URL" ]; then
  RELAY_PORT="$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1]);s.close()')"
  RELAY_URL="http://127.0.0.1:${RELAY_PORT}/"
  printf 'enable_relay = true\nenable_quic_addr_discovery = false\nhttp_bind_addr = "127.0.0.1:%s"\n' "$RELAY_PORT" > "$T/relay.toml"
  "$RELAY_BIN" --dev --config-path "$T/relay.toml" >"$T/relay.log" 2>&1 &
  RELAY_PID=$!
  for _ in $(seq 1 60); do
    [ "$(curl -s -o /dev/null -w '%{http_code}' --max-time 1 "${RELAY_URL}ping" || true)" = "200" ] && break
    kill -0 "$RELAY_PID" 2>/dev/null || break
    sleep 0.2
  done
elif ! curl -s -o /dev/null --max-time 1 "${RELAY_URL}ping"; then
  echo "AETHER_LOCAL_RELAY_URL is not reachable: $RELAY_URL" >&2
  exit 2
fi
PING_CODE="$(curl -s -o /dev/null -w '%{http_code}' --max-time 2 "${RELAY_URL}ping" || true)"
RELAY_CODE="$(curl -s -o /dev/null -w '%{http_code}' --max-time 2 "${RELAY_URL}relay" || true)"
if [ "$PING_CODE" != "200" ] || [ "$RELAY_CODE" != "400" ]; then
  echo "relay health check failed: /ping=$PING_CODE /relay=$RELAY_CODE" >&2
  tail -5 "$T/relay.log" >&2
  exit 1
fi

export AETHER_CONFIG_DIR="$T/config"
export RUST_LOG="info"
mkdir -p "$AETHER_CONFIG_DIR"

VID="$("$VIEWER_BIN" --key-file "$T/viewer.key" --print-id 2>/dev/null)"
"$HOST_BIN" --key-file "$T/host.key" --allow-peer "$VID" \
  --relay-url "$RELAY_URL" --print-addr-file "$T/addr.txt" \
  --device-name LocalRelayHost >"$T/host.log" 2>&1 &
HOST_PID=$!
for _ in $(seq 1 100); do [ -s "$T/addr.txt" ] && break; sleep 0.1; done
if [ ! -s "$T/addr.txt" ]; then
  echo "host did not publish addr file" >&2; tail -5 "$T/host.log" >&2; exit 1
fi
HID="$(sed -n 's/^endpoint_id=//p' "$T/addr.txt")"

PROBE_ARGS=(probe --key-file "$T/viewer.key" --relay-url "$RELAY_URL" \
  --timeout 10 --duration "$DURATION" --json)
[ "$RECONNECT" = "1" ] && PROBE_ARGS+=(--test-reconnect)
timeout 40 "$VIEWER_BIN" "${PROBE_ARGS[@]}" "$HID" >"$T/probe.out" 2>"$T/probe.err"
PRC=$?
sleep 0.5
kill "$HOST_PID" 2>/dev/null; HOST_PID=""

SANITIZE='s/[0-9a-f]{32,}/<redacted-id>/g; s/([0-9]{1,3}\.){3}[0-9]{1,3}:[0-9]+/<redacted-addr>/g'
if [ -n "$OUT_FILE" ]; then
  mkdir -p "$(dirname "$OUT_FILE")"
  sed -E "$SANITIZE" "$T/probe.out" > "$OUT_FILE"
  sed -E "$SANITIZE" "$T/host.log" > "${OUT_FILE%.json}.host.log"
fi

PASS="$(python3 -c 'import json,sys
try:
    d=json.load(open(sys.argv[1])); print("1" if d.get("pass") is True else "0")
except Exception:
    print("0")' "$T/probe.out")"
PATH_MODE="$(python3 -c 'import json,sys
try:
    d=json.load(open(sys.argv[1])); print(d.get("path_mode","?"))
except Exception:
    print("?")' "$T/probe.out")"
RELAY_LINE="$(grep -c 'path_mode=RelayFallback' "$T/host.log" || true)"
DIRECT_LINE="$(grep -c 'path_mode=DirectP2p' "$T/host.log" || true)"

echo "relay_ping=$PING_CODE relay_endpoint=$RELAY_CODE probe_exit=$PRC probe_pass=$PASS path_mode=$PATH_MODE host_relay_fallback_lines=$RELAY_LINE host_direct_lines=$DIRECT_LINE"
if [ "$PASS" != "1" ] || [ "$RELAY_LINE" -lt 1 ]; then
  echo "--- probe stderr ---" >&2
  tail -5 "$T/probe.err" >&2
  exit 1
fi
exit 0
