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

# The local daemon (`scry --server-daemon`) runs from a copy in a helper bundle with its own ID
# (client-server.md 5.1): its menu bar item makes it an AppKit app, and run from Scry.app macOS
# would take it for Scry, so opening Scry would only activate it. Signing needs a real file here.
HELPER="$APP/Contents/Helpers/Scry Server.app"
mkdir -p "$HELPER/Contents/MacOS"
cp target/release/scry "$HELPER/Contents/MacOS/scry"
cat > "$HELPER/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>               <string>Scry Server</string>
    <key>CFBundleIdentifier</key>         <string>dev.scry.Scry.server</string>
    <key>CFBundleExecutable</key>         <string>scry</string>
    <key>CFBundlePackageType</key>        <string>APPL</string>
    <key>CFBundleShortVersionString</key> <string>$VERSION</string>
    <key>CFBundleVersion</key>            <string>$VERSION</string>
    <key>LSMinimumSystemVersion</key>     <string>13.0</string>
    <key>LSUIElement</key>                <true/>
</dict>
</plist>
PLIST

# The server for remote hosts (client-server.md 6.5), uploaded over SSH on first connect. A target
# whose toolchain is missing is skipped with a warning; remote hosts of that kind then can't be
# opened from this build. Linux needs Zig (libghostty-vt has no prebuilt Linux library):
# `brew install zig && cargo install cargo-zigbuild`.
SERVERS="$APP/Contents/Resources/servers"
mkdir -p "$SERVERS"
for TARGET in aarch64-apple-darwin x86_64-apple-darwin x86_64-unknown-linux-gnu; do
    if ! rustup target list --installed | grep -qx "$TARGET"; then
        echo "warning: skipping scry-server for $TARGET (rustup target add $TARGET)" >&2
        continue
    fi
    case "$TARGET" in
        *-linux-*)
            if ! command -v cargo-zigbuild >/dev/null || ! command -v zig >/dev/null; then
                echo "warning: skipping scry-server for $TARGET (needs zig and cargo-zigbuild)" >&2
                continue
            fi
            cargo zigbuild --release -p scry-server --target "$TARGET" ;;
        *)
            cargo build --release -p scry-server --target "$TARGET" ;;
    esac
    mkdir -p "$SERVERS/$TARGET"
    cp "target/$TARGET/release/scry-server" "$SERVERS/$TARGET/scry-server"
done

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

# Inside out: the helper is sealed into the app's signature.
codesign --force --sign - "$HELPER" >/dev/null 2>&1
codesign --force --sign - "$APP" >/dev/null 2>&1
echo "Built $APP ($(du -sh "$APP" | cut -f1))"

if [ "${1:-}" = "--install" ]; then
    rm -rf /Applications/Scry.app
    cp -R "$APP" /Applications/Scry.app
    echo "Installed /Applications/Scry.app"
fi
