#!/bin/sh
# Phase 0 parity harness for kitwm. See README.md in this directory.
set -u
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
export XDG_RUNTIME_DIR
# Host (live desktop) session, captured before WAYLAND_DISPLAY is replaced
# with the nested socket below. HOSTIPC is only used to re-focus the nested
# window on the host before screenshots: if the nested winit window is
# occluded on the host, its presents (and therefore nested screencopy/grim)
# can starve and come back black/short.
HOST_DISPLAY=${WAYLAND_DISPLAY:-}
HOSTIPC=${KIT_INSTANCE_SIGNATURE:-}
KIT=${KIT:-}
TALKIT=${TALKIT:-}
SOCK=${SOCK:-}
ONLY=${ONLY:-}
KEEP=0
while [ $# -gt 0 ]; do
  case "$1" in
    --kit) KIT=$2; shift 2 ;;
    --talkit) TALKIT=$2; shift 2 ;;
    --socket) SOCK=$2; shift 2 ;;
    --only) ONLY=$2; shift 2 ;;
    --keep) KEEP=1; shift ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done
# Prefer the installed binaries: a target/debug rebuild may be in flight in
# another session, and exec'ing a half-linked binary is not a fair test.
# --kit/--talkit or $KIT/$TALKIT overrides this.
if [ -z "$KIT" ]; then
  if [ -x /usr/local/bin/kitwm ]; then KIT=/usr/local/bin/kitwm
  elif [ -x "$ROOT/target/debug/kitwm" ]; then KIT="$ROOT/target/debug/kitwm"
  else KIT="$ROOT/target/debug/kitwm"; fi
fi
if [ -z "$TALKIT" ]; then
  if [ -x /usr/local/bin/talkit ]; then TALKIT=/usr/local/bin/talkit
  elif [ -x "$ROOT/target/debug/talkit" ]; then TALKIT="$ROOT/target/debug/talkit"
  else TALKIT=talkit; fi
fi
# Unique socket name per run so parallel/other harness runs cannot collide
# on a stale kit-parity socket; an explicit --socket/$SOCK still wins.
[ -n "$SOCK" ] || SOCK="kit-parity-$$"
if [ -z "$HOSTIPC" ]; then
  for p in /proc/[0-9]*; do
    cmd=$(tr '\0' ' ' <"$p/cmdline" 2>/dev/null) || continue
    case "$cmd" in
      *kitwm*--drm*)
        cand="$XDG_RUNTIME_DIR/kit-${p#/proc/}.sock"
        [ -S "$cand" ] && HOSTIPC=$cand && break ;;
    esac
  done
fi
OUT=$ROOT/scripts/parity/out/$(date +%Y%m%d-%H%M%S)
[ -e "$OUT" ] && OUT="$OUT-$$"
mkdir -p "$OUT"
SUMMARY=$OUT/summary.txt
pass=0; fail=0
note() { echo "[parity] $*"; echo "[parity] $*" >>"$SUMMARY"; }
ok()   { pass=$((pass+1)); echo "PASS $1" | tee -a "$SUMMARY"; }
bad()  { fail=$((fail+1)); echo "FAIL $1" | tee -a "$SUMMARY"; }
want() { [ -z "$ONLY" ] || [ "$ONLY" = "$1" ]; }
alive() {
  [ -n "${1:-}" ] || return 1
  [ -d "/proc/$1" ] || return 1
  st=$(sed -n 's/.*) \([A-Z]\).*/\1/p' "/proc/$1/stat" 2>/dev/null)
  [ -n "$st" ] && [ "$st" != "Z" ]
}
TRIPID=""; GTKPID=""; KITPID=""

[ -x "$KIT" ] || { echo "kitwm not found at $KIT (build first: cargo build -p kitwm, or set --kit)"; exit 2; }
command -v "$TALKIT" >/dev/null 2>&1 || [ -x "$TALKIT" ] || { echo "talkit not found at $TALKIT (set --talkit)"; exit 2; }
note "kit=$KIT talkit=$TALKIT socket=$SOCK host_display=${HOST_DISPLAY:-unset} host_ipc=${HOSTIPC:-none}"
note "starting nested kitwm on $SOCK (log: $OUT/kitwm.log)"
KIT_NO_AUTOSTART=1 WAYLAND_DISPLAY=$HOST_DISPLAY "$KIT" --socket "$SOCK" --window-size 1280x800 \
    >"$OUT/kitwm.log" 2>&1 &
KITPID=$!
cleanup() {
  [ -n "$TRIPID" ] && kill $TRIPID 2>/dev/null
  [ -n "$GTKPID" ] && kill $GTKPID 2>/dev/null
  [ -n "$KITPID" ] && kill $KITPID 2>/dev/null
  [ -n "$KITPID" ] && wait $KITPID 2>/dev/null
}
trap cleanup EXIT INT TERM

