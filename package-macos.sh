#!/bin/bash
set -eu
cd "$(dirname "$0")"
[ "$(uname -s) $(uname -m)" = "Darwin arm64" ] || { echo "package-macos.sh needs macOS on Apple Silicon" >&2; exit 1; }
v=$(grep -m1 -E '^version *=' Cargo.toml | sed -E 's/.*"(.+)".*/\1/')
cargo build --release --locked
cd target/release
app="Save URLs.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" SaveUrls.iconset
cp SaveUrls "$app/Contents/MacOS/"
for n in 16 32 128 256 512; do
  sips -z "$n" "$n" ../../assets/icon.png --out "SaveUrls.iconset/icon_${n}x${n}.png" >/dev/null
  if [ "$n" -lt 512 ]; then sips -z "$((2*n))" "$((2*n))" ../../assets/icon.png --out "SaveUrls.iconset/icon_${n}x${n}@2x.png" >/dev/null; fi
done
iconutil -c icns SaveUrls.iconset -o "$app/Contents/Resources/SaveUrls.icns"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>SaveUrls</string>
<key>CFBundleIdentifier</key><string>local.save-urls</string>
<key>CFBundleName</key><string>Save URLs</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$v</string>
<key>CFBundleVersion</key><string>$v</string>
<key>CFBundleIconFile</key><string>SaveUrls.icns</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --sign - "$app"
codesign --verify --strict "$app"
COPYFILE_DISABLE=1 tar -czf SaveUrls-macos-arm64.tar.gz "$app"
