#!/usr/bin/env bash
set -euo pipefail

target="$1"
version="$2"
dist="$3"
root="$(cd "$(dirname "$0")/.." && pwd)"
assets="$root/crates/wherry/assets"
out="${CARGO_TARGET_DIR:-$root/target}/$target/release"
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
mkdir -p "$dist"
dist="$(cd "$dist" && pwd)"

docs=()
for f in README.md LICENSE-MIT LICENSE-APACHE; do
  docs+=("$root/$f")
done

linux() {
  local dir="$stage/wherry-linux-x86_64"
  mkdir -p "$dir/icons"
  cp "$out/wherry" "$dir/wherry"
  chmod 755 "$dir/wherry"
  cp "$assets/linux/wherry.desktop" "$assets/linux/install.sh" "$dir/"
  chmod 755 "$dir/install.sh"
  cp -R "$assets/hicolor" "$dir/icons/hicolor"
  cp "${docs[@]}" "$dir/"
  (cd "$stage" && tar --owner=0 --group=0 -czf "$dist/wherry-linux-x86_64.tar.gz" wherry-linux-x86_64)

  local deb="$stage/deb"
  local debver="${version//-/\~}"
  mkdir -p "$deb/DEBIAN" "$deb/usr/bin" "$deb/usr/share/applications" "$deb/usr/share/doc/wherry"
  cp "$out/wherry" "$deb/usr/bin/wherry"
  chmod 755 "$deb/usr/bin/wherry"
  cp "$assets/linux/wherry.desktop" "$deb/usr/share/applications/wherry.desktop"
  mkdir -p "$deb/usr/share/icons"
  cp -R "$assets/hicolor" "$deb/usr/share/icons/hicolor"
  cp "$root/README.md" "$deb/usr/share/doc/wherry/README.md"
  cat "$root/LICENSE-MIT" > "$deb/usr/share/doc/wherry/copyright"
  find "$deb/usr" -type d -exec chmod 755 {} +
  find "$deb/usr/share" -type f -exec chmod 644 {} +
  local kib glibc
  kib="$(du -sk "$deb/usr" | cut -f1)"
  glibc="$(objdump -T "$out/wherry" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -V | tail -1)"
  cat > "$deb/DEBIAN/control" <<CONTROL
Package: wherry
Version: $debver
Section: net
Priority: optional
Architecture: amd64
Maintainer: mikamika06 <83765241+mikamika06@users.noreply.github.com>
Installed-Size: $kib
Depends: libc6 (>= $glibc), libgcc-s1, libgl1 | libegl1, libxkbcommon0
Recommends: libx11-6, libxcursor1, libxrandr2, libxi6, libxkbcommon-x11-0, libwayland-client0, libwayland-egl1, libwayland-cursor0
Suggests: gnome-keyring | kwalletmanager
Homepage: https://github.com/mikamika06/wherry
Description: Dual-pane file transfer client for SFTP, FTP/FTPS, S3 and WebDAV
 Wherry is a FileZilla-style client in one native binary: local and remote
 panes, a transfer queue with resume and checksum checks, and a Site
 Manager that imports FileZilla's sites.
CONTROL
  dpkg-deb --root-owner-group -Zxz --build "$deb" "$dist/wherry-linux-x86_64.deb" >/dev/null
}

windows() {
  local dir="$stage/wherry-windows-x86_64"
  mkdir -p "$dir"
  cp "$out/wherry.exe" "$dir/wherry.exe"
  cp "${docs[@]}" "$dir/"
  if command -v 7z >/dev/null 2>&1; then
    (cd "$stage" && 7z a -tzip -bso0 -bsp0 "$dist/wherry-windows-x86_64.zip" wherry-windows-x86_64)
  else
    (cd "$stage" && zip -qr "$dist/wherry-windows-x86_64.zip" wherry-windows-x86_64)
  fi
}

macos() {
  local asset="$1"
  local app="$stage/Wherry.app"
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
  cp "$out/wherry" "$app/Contents/MacOS/wherry"
  chmod 755 "$app/Contents/MacOS/wherry"
  cp "$assets/wherry.icns" "$app/Contents/Resources/wherry.icns"
  cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>wherry</string>
  <key>CFBundleIconFile</key>
  <string>wherry</string>
  <key>CFBundleIdentifier</key>
  <string>io.github.mikamika06.wherry</string>
  <key>CFBundleName</key>
  <string>Wherry</string>
  <key>CFBundleDisplayName</key>
  <string>Wherry</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleShortVersionString</key>
  <string>$version</string>
  <key>CFBundleVersion</key>
  <string>$version</string>
  <key>LSMinimumSystemVersion</key>
  <string>11.0</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.developer-tools</string>
  <key>NSHumanReadableCopyright</key>
  <string>MIT or Apache-2.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key>
  <true/>
</dict>
</plist>
PLIST
  plutil -lint "$app/Contents/Info.plist"
  codesign --force --sign - "$app"
  codesign --verify --strict "$app"
  (cd "$stage" && ditto -c -k --sequesterRsrc --keepParent Wherry.app "$dist/$asset")
}

case "$target" in
  x86_64-unknown-linux-gnu) linux ;;
  x86_64-pc-windows-msvc | x86_64-pc-windows-gnu) windows ;;
  aarch64-apple-darwin) macos Wherry-macos-arm64.zip ;;
  x86_64-apple-darwin) macos Wherry-macos-x86_64.zip ;;
  *) echo "unknown target $target" >&2; exit 2 ;;
esac
ls -l "$dist"
