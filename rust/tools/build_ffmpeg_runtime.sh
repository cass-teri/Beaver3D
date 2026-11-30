#!/bin/sh
# Build the FFmpeg that Sequence Export runs: FFmpeg with libx264 and only the
# components Beaver3D uses. The archive carries the executable, its complete
# corresponding source (the FFmpeg and x264 source archives and this script),
# its licenses and its build configuration.
# .github/workflows/ffmpeg-runtime.yml runs this for every platform and
# publishes the archives that setup_ffmpeg_runtime.py downloads.
#
# Usage: build_ffmpeg_runtime.sh TARGET OUTPUT_DIRECTORY
#   linux-x86_64, linux-aarch64  in Alpine Linux, for a static musl executable
#   macos-arm64, macos-x86_64    on macOS with Xcode's clang
#   windows-x86_64               on Debian or Ubuntu with MinGW-w64 (win32 threads)
# Needs make, pkg-config, git, curl, xz, and NASM for x86_64 targets.
set -eu

FFMPEG_VERSION=7.1.5
FFMPEG_SHA256=de668509caf9e35e3cd162473441fdb29538c6d96ed080292b3cf9e6fc5d558f
# The x264 stable branch on 2025-06-08; x264 publishes no release archives.
X264_COMMIT=b35605ace3ddf7c1a5d67a2eb553f034aef41d55
REVISION=1
RELEASE=ffmpeg-runtime-$FFMPEG_VERSION-$REVISION

if [ $# -ne 2 ]; then
    echo "usage: $0 TARGET OUTPUT_DIRECTORY" >&2
    exit 2
fi
target=$1
script=$(cd "$(dirname "$0")" && pwd)/$(basename "$0")
mkdir -p "$2"
output=$(cd "$2" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
package=$work/package
prefix=$work/prefix
mkdir -p "$package" "$prefix"
jobs=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1
}

exe=ffmpeg
cc=cc
cflags=
ldflags=
x264_flags=
ffmpeg_flags=
case $target in
    linux-x86_64 | linux-aarch64)
        x264_flags=--enable-pic
        ffmpeg_flags=--enable-pthreads
        ldflags=-static
        ;;
    macos-arm64 | macos-x86_64)
        arch=${target#macos-}
        cc=clang
        # Beaver3D.app declares macOS 11.0 (build-macos.sh).
        cflags="-arch $arch -mmacosx-version-min=11.0"
        ldflags=$cflags
        if [ "$arch" = arm64 ]; then x264_host=aarch64-apple-darwin; else x264_host=x86_64-apple-darwin; fi
        x264_flags="--enable-pic --host=$x264_host"
        ffmpeg_flags="--enable-cross-compile --target-os=darwin --arch=$arch --enable-pthreads"
        ;;
    windows-x86_64)
        exe=ffmpeg.exe
        host=x86_64-w64-mingw32
        # The win32 thread model needs no winpthreads library.
        cc=$host-gcc-win32
        ldflags=-static
        x264_flags="--host=$host --cross-prefix=$host-"
        ffmpeg_flags="--enable-cross-compile --target-os=mingw32 --arch=x86_64 --cross-prefix=$host- --enable-w32threads"
        ;;
    *)
        echo "Unknown target: $target" >&2
        exit 2
        ;;
esac

ffmpeg_archive=ffmpeg-$FFMPEG_VERSION.tar.xz
curl -fsSL --retry 3 -o "$package/$ffmpeg_archive" "https://ffmpeg.org/releases/$ffmpeg_archive"
if [ "$(sha256 "$package/$ffmpeg_archive")" != "$FFMPEG_SHA256" ]; then
    echo "FFmpeg source checksum mismatch" >&2
    exit 1
fi
# Build from an archive of the pinned commit, so the shipped source is exactly
# the tree that was built.
x264_archive=x264-$X264_COMMIT.tar.xz
git init -q "$work/x264.git"
git -C "$work/x264.git" fetch -q --depth 1 https://code.videolan.org/videolan/x264.git "$X264_COMMIT"
if [ "$(git -C "$work/x264.git" rev-parse FETCH_HEAD)" != "$X264_COMMIT" ]; then
    echo "x264 fetch did not return the pinned commit" >&2
    exit 1
fi
git -C "$work/x264.git" archive --prefix="x264-$X264_COMMIT/" FETCH_HEAD | xz -9 >"$package/$x264_archive"
tar -xJf "$package/$ffmpeg_archive" -C "$work"
tar -xJf "$package/$x264_archive" -C "$work"

cd "$work/x264-$X264_COMMIT"
# shellcheck disable=SC2086 # The flag lists are deliberately split into words.
CC=$cc ./configure --prefix="$prefix" --enable-static --disable-cli --bit-depth=8 \
    --disable-opencl --disable-avs --disable-swscale --disable-lavf --disable-ffms \
    --disable-gpac --disable-lsmash $x264_flags --extra-cflags="$cflags" --extra-ldflags="$ldflags" ||
    { tail -n 40 config.log >&2; exit 1; }
x264_configuration=$(sed -n 's/^Command line options: //p' config.log)
make -j"$jobs"
make install-lib-static

