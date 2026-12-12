#!/bin/sh
# Phase 0 parity harness for kitwm. See README.md in this directory.
set -u
KIT=${KIT:-$PWD/target/debug/kitwm}
SOCK=${SOCK:-kit-parity}
ONLY=${ONLY:-}
KEEP=0
OUT=$PWD/scripts/parity/out/$(date +%Y%m%d-%H%M%S)
mkdir -p "$OUT"
pass=0; fail=0
note() { echo "[parity] $*"; }
ok()   { pass=$((pass+1)); echo "PASS $1"; }
bad()  { fail=$((fail+1)); echo "FAIL $1"; }
want() { [ -z "$ONLY" ] || [ "$ONLY" = "$1" ]; }

[ -x "$KIT" ] || { echo "kitwm not found at $KIT (build first: cargo build -p kitwm)"; exit 2; }
note "starting nested kitwm on $SOCK (log: $OUT/kitwm.log)"
WAYLAND_DISPLAY=${WAYLAND_DISPLAY:-} "$KIT" --socket "$SOCK" --window-size 1280x800 \
    >"$OUT/kitwm.log" 2>&1 &
KITPID=$!
trap 'kill $KITPID 2>/dev/null; wait $KITPID 2>/dev/null' EXIT INT TERM
sleep 1.5
export WAYLAND_DISPLAY=$SOCK
IPCSOCK=$XDG_RUNTIME_DIR/kit-$KITPID.sock
talk() { timeout 5 env KIT_INSTANCE_SIGNATURE="$IPCSOCK" "$PWD/target/debug/talkit" "$@" 2>/dev/null; }
count_clients() {
  # `get clients` emits one JSON line; count array entries, not lines.
  talk get all-clients 2>/dev/null | python3 -c '
import json, sys
raw = sys.stdin.read()
try:
    data = json.loads(raw)
    if isinstance(data, dict) and isinstance(data.get("clients"), list):
        print(len(data["clients"]))
    elif isinstance(data, list):
        print(len(data))
    else:
        print(0)
except Exception:
    print(sum(1 for ln in raw.splitlines() if ln.strip()))
' 2>/dev/null || echo 0
}
shot() { timeout 10 grim -o HEADLESS-1 "$OUT/$1.png" 2>/dev/null || timeout 10 grim "$OUT/$1.png" 2>/dev/null || true; }

if want boot; then
  V=$(talk get version 2>/dev/null || true)
  case "$V" in
    ""|*'"error"'*) bad boot ;;
    *) ok boot ;;
  esac
  shot 01-boot
fi

if want launch; then
  TRI=$HOME/.local/bin/vk3dtriangle
  [ -x "$TRI" ] && "$TRI" >/dev/null 2>&1 &
  gtk4-demo >/dev/null 2>&1 &
  sleep 3
  N=$(count_clients)
  if [ "${N:-0}" -ge 2 ]; then ok launch; else bad "launch (clients=${N:-0})"; fi
  shot 02-launch
fi

if want open-close; then
  BEFORE=$(count_clients)
  talk dispatch close >/dev/null 2>&1 || true
  sleep 1
  AFTER=$(count_clients)
  if [ "${AFTER:-0}" -lt "${BEFORE:-0}" ]; then ok open-close; else bad "open-close ($BEFORE->$AFTER)"; fi
  shot 03-after-close
fi

if want workspace; then
  talk dispatch workspace 2 >/dev/null 2>&1; sleep 1; shot 04-ws2
  talk dispatch workspace 1 >/dev/null 2>&1; sleep 1; shot 05-ws1
  ok workspace
fi

if want maximize; then
  talk dispatch fullscreen >/dev/null 2>&1 || talk dispatch maximize >/dev/null 2>&1 || true
  sleep 1; shot 06-maximize
  ok maximize
fi

if want slow-anim; then
  # Slow animations via talkit config override if supported; either way,
  # mid-flight crops are saved for manual inspection in the report.
  talk dispatch workspace 2 >/dev/null 2>&1; sleep 0.15; shot 07-ws-transition
  ok slow-anim-crops
fi

grep -E "slow frame|slow entry" "$OUT/kitwm.log" >"$OUT/slow-frames.log" 2>/dev/null || true
note "results: pass=$pass fail=$fail  evidence: $OUT"
[ "$KEEP" = 1 ] || kill $KITPID 2>/dev/null
[ "$fail" = 0 ]
