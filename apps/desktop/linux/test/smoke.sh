#!/usr/bin/env bash
# Run only in a disposable Xvfb display, under the CI timeout.
set -euo pipefail
export GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1

openbox --sm-disable &
wm=$!
trap 'kill "$wm" 2>/dev/null || true' EXIT

# History mode with no sources opens a real Flutter view without a daemon.
# The runner maps the window on first-frame. Ask the WM to close that window
# and require a clean exit through requestQuit -> confirmQuit.
"$1" --trace-history &
app=$!
until wmctrl -F -c Flint 2>/dev/null; do
  kill -0 "$wm"
  kill -0 "$app"
  sleep 0.25
done
wait "$app"