# Sequence Export pipes RGB frames in and writes H.264 MP4 or GIF; the
# demuxers, parsers and decoders let its tests read the results back. The GIF
# demuxer needs the GIF parser to split frames, which configure does not select.
cd "$work/ffmpeg-$FFMPEG_VERSION"
# shellcheck disable=SC2086
PKG_CONFIG_LIBDIR=$prefix/lib/pkgconfig ./configure \
    --cc="$cc" --extra-cflags="$cflags" --extra-ldflags="$ldflags" $ffmpeg_flags \
    --pkg-config=pkg-config --pkg-config-flags=--static \
    --extra-version="beaver3d.$REVISION" \
    --enable-gpl --enable-libx264 \
    --enable-static --disable-shared --disable-autodetect --disable-network \
    --disable-doc --disable-debug --disable-ffplay --disable-ffprobe \
    --disable-avdevice --disable-postproc \
    --disable-everything \
    --enable-protocol=file,pipe \
    --enable-demuxer=rawvideo,mov,gif \
    --enable-decoder=rawvideo,h264,gif \
    --enable-parser=h264,gif \
    --enable-encoder=libx264,gif,rawvideo \
    --enable-muxer=mp4,gif,rawvideo,framecrc \
    --enable-filter=crop,format,fps,hflip,null,pad,palettegen,paletteuse,scale,setpts,setsar,split,transpose,trim,vflip ||
    { tail -n 40 ffbuild/config.log >&2; exit 1; }
make -j"$jobs"
cp "$exe" "$package/$exe"

# Refuse an executable that depends on anything beyond the operating system.
case $target in
    linux-*)
        dependencies=$(readelf -d "$package/$exe" | grep NEEDED || true)
        unexpected=$dependencies
        ;;
    macos-*)
        dependencies=$(otool -L "$package/$exe" | tail -n +2)
        unexpected=$(echo "$dependencies" | grep -v -e '/usr/lib/' -e '/System/Library/' || true)
        ;;
    windows-*)
        dependencies=$($host-objdump -p "$package/$exe" | grep 'DLL Name' || true)
        unexpected=$(echo "$dependencies" | grep -i -e pthread -e libgcc -e 'libstdc++' || true)
        ;;
esac
if [ -n "$unexpected" ]; then
    echo "Unexpected dynamic dependencies: $unexpected" >&2
    exit 1
fi

for name in COPYING.GPLv2 COPYING.GPLv3 COPYING.LGPLv2.1 COPYING.LGPLv3 LICENSE.md CREDITS; do
    cp "$name" "$package/$name"
done
cp "$work/x264-$X264_COMMIT/COPYING" "$package/x264-COPYING.txt"
cp "$work/x264-$X264_COMMIT/AUTHORS" "$package/x264-AUTHORS.txt"
cp "$script" "$package/build_ffmpeg_runtime.sh"
toolchain_notice=
case $target in
    linux-*)
        # The executable statically links musl, whose MIT license asks for its notice.
        musl=$("/lib/ld-musl-$(uname -m).so.1" 2>&1 | sed -n 's/^Version //p' || true)
        curl -fsSL --retry 3 "https://musl.libc.org/releases/musl-$musl.tar.gz" |
            tar -xzO "musl-$musl/COPYRIGHT" >"$package/musl-COPYRIGHT.txt"
        test -s "$package/musl-COPYRIGHT.txt"
        toolchain_notice="It statically links musl $musl; see musl-COPYRIGHT.txt."
        ;;
    windows-*)
        cp /usr/share/doc/mingw-w64-x86-64-dev/copyright "$package/MinGW-w64-copyright.txt"
        toolchain_notice="It includes MinGW-w64 runtime startup code; see MinGW-w64-copyright.txt."
        ;;
esac

{
    echo "Target: $target"
    echo "Compiler: $($cc --version | head -n 1)"
    if command -v nasm >/dev/null 2>&1; then echo "Assembler: $(nasm -v)"; fi
    if [ -n "${GITHUB_RUN_ID:-}" ]; then
        echo "Built by: $GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID from $GITHUB_SHA"
    fi
    echo
    echo "x264 configuration: $x264_configuration"
    echo "FFmpeg configuration: $(sed -n 's/^#define FFMPEG_CONFIGURATION "\(.*\)"$/\1/p' config.h)"
    echo "FFmpeg license: $(sed -n 's/^#define FFMPEG_LICENSE "\(.*\)"$/\1/p' config.h)"
    echo
    echo "Dynamic dependencies:"
    echo "$dependencies"
} >"$package/build-configuration.txt"

cat >"$package/NOTICE.txt" <<EOF
FFmpeg $FFMPEG_VERSION with libx264, built for Beaver3D's Sequence Export ($target).

This executable is free software under the GNU General Public License,
version 2 or later; see COPYING.GPLv2 and LICENSE.md. FFmpeg is copyright
the FFmpeg developers (see CREDITS); x264 is copyright its authors (see
x264-AUTHORS.txt and x264-COPYING.txt). No warranty is provided.
$toolchain_notice

Its complete corresponding source is in this folder:
  $ffmpeg_archive  FFmpeg release source, from https://ffmpeg.org/releases/
  $x264_archive  x264 at commit $X264_COMMIT,
      from https://code.videolan.org/videolan/x264
  build_ffmpeg_runtime.sh  the script that configured, built and packaged it
build-configuration.txt records the toolchain and configuration, and
provenance.json the source checksums. Keep these files with the executable.
EOF

cat >"$package/provenance.json" <<EOF
{
  "release": "$RELEASE",
  "target": "$target",
  "ffmpegVersion": "$FFMPEG_VERSION",
  "ffmpegSource": "https://ffmpeg.org/releases/$ffmpeg_archive",
  "ffmpegSourceSha256": "$FFMPEG_SHA256",
  "x264Repository": "https://code.videolan.org/videolan/x264.git",
  "x264Commit": "$X264_COMMIT",
  "x264SourceSha256": "$(sha256 "$package/$x264_archive")",
  "binarySha256": "$(sha256 "$package/$exe")"
}
EOF

cd "$package"
COPYFILE_DISABLE=1 tar -cf - -- * | xz -9 >"$output/$RELEASE-$target.tar.xz"
echo "Built $output/$RELEASE-$target.tar.xz"
