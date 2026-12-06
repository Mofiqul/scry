#!/bin/sh
# Builds build/Scry.app: release binary, Info.plist, icon, ad-hoc signature.
# Usage: scripts/bundle.sh [--install]   (--install copies it to /Applications)
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP="$ROOT/build/Scry.app"
ICON_PNG="$ROOT/crates/scry-app/assets/icon/scry-1024.png"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"

cd "$ROOT"
cargo build --release -p scry-app

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/scry "$APP/Contents/MacOS/scry"

# Icon: every size macOS asks for, from the 1024-px master (regenerate it with scripts/make-icon.swift).
ICONSET="$ROOT/build/Scry.iconset"
rm -rf "$ICONSET" && mkdir -p "$ICONSET"
for size in 16 32 128 256 512; do
    sips -z $size $size "$ICON_PNG" --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
    sips -z $((size * 2)) $((size * 2)) "$ICON_PNG" --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/Scry.icns"
rm -rf "$ICONSET"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>               <string>Scry</string>
    <key>CFBundleDisplayName</key>        <string>Scry</string>
    <key>CFBundleIdentifier</key>         <string>dev.scry.Scry</string>
    <key>CFBundleExecutable</key>         <string>scry</string>
    <key>CFBundleIconFile</key>           <string>Scry</string>
    <key>CFBundlePackageType</key>        <string>APPL</string>
    <key>CFBundleShortVersionString</key> <string>$VERSION</string>
    <key>CFBundleVersion</key>            <string>$VERSION</string>
    <key>LSMinimumSystemVersion</key>     <string>13.0</string>
    <key>LSApplicationCategoryType</key>  <string>public.app-category.developer-tools</string>
    <key>NSHighResolutionCapable</key>    <true/>
    <!-- Folders can be dropped on the Dock icon or opened with Finder's "Open With". -->
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key>   <string>Folder</string>
            <key>CFBundleTypeRole</key>   <string>Viewer</string>
            <key>LSHandlerRank</key>      <string>Alternate</string>
            <key>LSItemContentTypes</key> <array><string>public.folder</string></array>
        </dict>
    </array>
</dict>
</plist>
PLIST

codesign --force --sign - "$APP" >/dev/null 2>&1
echo "Built $APP ($(du -sh "$APP" | cut -f1))"

if [ "${1:-}" = "--install" ]; then
    rm -rf /Applications/Scry.app
    cp -R "$APP" /Applications/Scry.app
    echo "Installed /Applications/Scry.app"
fi
