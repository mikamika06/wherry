#!/usr/bin/env bash
set -euo pipefail
. "$(cd "$(dirname "$0")" && pwd)/test-env/lib.bash"
export WHERRY_TEST_ENV="$ENV_DIR"
mkdir -p "$WHERRY_TEST_ENV/bin"
PY="$(ensure_venv)"
"$PY" --version
for part in "$WHERRY_ROOT"/scripts/test-env/*.sh; do
  [ -e "$part" ] || continue
  echo "== $(basename "$part")"
  bash "$part"
done
echo "test environment ready in $WHERRY_TEST_ENV"
