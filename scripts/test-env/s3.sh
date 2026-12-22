#!/usr/bin/env bash
set -euo pipefail
. "$(cd "$(dirname "$0")" && pwd)/lib.bash"
TAG="RELEASE.2025-10-15T17-29-55Z"
STAMP="minio $TAG"

find_go() {
  local g
  for g in "$(command -v go || true)" /opt/homebrew/bin/go /usr/local/go/bin/go /usr/lib/go/bin/go; do
    if [ -n "$g" ] && [ -x "$g" ]; then
      echo "$g"
      return 0
    fi
  done
  return 1
}

build() {
  local goos="$1" goarch="$2" out="$3" go tmp cache modcache built ext=''
  [ "$goos" = windows ] && ext=.exe
  if ! go="$(find_go)"; then
    echo "Go 1.24 or newer is needed to build MinIO $TAG for $goos/$goarch." >&2
    echo "Install Go, or build it elsewhere with: scripts/test-env/s3.sh cross $goos $goarch <file> and copy it to $out" >&2
    exit 1
  fi
  cache="$("$go" env GOCACHE)"
  modcache="$("$go" env GOMODCACHE)"
  tmp="$(mktemp -d)"
  echo "building MinIO $TAG for $goos/$goarch with $("$go" version)"
  set -- env GOPATH="$(native_path "$tmp")" GOBIN='' GOCACHE="$cache" GOMODCACHE="$modcache" GOFLAGS=-trimpath CGO_ENABLED=0 GOOS="$goos" GOARCH="$goarch" \
    "$go" install -p 4 -ldflags "-s -w -X github.com/minio/minio/cmd.ReleaseTag=$TAG" "github.com/minio/minio@$TAG"
  if command -v nice >/dev/null 2>&1; then
    nice -n 10 "$@"
  else
    "$@"
  fi
  if [ -f "$tmp/bin/${goos}_${goarch}/minio$ext" ]; then
    built="$tmp/bin/${goos}_${goarch}/minio$ext"
  else
    built="$tmp/bin/minio$ext"
  fi
  mkdir -p "$(dirname "$out")"
  cp "$built" "$out.tmp"
  chmod 755 "$out.tmp"
  mv "$out.tmp" "$out"
  echo "$STAMP $goos/$goarch" > "$out.version"
  chmod -R u+w "$tmp"
  rm -rf "$tmp"
}

case "${1:-host}" in
  host)
    if [ "$HOST_OS" = unknown ] || [ "$HOST_ARCH" = unknown ]; then
      echo "unsupported system $(uname -s) $(uname -m)" >&2
      exit 1
    fi
    os="$HOST_OS"
    arch="$HOST_ARCH"
    out="$ENV_DIR/bin/minio$EXE"
    if [ -x "$out" ] && [ -f "$out.version" ] && grep -qx "$STAMP $os/$arch" "$out.version"; then
      echo "MinIO $TAG already in $out"
      exit 0
    fi
    if [ -x "$out" ] && [ ! -f "$out.version" ] && "$out" --version >/dev/null 2>&1; then
      echo "using prebuilt $out ($("$out" --version | head -1))"
      exit 0
    fi
    build "$os" "$arch" "$out"
    "$out" --version | head -1
    ;;
  cross)
    build "${2:?goos}" "${3:?goarch}" "${4:?output file}"
    ;;
  *)
    echo "usage: $0 [host | cross <goos> <goarch> <file>]" >&2
    exit 2
    ;;
esac
