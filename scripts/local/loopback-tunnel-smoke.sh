#!/usr/bin/env bash
# Local-only LOOPBACK smoke for AetherDesk host + viewer CLI tunnel ops.
#
# Runs real target/release/aether-host and aether-viewer on 127.0.0.1 with an
# isolated AETHER_CONFIG_DIR and temporary keys. No TCC permission, no LAN, no
# relay, no external device. Covers: exec / push / pull / forward -L / shell.
#
# Usage:
#   scripts/local/loopback-tunnel-smoke.sh [--host BIN] [--viewer BIN] [--out FILE]
# Exit: 0 only when every op passes; 1 otherwise.

set -uo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
HOST_BIN="$ROOT_DIR/target/release/aether-host"
VIEWER_BIN="$ROOT_DIR/target/release/aether-viewer"
OUT_FILE=""

while [ $# -gt 0 ]; do
  case "$1" in
    --host) HOST_BIN="$2"; shift 2 ;;
    --viewer) VIEWER_BIN="$2"; shift 2 ;;
    --out) OUT_FILE="$2"; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

[ -x "$HOST_BIN" ] || { echo "host binary missing: $HOST_BIN (cargo build --release -p aether-host -p aether-viewer)" >&2; exit 2; }
[ -x "$VIEWER_BIN" ] || { echo "viewer binary missing: $VIEWER_BIN" >&2; exit 2; }

T="$(mktemp -d "${TMPDIR:-/tmp}/aetherdesk-local-tunnel-XXXXXX")"
HOST_PID=""
FWD_PID=""
ECHO_PID=""
cleanup() {
  [ -n "$FWD_PID" ] && kill "$FWD_PID" 2>/dev/null
  [ -n "$ECHO_PID" ] && kill "$ECHO_PID" 2>/dev/null
  [ -n "$HOST_PID" ] && kill "$HOST_PID" 2>/dev/null
  wait 2>/dev/null
  rm -rf "$T"
}
trap cleanup EXIT

export AETHER_CONFIG_DIR="$T/config"
export RUST_LOG="warn"
mkdir -p "$AETHER_CONFIG_DIR"

PASS=0
FAIL=0
declare -a RESULTS=()
record() {
  local name="$1" status="$2" detail="$3"
  # JSON-escape arbitrary logged text (quotes, backslashes, newlines, control chars).
  local jname jdetail
  jname="$(python3 -c 'import json,sys;print(json.dumps(sys.argv[1]))' "$name")"
  jdetail="$(python3 -c 'import json,sys;print(json.dumps(sys.argv[1]))' "$detail")"
  RESULTS+=("{\"op\":$jname,\"status\":\"$status\",\"detail\":$jdetail}")
  if [ "$status" = "pass" ]; then PASS=$((PASS + 1)); else FAIL=$((FAIL + 1)); fi
  echo "[$status] $name: $detail"
}

VID="$("$VIEWER_BIN" --key-file "$T/viewer.key" --print-id 2>/dev/null)"
if [ -z "$VID" ]; then
  echo "failed to obtain viewer endpoint id" >&2
  exit 1
fi

"$HOST_BIN" --key-file "$T/host.key" --allow-peer "$VID" --loopback \
  --print-addr-file "$T/addr.txt" --device-name LocalTunnelHost \
  >"$T/host.log" 2>&1 &
HOST_PID=$!

for _ in $(seq 1 100); do
  [ -s "$T/addr.txt" ] && break
  kill -0 "$HOST_PID" 2>/dev/null || break
  sleep 0.1
done
if [ ! -s "$T/addr.txt" ]; then
  echo "host did not publish addr file" >&2
  tail -5 "$T/host.log" >&2
  exit 1
fi
HID="$(sed -n 's/^endpoint_id=//p' "$T/addr.txt")"
DADDR="$(sed -n 's/^direct_addr=//p' "$T/addr.txt")"

VCOMMON=(--key-file "$T/viewer.key" --loopback --direct-addr "$DADDR" --timeout 20)

# 1) exec: remote command output + non-zero remote exit code propagation
OUT="$("$VIEWER_BIN" exec "${VCOMMON[@]}" "$HID" -- /bin/sh -c 'printf marker-ok; exit 7' 2>"$T/exec.err")"
RC=$?
if [ "$RC" -eq 7 ] && printf '%s' "$OUT" | grep -q 'marker-ok'; then
  record exec pass "output marker-ok, remote exit 7 -> cli exit 7"
else
  record exec fail "exit=$RC err=$(tail -1 "$T/exec.err")"
fi

# 2) push / pull with CJK + space filename round trip
SRC_DIR="$T/src dir"; DST_DIR="$T/dst dir"
mkdir -p "$SRC_DIR" "$DST_DIR"
printf 'aether-push-payload-中文-123\n' > "$SRC_DIR/测试 文件.txt"
timeout 30 "$VIEWER_BIN" push "${VCOMMON[@]}" "$HID" "$SRC_DIR/测试 文件.txt" "$T/remote/测试 文件.txt" --json >"$T/push.out" 2>"$T/push.err"
RCP=$?
if [ "$RCP" -eq 0 ] && [ -f "$T/remote/测试 文件.txt" ] && cmp -s "$SRC_DIR/测试 文件.txt" "$T/remote/测试 文件.txt"; then
  record push pass "cmp ok on host"
else
  record push fail "exit=$RCP err=$(tail -1 "$T/push.err")"
fi

