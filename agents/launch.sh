#!/usr/bin/env bash
# Starts the server (unless it is already up) and opens a fullscreen view on the left monitor.
# Usage: ./launch.sh [mycelium|garden]   (default: mycelium)
#   AGENTS_PORT=47321         server port
#   AGENTS_GEOM=WxH+X+Y       window geometry (default: the monitor at x=0)
#   AGENTS_CHROME_FLAGS=...   extra Chrome flags
set -euo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
PORT="${AGENTS_PORT:-47321}"
PAGE="${1:-mycelium}"
STATE="${XDG_CACHE_HOME:-$HOME/.cache}/better-htop-agents"
mkdir -p "$STATE"
export DISPLAY="${DISPLAY:-:1}" XAUTHORITY="${XAUTHORITY:-/run/user/$(id -u)/gdm/Xauthority}"

# Run detached in its own systemd scope when possible, so the process outlives whoever
# launched it (a terminal, an SSH session, or an agent whose session gets cleaned up).
detach() {
  if command -v systemd-run >/dev/null && systemd-run --user --scope --quiet --collect true >/dev/null 2>&1; then
    systemd-run --user --scope --quiet --collect --unit="better-htop-agents-$1-$$" -- "${@:2}"
  else
    setsid nohup "${@:2}"
  fi
}

if ! curl -fsS -o /dev/null --max-time 1 "http://127.0.0.1:$PORT/"; then
  AGENTS_PORT="$PORT" detach server python3 "$DIR/server.py" >"$STATE/server.log" 2>&1 < /dev/null &
  for _ in $(seq 20); do curl -fsS -o /dev/null --max-time 1 "http://127.0.0.1:$PORT/" && break; sleep 0.2; done
fi

# Close a previous window (only the one using this profile)
pkill -f -- "--user-data-dir=$STATE/chrome" 2>/dev/null && sleep 1 || true

GEOM="${AGENTS_GEOM:-$(xrandr --query | awk '/ connected/ { for (i=1;i<=NF;i++) if ($i ~ /^[0-9]+x[0-9]+\+0\+/) { print $i; exit } }')}"
W="${GEOM%%x*}"; rest="${GEOM#*x}"; H="${rest%%+*}"; rest="${rest#*+}"; X="${rest%%+*}"; Y="${rest#*+}"

detach chrome google-chrome \
  --user-data-dir="$STATE/chrome" --no-first-run --no-default-browser-check \
  --window-position="$X,$Y" --window-size="$W,$H" --kiosk \
  --disable-features=Translate --simulate-outdated-no-au='Tue, 31 Dec 2099 23:59:59 GMT' \
  --noerrdialogs --disable-session-crashed-bubble --hide-crash-restore-bubble \
  ${AGENTS_CHROME_FLAGS:-} "http://127.0.0.1:$PORT/$PAGE" \
  >"$STATE/chrome.log" 2>&1 < /dev/null &
echo "http://127.0.0.1:$PORT/$PAGE  window at $GEOM"
