#!/bin/sh
set -eu
cd "$(dirname "$0")"
python3 tools/setup_ffmpeg_runtime.py
python3 tools/setup_usd_runtime.py
cargo build --release --locked
app="../dist/Beaver3D.app"
mkdir -p "$app/Contents/MacOS"
# Rename a new inode into place: do not truncate a running app's executable.
next_binary="$app/Contents/MacOS/.Beaver3D-$$"
next_converter="$app/Contents/MacOS/.beaver-legacy-archive-$$"
trap 'rm -f "$next_binary" "$next_converter" "$app/Contents/Info.plist.next"' EXIT
cp target/release/beaver3d-rust "$next_binary"
swiftc -target "$(uname -m)-apple-macosx14.0" -O \
    -module-cache-path "$(pwd -P)/target/legacy-swift-modules" \
    tools/LegacyArchive.swift tools/LegacyMaterial.swift -o "$next_converter"
mv -f "$next_binary" "$app/Contents/MacOS/Beaver3D"
mv -f "$next_converter" "$app/Contents/MacOS/beaver-legacy-archive"
cat > "$app/Contents/Info.plist.next" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Beaver3D</string>
<key>CFBundleIdentifier</key><string>studio.beaver3d.rust</string>
<key>CFBundleName</key><string>Beaver3D</string>
<key>CFBundleDisplayName</key><string>Beaver3D</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleIconFile</key><string>Beaver3D.icns</string>
<key>CFBundleShortVersionString</key><string>0.11.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>CFBundleDocumentTypes</key><array>
    <dict>
        <key>CFBundleTypeName</key><string>Beaver3D Project</string>
        <key>CFBundleTypeIconFile</key><string>Beaver3DProject.icns</string>
        <key>CFBundleTypeRole</key><string>Editor</string>
        <key>LSHandlerRank</key><string>Owner</string>
        <key>LSItemContentTypes</key><array><string>studio.beaver3d.project</string></array>
        <key>LSTypeIsPackage</key><true/>
    </dict>
    <dict>
        <key>CFBundleTypeName</key><string>GoZ Transfer</string>
        <key>CFBundleTypeRole</key><string>Viewer</string>
        <key>CFBundleTypeExtensions</key><array><string>beavergoz</string><string>goz</string></array>
    </dict>
</array>
<key>UTExportedTypeDeclarations</key><array>
    <dict>
        <key>UTTypeIdentifier</key><string>studio.beaver3d.project</string>
        <key>UTTypeDescription</key><string>Beaver3D Project</string>
        <key>UTTypeConformsTo</key><array><string>com.apple.package</string><string>public.content</string></array>
        <key>UTTypeIconFile</key><string>Beaver3DProject.icns</string>
        <key>UTTypeTagSpecification</key><dict>
            <key>public.filename-extension</key><array><string>beaver</string></array>
        </dict>
    </dict>
</array>
</dict></plist>
PLIST
mv -f "$app/Contents/Info.plist.next" "$app/Contents/Info.plist"
mkdir -p "$app/Contents/Resources/OpenUSD"
# Replace the folder so no file from an older runtime remains; a running
# encoder keeps its unlinked executable.
rm -rf "$app/Contents/Resources/FFmpeg"
mkdir -p "$app/Contents/Resources/FFmpeg"
cp -p .runtime/ffmpeg/* "$app/Contents/Resources/FFmpeg/"
cp licenses/Adobe-OpenPBR.txt licenses/Tabler-Icons.txt "$app/Contents/Resources/"
mkdir -p "$app/Contents/Resources/licenses"
cp ../LICENSE ../THIRD_PARTY_NOTICES.md "$app/Contents/Resources/"
cp licenses/*.txt "$app/Contents/Resources/licenses/"
cp vendor/glm/LICENSE "$app/Contents/Resources/licenses/GLM.txt"
cp vendor/openpbr/LICENSE "$app/Contents/Resources/licenses/OpenPBR.txt"
cp licenses/rust-supplemental/ufbx/LICENSE.txt "$app/Contents/Resources/licenses/Ufbx.txt"
# Build all standard and Retina icon sizes from the approved artwork.
build_icon() {
    source="$1"
    icon_name="$2"
    iconset="target/$icon_name.iconset"
    mkdir -p "$iconset"
    for size in 16 32 128 256 512; do
        sips -z "$size" "$size" "$source" --out "$iconset/icon_${size}x${size}.png" >/dev/null
        retina=$((size * 2))
        sips -z "$retina" "$retina" "$source" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
    done
    python3 - "$iconset" "target/$icon_name.icns" <<'PYTHON'
from pathlib import Path
from struct import pack
import sys

iconset, output = map(Path, sys.argv[1:])
formats = (
    (b"icp4", 16, ""), (b"icp5", 32, ""),
    (b"ic07", 128, ""), (b"ic08", 256, ""), (b"ic09", 512, ""),
    (b"ic11", 16, "@2x"), (b"ic12", 32, "@2x"),
    (b"ic13", 128, "@2x"), (b"ic14", 256, "@2x"), (b"ic10", 512, "@2x"),
)
chunks = []
for kind, size, scale in formats:
    png = (iconset / f"icon_{size}x{size}{scale}.png").read_bytes()
    # ICNS chunk lengths include their eight-byte header.
    chunks.append(pack(">4sI", kind, len(png) + 8) + png)
payload = b"".join(chunks)
output.write_bytes(pack(">4sI", b"icns", len(payload) + 8) + payload)
PYTHON
    cp "target/$icon_name.icns" "$app/Contents/Resources/$icon_name.icns"
}
build_icon assets/beaver-app-icon-v1.png Beaver3D
build_icon assets/beaver-project-icon.png Beaver3DProject
python3 - "$app/Contents/Resources/OpenUSD/python" <<'PYTHON'
import json, pathlib, shutil, sys, uuid
runtime=pathlib.Path('.runtime')
prefix=runtime/json.loads((runtime/'runtime.json').read_text())['prefix']
destination=pathlib.Path(sys.argv[1])
stamp=(runtime/'runtime.json').read_text()
if not (destination/'.beaver-runtime.json').exists() or (destination/'.beaver-runtime.json').read_text()!=stamp:
    staging=destination.with_name('.python-'+uuid.uuid4().hex)
    shutil.copytree(prefix,staging,symlinks=True)
    (staging/'.beaver-runtime.json').write_text(stamp)
    if destination.exists():
        # Retain the previous runtime: a worker in a running app may still use it.
        destination.rename(destination.with_name('.previous-python-'+uuid.uuid4().hex))
    staging.rename(destination)
PYTHON
codesign --force --deep --sign - "$app"
touch "$app"
printf 'Built %s\n' "$app"