timeout 30 "$VIEWER_BIN" pull "${VCOMMON[@]}" "$HID" "$T/remote/测试 文件.txt" "$DST_DIR/测试 文件.txt" --json >"$T/pull.out" 2>"$T/pull.err"
RCQ=$?
if [ "$RCQ" -eq 0 ] && [ -f "$DST_DIR/测试 文件.txt" ] && cmp -s "$SRC_DIR/测试 文件.txt" "$DST_DIR/测试 文件.txt"; then
  record pull pass "cmp ok on viewer"
else
  record pull fail "exit=$RCQ err=$(tail -1 "$T/pull.err")"
fi

# 3) forward -L: local port -> remote echo server on host loopback.
# Echo stub binds an ephemeral port (127.0.0.1:0) and publishes it to a file so
# repeated/concurrent runs do not collide on a fixed port.
python3 - "$T/echo.port" >"$T/echo.log" 2>&1 <<'PYECHO' &
import socket, sys, threading
port_file = sys.argv[1]
srv = socket.socket()
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("127.0.0.1", 0))
port = srv.getsockname()[1]
with open(port_file, "w") as fh:
    fh.write(str(port))
srv.listen(8)
def handle(c):
    try:
        while True:
            d = c.recv(4096)
            if not d:
                break
            c.sendall(b"echo:" + d)
    finally:
        c.close()
while True:
    c, _ = srv.accept()
    threading.Thread(target=handle, args=(c,), daemon=True).start()
PYECHO
ECHO_PID=$!
for _ in $(seq 1 50); do [ -s "$T/echo.port" ] && break; sleep 0.1; done
STUB_PORT="$(cat "$T/echo.port" 2>/dev/null || true)"
if [ -z "$STUB_PORT" ]; then
  record forward fail "echo stub did not publish a port"
  STUB_PORT=0
fi
sleep 0.2

LPORT="$(python3 - <<'PYFREE'
import socket
s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()
PYFREE
)"
"$VIEWER_BIN" forward "${VCOMMON[@]}" "$HID" -L "127.0.0.1:${LPORT}:127.0.0.1:${STUB_PORT}" >"$T/fwd.out" 2>"$T/fwd.err" &
FWD_PID=$!
FWD_RESP=""
for _ in $(seq 1 60); do
  FWD_RESP="$(python3 - "$LPORT" <<'PYCONN' 2>/dev/null
import socket, sys
try:
    s = socket.create_connection(("127.0.0.1", int(sys.argv[1])), timeout=1)
    s.sendall(b"ping-local"); print(s.recv(64).decode()); s.close()
except Exception:
    pass
PYCONN
)"
  [ -n "$FWD_RESP" ] && break
  sleep 0.2
done
kill "$FWD_PID" 2>/dev/null; FWD_PID=""
if [ "$FWD_RESP" = "echo:ping-local" ]; then
  record forward pass "local:$LPORT -> host:$STUB_PORT echoed"
else
  record forward fail "no echo response (err=$(tail -1 "$T/fwd.err"))"
fi

# 4) shell: interactive PTY session driven through a real pty.
# Piping stdin (no TTY) makes the pty relay spin/hang (observed 2027-01-02),
# so this drives the CLI through python pty exactly like a terminal.
python3 - "$VIEWER_BIN" "$T/viewer.key" "$T" "$DADDR" "$HID" >"$T/shell.out" 2>"$T/shell.err" <<'PYPTY'
import os, pty, select, signal, sys, time
v, key, t, d, hid = sys.argv[1:6]
pid, fd = pty.fork()
if pid == 0:
    os.execv(v, [v, "shell", "--key-file", key, "--loopback", "--direct-addr", d, "--timeout", "20", hid])
out = b""
deadline = time.time() + 25
sent = False
while time.time() < deadline:
    r, _, _ = select.select([fd], [], [], 0.3)
    if r:
        try:
            chunk = os.read(fd, 4096)
        except OSError:
            break
        if not chunk:
            break
        out += chunk
        if not sent and (b"% " in out or b"$ " in out or b"# " in out):
            os.write(fd, b"echo shell-mark-$((6*7))\n")
            sent = True
        elif sent and out.count(b"shell-mark-42") >= 1:
            os.write(fd, b"exit\n")
            time.sleep(0.5)
            break
try:
    os.kill(pid, signal.SIGTERM)
except ProcessLookupError:
    pass
os.close(fd)
sys.stdout.buffer.write(out)
if not sent or out.count(b"shell-mark-42") < 1:
    sys.exit(1)
PYPTY
RCS=$?
if [ "$RCS" -eq 0 ] && grep -q 'shell-mark-42' "$T/shell.out"; then
  record shell pass "pty output matched (interactive tty)"
else
  record shell fail "exit=$RCS (piped stdin without tty hangs; see LOCAL-TEST-PLAN)"
fi

TOTAL=$((PASS + FAIL))
JSON="$(cat <<EOF
{
  "schema": "aetherdesk.local-loopback-tunnel-smoke/v1",
  "generated_at": "$(date -u +%Y-%m-%dT%H:%M:%SZ)",
  "platform": "$(uname -s)-$(uname -m)",
  "host_binary": "$(basename "$HOST_BIN")",
  "viewer_binary": "$(basename "$VIEWER_BIN")",
  "config_isolated": true,
  "passed": $PASS,
  "failed": $FAIL,
  "total": $TOTAL,
  "results": [
    $(IFS=,; printf '%s\n    ' "${RESULTS[*]}")
  ]
}
EOF
)"
printf '%s\n' "$JSON"
if [ -n "$OUT_FILE" ]; then
  mkdir -p "$(dirname "$OUT_FILE")"
  printf '%s\n' "$JSON" > "$OUT_FILE"
fi
[ "$FAIL" -eq 0 ]
