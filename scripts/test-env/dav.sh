#!/usr/bin/env bash
set -euo pipefail
. "$(cd "$(dirname "$0")" && pwd)/lib.bash"
RCLONE_VERSION="v1.75.0"
WSGIDAV_VERSION="4.4.1"
mkdir -p "$ENV_DIR/bin"
PY="$(ensure_venv)"
RCLONE="$ENV_DIR/bin/rclone$EXE"

rclone_ok() {
  [ -x "$RCLONE" ] && "$RCLONE" version >/dev/null 2>&1
}

if ! rclone_ok; then
  rm -f "$RCLONE"
  SYSTEM_RCLONE="$(command -v rclone || true)"
  if [ "$HOST_OS" != windows ] && [ -n "$SYSTEM_RCLONE" ] && "$SYSTEM_RCLONE" version >/dev/null 2>&1; then
    ln -s "$SYSTEM_RCLONE" "$RCLONE"
  else
    case "$HOST_OS-$HOST_ARCH" in
      linux-amd64) PLATFORM="linux-amd64" ;;
      linux-arm64) PLATFORM="linux-arm64" ;;
      darwin-arm64) PLATFORM="osx-arm64" ;;
      darwin-amd64) PLATFORM="osx-amd64" ;;
      windows-amd64) PLATFORM="windows-amd64" ;;
      windows-arm64) PLATFORM="windows-arm64" ;;
      *) echo "unsupported platform $(uname -s)-$(uname -m)" >&2; exit 1 ;;
    esac
    NAME="rclone-$RCLONE_VERSION-$PLATFORM"
    TMP="$(mktemp -d)"
    curl -fsSL --retry 3 -o "$TMP/$NAME.zip" "https://downloads.rclone.org/$RCLONE_VERSION/$NAME.zip"
    "$PY" -I -c 'import sys, zipfile; zipfile.ZipFile(sys.argv[1]).extract(sys.argv[2], sys.argv[3])' \
      "$(native_path "$TMP/$NAME.zip")" "$NAME/rclone$EXE" "$(native_path "$TMP")"
    cp "$TMP/$NAME/rclone$EXE" "$RCLONE.tmp"
    chmod 755 "$RCLONE.tmp"
    mv "$RCLONE.tmp" "$RCLONE"
    rm -rf "$TMP"
  fi
fi
"$RCLONE" version | head -1

if ! "$PY" -c 'import wsgidav, cheroot' >/dev/null 2>&1; then
  "$PY" -m pip install --quiet --disable-pip-version-check "wsgidav==$WSGIDAV_VERSION" cheroot
fi
"$PY" -c 'import wsgidav; print("wsgidav", wsgidav.__version__)'
