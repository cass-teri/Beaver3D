#!/usr/bin/env python3
"""Provision a checksum-pinned, standalone FFmpeg with notices and source.

No Python packages are installed. Only the selected executable is extracted
from imageio-ffmpeg's wheel; Beaver3D communicates with it through a pipe.
"""
import hashlib
import io
import json
import pathlib
import platform
import subprocess
import tarfile
import urllib.request
import zipfile

ROOT = pathlib.Path(__file__).resolve().parents[1]
VERSION = '0.6.0'
# Published imageio-ffmpeg 0.6.0 wheel URLs and SHA-256 digests from PyPI.
WHEELS = {
    ('Windows', 'x86_64'): (
        '2c/c6/fa760e12a2483469e2bf5058c5faff664acf66cadb4df2ad6205b016a73d',
        'win_amd64', '02fa47c83703c37df6bfe4896aab339013f62bf02c5ebf2dce6da56af04ffc0a', '7.1'),
    ('Darwin', 'x86_64'): (
        'da/58/87ef68ac83f4c7690961bce288fd8e382bc5f1513860fc7f90a9c1c1c6bf',
        'macosx_10_9_intel.macosx_10_9_x86_64', '9d2baaf867088508d4a3458e61eeb30e945c4ad8016025545f66c4b5aaef0a61', '7.1'),
    ('Darwin', 'aarch64'): (
        '40/5c/f3d8a657d362cc93b81aab8feda487317da5b5d31c0e1fdfd5e986e55d17',
        'macosx_11_0_arm64', 'b1ae3173414b5fc5f538a726c4e48ea97edc0d2cdc11f103afee655c463fa742', '7.1'),
    ('Linux', 'x86_64'): (
        'a0/2d/43c8522a2038e9d0e7dbdf3a61195ecc31ca576fb1527a528c877e87d973',
        'manylinux2014_x86_64', 'c7e46fcec401dd990405049d2e2f475e2b397779df2519b544b8aab515195282', '7.0.2'),
    ('Linux', 'aarch64'): (
        '33/e7/1925bfbc563c39c1d2e82501d8372734a5c725e53ac3b31b4c2d081e895b',
        'manylinux2014_aarch64', '1d47bebd83d2c5fc770720d211855f208af8a596c82d17730aa51e815cdee6dc', '7.0.2'),
}
SOURCES = {
    '7.1': '40973d44970dbc83ef302b0609f2e74982be2d85916dd2ee7472d30678a7abe6',
    '7.0.2': '8646515b638a3ad303e23af6a3587734447cb8fc0a0c064ecdb8e95c4fd8b389',
}


def download(url, digest):
    cache = ROOT / '.runtime/ffmpeg-download' / url.rsplit('/', 1)[1]
    cache.parent.mkdir(parents=True, exist_ok=True)
    data = cache.read_bytes() if cache.is_file() else urllib.request.urlopen(url, timeout=60).read()
    if hashlib.sha256(data).hexdigest() != digest:
        raise RuntimeError(f'FFmpeg download checksum mismatch: {cache.name}')
    cache.write_bytes(data)
    return data


def main():
    system = platform.system()
    machine = platform.machine().lower()
    arch = {'amd64': 'x86_64', 'arm64': 'aarch64'}.get(machine, machine)
    try:
        location, tag, digest, version = WHEELS[(system, arch)]
    except KeyError:
        raise SystemExit(f'No pinned FFmpeg for {system}/{arch}')
    filename = f'imageio_ffmpeg-{VERSION}-py3-none-{tag}.whl'
    url = f'https://files.pythonhosted.org/packages/{location}/{filename}'
    wheel = download(url, digest)
    runtime = ROOT / '.runtime/ffmpeg'
    runtime.mkdir(parents=True, exist_ok=True)
    executable = runtime / ('ffmpeg.exe' if system == 'Windows' else 'ffmpeg')
    with zipfile.ZipFile(io.BytesIO(wheel)) as archive:
        binaries = [name for name in archive.namelist()
                    if name.startswith('imageio_ffmpeg/binaries/ffmpeg-')]
        if len(binaries) != 1:
            raise RuntimeError('Expected exactly one FFmpeg executable in pinned wheel')
        binary = archive.read(binaries[0])
        if not executable.is_file() or executable.read_bytes() != binary:
            # Atomic replacement also works when the old executable is in use on Unix.
            staging = executable.with_suffix('.next')
            staging.write_bytes(binary)
            staging.chmod(0o755)
            staging.replace(executable)
        (runtime / 'ImageIO-LICENSE.txt').write_bytes(
            archive.read(f'imageio_ffmpeg-{VERSION}.dist-info/LICENSE'))
    source_url = f'https://ffmpeg.org/releases/ffmpeg-{version}.tar.xz'
    source = download(source_url, SOURCES[version])
    (runtime / f'ffmpeg-{version}-source.tar.xz').write_bytes(source)
    with tarfile.open(fileobj=io.BytesIO(source), mode='r:xz') as archive:
        for name in ('COPYING.GPLv2', 'COPYING.GPLv3', 'COPYING.LGPLv2.1', 'COPYING.LGPLv3', 'LICENSE.md', 'CREDITS'):
            (runtime / name).write_bytes(archive.extractfile(f'ffmpeg-{version}/{name}').read())
    flags = {'creationflags': subprocess.CREATE_NO_WINDOW} if system == 'Windows' else {}
    info = subprocess.check_output([str(executable), '-version'], stderr=subprocess.STDOUT, **flags).decode('utf-8')
    (runtime / 'build-configuration.txt').write_text(info, encoding='utf-8')
    notices = f'''FFmpeg {version}, bundled as a separate executable for GIF and H.264 export.
Copyright (c) 2000-2024 the FFmpeg developers and the credited library authors.
This binary includes GPL components (including libx264). It is free software;
see the included COPYING files and LICENSE.md. No warranty is provided.
The ImageIO wrapper's BSD license is separate from the FFmpeg binary's license.

Binary provenance: {url}
Binary wheel SHA-256: {digest}
FFmpeg source archive: {source_url}
ImageIO binary collection: https://github.com/imageio/imageio-binaries/tree/master/ffmpeg
Windows build provider and linked-library sources: https://www.gyan.dev/ffmpeg/builds/
macOS build provider: https://www.osxexperts.net/
Linux build provider and sources: https://johnvansickle.com/ffmpeg/
ImageIO packaging source: https://github.com/imageio/imageio-ffmpeg/tree/v{VERSION}

Retain this folder and its notices when moving the app. The included FFmpeg
source archive does not contain the external libraries. Before public binary
redistribution, provide the complete corresponding source for the exact binary,
including linked libraries and build scripts, under its applicable licenses.
'''
    (runtime / 'NOTICE.txt').write_text(notices, encoding='utf-8')
    provenance = {'package': f'imageio-ffmpeg-{VERSION}', 'platform': system, 'arch': arch,
                  'url': url, 'wheelSha256': digest, 'binarySha256': hashlib.sha256(binary).hexdigest(),
                  'sourceUrl': source_url, 'sourceSha256': SOURCES[version]}
    (runtime / 'provenance.json').write_text(json.dumps(provenance, indent=2) + '\n', encoding='utf-8')
    (runtime / 'VERSION').write_text(f'imageio-ffmpeg-{VERSION}/{system}/{arch}', encoding='utf-8')
    print(f'FFmpeg {version} ready: {executable}')


if __name__ == '__main__':
    main()
