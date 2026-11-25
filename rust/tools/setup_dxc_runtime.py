#!/usr/bin/env python3
"""Provision the pinned official DXC redistributables; never use the system SDK."""
import hashlib
import io
import pathlib
import urllib.request
import zipfile

ROOT = pathlib.Path(__file__).resolve().parents[1]
VERSION = 'v1.8.2505.1'
ARCHIVE = 'dxc_2025_07_14.zip'
SHA256 = '9ad895a6b039e3a8f8c22a1009f866800b840a74b50db9218d13319e215ea8a4'
URL = f'https://github.com/microsoft/DirectXShaderCompiler/releases/download/{VERSION}/{ARCHIVE}'


def main():
    runtime = ROOT / '.runtime' / 'dxc'
    cache = ROOT / '.runtime' / ARCHIVE
    cache.parent.mkdir(parents=True, exist_ok=True)
    data = cache.read_bytes() if cache.is_file() else urllib.request.urlopen(URL).read()
    if hashlib.sha256(data).hexdigest() != SHA256:
        raise SystemExit('DXC archive SHA-256 mismatch; refusing to install it')
    cache.write_bytes(data)
    names = [f'bin/{arch}/{name}' for arch in ('x64', 'arm64', 'x86')
             for name in ('dxcompiler.dll', 'dxil.dll')]
    names += ['LICENSE-LLVM.txt', 'LICENSE-MIT.txt', 'LICENSE-MS.txt', 'ReleaseNotes.md']
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        for name in names:
            destination = runtime / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_bytes(archive.read(name))
    (runtime / 'VERSION').write_text(VERSION, encoding='utf-8')
    print(f'DXC {VERSION} ready: {runtime}')


if __name__ == '__main__':
    main()
