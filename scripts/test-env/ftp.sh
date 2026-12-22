#!/usr/bin/env bash
set -euo pipefail
. "$(cd "$(dirname "$0")" && pwd)/lib.bash"
PY="$(ensure_venv)"
if "$PY" -c 'import pyftpdlib, OpenSSL, cryptography' >/dev/null 2>&1; then
  echo "ftp: pyftpdlib, pyOpenSSL and cryptography are installed"
else
  "$PY" -m pip install --quiet --disable-pip-version-check 'pyftpdlib>=2.0,<3' 'pyOpenSSL>=24' 'cryptography>=42'
  "$PY" -c 'import pyftpdlib, OpenSSL, cryptography; print("ftp: pyftpdlib", pyftpdlib.__ver__, "pyOpenSSL", OpenSSL.__version__, "cryptography", cryptography.__version__)'
fi
