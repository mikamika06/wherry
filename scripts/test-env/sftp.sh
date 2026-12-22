#!/usr/bin/env bash
set -euo pipefail
. "$(cd "$(dirname "$0")" && pwd)/lib.bash"
PY="$(ensure_venv)"
mkdir -p "$ENV_DIR/bin"
if ! "$PY" -c "import asyncssh" >/dev/null 2>&1; then
  "$PY" -m pip install --quiet --disable-pip-version-check "asyncssh>=2.14,<3"
fi
"$PY" -c "import asyncssh; print('asyncssh', asyncssh.__version__)"
if [ "$HOST_OS" = windows ]; then
  echo "sftp: the OpenSSH sshd tests are skipped on Windows; the asyncssh tests need only the venv"
  exit 0
fi
missing=()
[ -x /usr/sbin/sshd ] || missing+=("/usr/sbin/sshd")
for tool in ssh-keygen ssh-agent ssh-add sftp scp; do
  command -v "$tool" >/dev/null 2>&1 || missing+=("$tool")
done
if [ "${#missing[@]}" -gt 0 ]; then
  echo "missing OpenSSH tools: ${missing[*]}" >&2
  if [ "$HOST_OS" = linux ]; then
    echo "install them with: apt-get install -y openssh-server openssh-client" >&2
  fi
  exit 1
fi
echo "sftp test tools ready: $(/usr/sbin/sshd -V 2>&1 | head -1)"
