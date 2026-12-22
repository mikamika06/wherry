#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
prefix=${PREFIX:-$HOME/.local}
if [ "${1:-}" = "--uninstall" ]; then
  rm -f "$prefix/bin/wherry" "$prefix/share/applications/wherry.desktop"
  for f in "$prefix"/share/icons/hicolor/*/apps/wherry.png; do rm -f "$f"; done
  echo "Removed Wherry from $prefix"
  exit 0
fi
mkdir -p "$prefix/bin" "$prefix/share/applications"
cp "$here/wherry" "$prefix/bin/wherry"
chmod 755 "$prefix/bin/wherry"
for dir in "$here"/icons/hicolor/*/apps; do
  size=$(basename "$(dirname "$dir")")
  mkdir -p "$prefix/share/icons/hicolor/$size/apps"
  cp "$dir/wherry.png" "$prefix/share/icons/hicolor/$size/apps/wherry.png"
done
sed "s|^Exec=.*|Exec=$prefix/bin/wherry|" "$here/wherry.desktop" > "$prefix/share/applications/wherry.desktop"
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$prefix/share/applications" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t "$prefix/share/icons/hicolor" >/dev/null 2>&1 || true
fi
echo "Installed Wherry to $prefix/bin/wherry with a menu entry."
case ":$PATH:" in
  *":$prefix/bin:"*) ;;
  *) echo "Add $prefix/bin to your PATH to start it as 'wherry' from a terminal." ;;
esac
