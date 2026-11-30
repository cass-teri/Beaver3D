#!/usr/bin/env python3
"""Provision the checksum-pinned FFmpeg runtime with its notices and source.

tools/build_ffmpeg_runtime.sh builds each archive from pinned FFmpeg and x264
sources, and .github/workflows/ffmpeg-runtime.yml publishes them. An archive
holds the executable beside its complete corresponding source, licenses and
build configuration; Beaver3D communicates with the executable through a pipe.
"""
import hashlib
import io
import pathlib
import platform
import shutil
import subprocess
import tarfile
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[1]
RELEASE = 'ffmpeg-runtime-7.1.5-1'
# SHA-256 digests of the archives the FFmpeg runtime workflow published.
ARCHIVES = {
    ('Windows', 'x86_64'): ('windows-x86_64',
                           '428aa431bb6054e481ad84b9efbaecca25a268ed95043df08317dba08c7f19bf'),
    ('Darwin', 'x86_64'): ('macos-x86_64',
                           'f4da137f9f881ed6f7a3e78bb5b424764b74baead38df46c6e2dd5d5ddc79568'),
    ('Darwin', 'aarch64'): ('macos-arm64',
                           '8d560548d349bcb7fe7860c28b692917c7803957410e4e0759c9d3d3d9d7ce49'),
    ('Linux', 'x86_64'): ('linux-x86_64',
                           'ba06bb32a285c0ab82d94cb8e2462f013ad761b5fa1edb95ad8b15f9d7d49187'),
    ('Linux', 'aarch64'): ('linux-aarch64',
                           'dc8e5531cf6ec84814b7f61ba437ae58e410f9cb2daebb52b7be820224264843'),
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
        target, digest = ARCHIVES[(system, arch)]
    except KeyError:
        raise SystemExit(f'No pinned FFmpeg for {system}/{arch}')
    filename = f'{RELEASE}-{target}.tar.xz'
    archive = download(f'https://github.com/cass-teri/Beaver3D/releases/download/{RELEASE}/{filename}', digest)
    runtime = ROOT / '.runtime/ffmpeg'
    staging = runtime.with_name('ffmpeg.next')
    shutil.rmtree(staging, ignore_errors=True)
    staging.mkdir(parents=True)
    with tarfile.open(fileobj=io.BytesIO(archive), mode='r:xz') as tar:
        for member in tar.getmembers():
            name = member.name[2:] if member.name.startswith('./') else member.name
            if not member.isfile() or '/' in name or '\\' in name or name in ('', '..'):
                raise RuntimeError(f'Unexpected entry in {filename}: {member.name}')
            path = staging / name
            path.write_bytes(tar.extractfile(member).read())
            path.chmod(0o755 if member.mode & 0o111 else 0o644)
    executable = staging / ('ffmpeg.exe' if system == 'Windows' else 'ffmpeg')
    flags = {'creationflags': subprocess.CREATE_NO_WINDOW} if system == 'Windows' else {}
    version = subprocess.check_output([str(executable), '-version'], stderr=subprocess.STDOUT, **flags).decode('utf-8')
    (staging / 'VERSION').write_text(f'{RELEASE}/{system}/{arch}', encoding='utf-8')
    # Replace the whole folder, so no file from an older runtime is left behind.
    # On Unix this also works while the old executable runs.
    if runtime.exists():
        shutil.rmtree(runtime)
    staging.replace(runtime)
    print(f'{version.splitlines()[0]} ready: {runtime / executable.name}')


if __name__ == '__main__':
    main()
