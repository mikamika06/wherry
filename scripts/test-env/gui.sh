#!/usr/bin/env bash
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib.bash"
bash "$HERE/sftp.sh"
case "$HOST_OS" in
  linux)
    missing=()
    for tool in xvfb-run xdotool import xclip; do
      command -v "$tool" >/dev/null 2>&1 || missing+=("$tool")
    done
    if [ "${#missing[@]}" -gt 0 ]; then
      echo "gui: ${missing[*]} not found; no test needs them, only manual screenshots do (apt-get install -y xvfb xdotool imagemagick xclip)"
    else
      echo "gui: xvfb-run, xdotool, import and xclip are present"
    fi
    ;;
  darwin)
    echo "gui: nothing more to install on macOS; screenshots use screencapture"
    ;;
  *)
    echo "gui: nothing more to install on $(uname -s)"
    ;;
esac
