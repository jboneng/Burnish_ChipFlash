#!/usr/bin/env bash
# Build "Burnish ChipFlash.app" as a universal binary and wrap it in a disk image.
# Usage: packaging/macos/make-dmg.sh <version>
# Expects release builds for both Mac targets under target/.
set -euo pipefail

version="$1"
name="Burnish ChipFlash"
stage="target/dmg"
app="$stage/$name.app"

rm -rf "$stage"
mkdir -p "$app/Contents/MacOS" dist

lipo -create -output "$app/Contents/MacOS/burnish-chipflash" \
    target/aarch64-apple-darwin/release/burnish-chipflash \
    target/x86_64-apple-darwin/release/burnish-chipflash

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>$name</string>
    <key>CFBundleDisplayName</key><string>$name</string>
    <key>CFBundleIdentifier</key><string>io.github.jboneng.burnish-chipflash</string>
    <key>CFBundleExecutable</key><string>burnish-chipflash</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# Not signed with a developer certificate; an ad-hoc signature lets it run on Apple silicon.
codesign --force --deep --sign - "$app"

cp LICENSE "$stage/LICENSE.txt"
ln -s /Applications "$stage/Applications"

out="dist/BurnishChipFlash-$version-macos-universal.dmg"
rm -f "$out"
hdiutil create -volname "$name" -srcfolder "$stage" -ov -format UDZO "$out"
echo "Wrote $out"
