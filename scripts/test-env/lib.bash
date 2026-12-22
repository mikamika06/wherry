WHERRY_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
ENV_DIR="${WHERRY_TEST_ENV:-$WHERRY_ROOT/.test-env}"

case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*) HOST_OS=windows; EXE=.exe ;;
  Darwin) HOST_OS=darwin; EXE= ;;
  Linux) HOST_OS=linux; EXE= ;;
  *) HOST_OS=unknown; EXE= ;;
esac

case "$(uname -m)" in
  arm64|aarch64) HOST_ARCH=arm64 ;;
  x86_64|amd64) HOST_ARCH=amd64 ;;
  *) HOST_ARCH=unknown ;;
esac
export HOST_OS HOST_ARCH EXE

native_path() {
  if [ "$HOST_OS" = windows ] && command -v cygpath >/dev/null 2>&1; then
    cygpath -m "$1"
  else
    printf '%s\n' "$1"
  fi
}

find_python() {
  local c
  for c in python3 python py; do
    if command -v "$c" >/dev/null 2>&1 && "$c" -c 'import sys; sys.exit(0 if sys.version_info >= (3, 9) else 1)' >/dev/null 2>&1; then
      command -v "$c"
      return 0
    fi
  done
  echo "Python 3.9 or newer is needed: install it so that python3 or python is on PATH" >&2
  return 1
}

venv_python() {
  if [ -x "$ENV_DIR/venv/Scripts/python.exe" ]; then
    printf '%s\n' "$ENV_DIR/venv/Scripts/python.exe"
  else
    printf '%s\n' "$ENV_DIR/venv/bin/python"
  fi
}

ensure_venv() {
  local base py
  py="$(venv_python)"
  if [ ! -x "$py" ]; then
    base="$(find_python)"
    mkdir -p "$ENV_DIR"
    "$base" -m venv "$ENV_DIR/venv"
    py="$(venv_python)"
    "$py" -m pip install --quiet --disable-pip-version-check --upgrade pip
  fi
  printf '%s\n' "$py"
}