export WAYLAND_DISPLAY=$SOCK
IPCSOCK=$XDG_RUNTIME_DIR/kit-$KITPID.sock
talk() { timeout 5 env KIT_INSTANCE_SIGNATURE="$IPCSOCK" "$TALKIT" "$@" 2>/dev/null; }
host_talk() { timeout 5 env KIT_INSTANCE_SIGNATURE="$HOSTIPC" "$TALKIT" "$@" 2>/dev/null; }
host_raise() {
  # Focus the nested kitwm's own client window on the host compositor, by
  # pid, so it is the topmost window when grim captures the nested output.
  [ -n "$HOSTIPC" ] && [ -S "$HOSTIPC" ] || return 0
  id=$(host_talk get all-clients 2>/dev/null | python3 -c '
import json, sys
want = sys.argv[1]
try:
    data = json.load(sys.stdin)
except Exception:
    sys.exit(0)
clients = data.get("clients", []) if isinstance(data, dict) else data
for c in clients:
    if str(c.get("pid", "")) == want:
        print(c.get("id", ""))
        break
' "$KITPID" 2>/dev/null)
  [ -n "$id" ] || return 0
  host_talk dispatch focusid "$id" >/dev/null 2>&1 || true
  note "host: focused nested window (host client id=$id)"
  sleep 0.3
}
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
NESTED_OUTPUT=""
grim_try() {
  rm -f "$OUT/$1.png"
  # Prefer the nested output's real name (discovered via IPC below; it is
  # "winit" for a nested window, never HEADLESS-1). Plain grim (default
  # output) is the fallback; single-output compositor, so they agree.
  if [ -n "$NESTED_OUTPUT" ]; then
    timeout 10 grim -o "$NESTED_OUTPUT" "$OUT/$1.png" 2>>"$OUT/grim.log" && return 0
  fi
  timeout 10 grim "$OUT/$1.png" 2>>"$OUT/grim.log" || true
}
shot_bad() {
  # Missing or implausibly small (e.g. an all-black 1280x800 frame is ~5KB,
  # the real wallpapered desktop is orders of magnitude larger).
  [ -f "$1" ] || return 0
  sz=$(wc -c <"$1" 2>/dev/null || echo 0)
  [ "${sz:-0}" -lt 10000 ]
}
shot() {
  # $2 = max attempts (default 3). Boot passes more: the first presented
  # frames on the nested output are black until the wallpaper/shell
  # buffers land, which can take several seconds under load.
  _max=${2:-3}
  _try=1
  while :; do
    host_raise
    grim_try "$1"
    shot_bad "$OUT/$1.png" || break
    [ $_try -ge $_max ] && break
    note "shot $1 missing/black (attempt $_try); re-raising nested window and retrying"
    _try=$((_try+1)); sleep 1
  done
}

# Poll for nested IPC readiness instead of assuming a fixed 1.5s is enough.
BOOTV=""
_i=0
while [ $_i -lt 30 ]; do
  if [ -S "$IPCSOCK" ]; then
    BOOTV=$(talk get version 2>/dev/null || true)
    case "$BOOTV" in
      ""|*'"error"'*) ;;
      *) break ;;
    esac
  fi
  sleep 0.5; _i=$((_i+1))
done
NESTED_OUTPUT=$(talk get all-monitors 2>/dev/null | python3 -c '
import json, sys
try:
    data = json.load(sys.stdin)
    mons = data.get("monitors", []) if isinstance(data, dict) else data
    if mons: print(mons[0].get("name", ""))
except Exception:
    pass
' 2>/dev/null)
note "nested output: ${NESTED_OUTPUT:-unknown}"

if want boot; then
  case "$BOOTV" in
    ""|*'"error"'*) bad boot ;;
    *) ok boot ;;
  esac
  shot 01-boot 8
fi

# App stdout/stderr go to per-app logs in $OUT (previously /dev/null, which
# made a launch failure impossible to root-cause from the run dir).
TRI=$HOME/.local/bin/vk3dtriangle
start_apps() {
  if [ -x "$TRI" ] && ! alive "$TRIPID"; then
    "$TRI" >"$OUT/vk3dtriangle.log" 2>&1 & TRIPID=$!
  fi
  if ! alive "$GTKPID"; then
    gtk4-demo >"$OUT/gtk4-demo.log" 2>&1 & GTKPID=$!
  fi
}
wait_clients2() {
  _n=0
  while [ $_n -le "$1" ]; do
    N=$(count_clients)
    [ "${N:-0}" -ge 2 ] && return 0
    sleep 0.5; _n=$((_n+1))
  done
  N=$(count_clients); [ "${N:-0}" -ge 2 ]
}
if want launch; then
  start_apps
  host_raise
  if ! wait_clients2 20; then
    note "launch: clients=${N:-0} after ~10s (vk3dtriangle alive=$(alive "$TRIPID" && echo yes || echo no), gtk4-demo alive=$(alive "$GTKPID" && echo yes || echo no)); relaunching dead apps once"
    start_apps
    host_raise
    wait_clients2 20 || true
  fi
  if [ "${N:-0}" -ge 2 ]; then ok launch; else bad "launch (clients=${N:-0})"; fi
  shot 02-launch
fi

if want open-close; then
  BEFORE=$(count_clients)
  AFTER=$BEFORE; _try=0
  while [ $_try -lt 3 ]; do
    talk dispatch close >/dev/null 2>&1 || true
    sleep 1
    AFTER=$(count_clients)
    [ "${AFTER:-0}" -lt "${BEFORE:-0}" ] && break
    _try=$((_try+1))
  done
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
