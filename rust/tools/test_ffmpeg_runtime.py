#!/usr/bin/env python3
"""Check an FFmpeg runtime archive from build_ffmpeg_runtime.sh.

Checks that the archive carries its notices and corresponding source, and that
its executable runs the H.264 and GIF encodes Sequence Export runs (command()
in src/sequence_export.rs) and reads them back.
"""
import pathlib
import subprocess
import sys
import tarfile
import tempfile

REQUIRED = ['NOTICE.txt', 'provenance.json', 'build-configuration.txt', 'build_ffmpeg_runtime.sh',
            'COPYING.GPLv2', 'LICENSE.md', 'CREDITS', 'x264-COPYING.txt', 'x264-AUTHORS.txt']
WIDTH, HEIGHT = 17, 11
COLORS = [(255, 0, 0), (0, 255, 0), (0, 0, 255)]
SCALE = f'scale={WIDTH}:{HEIGHT}:flags=lanczos,setsar=1'
FORMATS = {
    'mp4': ['-vf', SCALE + ',pad=ceil(iw/2)*2:ceil(ih/2)*2', '-c:v', 'libx264', '-preset', 'medium',
            '-crf', '18', '-pix_fmt', 'yuv420p', '-movflags', '+faststart', '-f', 'mp4'],
    'gif': ['-filter_complex', f'[0:v]{SCALE},split[a][b];[a]palettegen=stats_mode=single:reserve_transparent=0[p];'
            '[b][p]paletteuse=new=1:dither=sierra2_4a[v]', '-map', '[v]', '-loop', '0', '-f', 'gif'],
}


def run(ffmpeg, *args, data=None):
    result = subprocess.run([str(ffmpeg), '-hide_banner', '-nostdin', '-loglevel', 'error', *args],
                            input=data, capture_output=True)
    if result.returncode:
        raise SystemExit(f'FFmpeg {" ".join(args)} failed:\n{result.stderr.decode(errors="replace")}')
    return result.stdout


def check(archive):
    with tempfile.TemporaryDirectory() as temporary:
        folder = pathlib.Path(temporary)
        with tarfile.open(archive) as tar:
            members = tar.getmembers()
            if any(not member.isfile() or '/' in member.name.removeprefix('./') for member in members):
                raise SystemExit('The runtime archive must hold files only, without folders')
            tar.extractall(folder, **({'filter': 'data'} if hasattr(tarfile, 'data_filter') else {}))
        names = {path.name for path in folder.iterdir()}
        executable = 'ffmpeg.exe' if 'ffmpeg.exe' in names else 'ffmpeg'
        missing = [name for name in [executable, *REQUIRED] if name not in names]
        if missing:
            raise SystemExit(f'Missing from the runtime archive: {missing}')
        if not any(name.startswith('ffmpeg-') and name.endswith('.tar.xz') for name in names) or \
                not any(name.startswith('x264-') and name.endswith('.tar.xz') for name in names):
            raise SystemExit('The runtime archive must include the FFmpeg and x264 source archives')
        ffmpeg = folder / executable
        version = run(ffmpeg, '-version').decode()
        if 'beaver3d' not in version.splitlines()[0] or '--enable-libx264' not in version:
            raise SystemExit(f'Unexpected FFmpeg build:\n{version}')
        if 'either version 2 of the License' not in run(ffmpeg, '-L').decode():
            raise SystemExit('Expected a GPL version 2 or later FFmpeg build')
        frames = b''.join(bytes(color) * (WIDTH * HEIGHT) for color in COLORS)
        for extension, options in FORMATS.items():
            output = folder / f'movie.{extension}'
            run(ffmpeg, '-y', '-f', 'rawvideo', '-pixel_format', 'rgb24', '-video_size', f'{WIDTH}x{HEIGHT}',
                '-framerate', '12', '-i', 'pipe:0', '-an', *options, '-progress', 'pipe:1', '-nostats',
                str(output), data=frames)
            decoded = run(ffmpeg, '-i', str(output), '-vf', 'scale=2:2', '-fps_mode', 'passthrough',
                          '-pix_fmt', 'rgb24', '-f', 'rawvideo', 'pipe:1')
            if len(decoded) != len(COLORS) * 2 * 2 * 3:
                raise SystemExit(f'{extension}: decoded {len(decoded)} bytes')
            for channel in range(len(COLORS)):
                pixel = decoded[channel * 12:channel * 12 + 3]
                if pixel[channel] <= 180 or pixel[(channel + 1) % 3] >= 35:
                    raise SystemExit(f'{extension}: frame {channel} decoded as {list(pixel)}')
            run(ffmpeg, '-i', str(output), '-map', '0:v', '-c', 'copy', '-f', 'framecrc', 'pipe:1')
        print(f'{archive.name}: {version.splitlines()[0]}; H.264 and GIF encodes passed')


if __name__ == '__main__':
    if len(sys.argv) < 2:
        raise SystemExit('usage: test_ffmpeg_runtime.py ARCHIVE...')
    for path in sys.argv[1:]:
        check(pathlib.Path(path))
