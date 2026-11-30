#!/usr/bin/env python3
"""Stage an x64 Windows release from explicit inputs, then compile its installer."""
import argparse
import hashlib
import json
import pathlib
import shutil
import subprocess
import tomllib
import uuid

ROOT = pathlib.Path(__file__).resolve().parents[1]
REPO = ROOT.parent
TARGET = 'x86_64-pc-windows-msvc'


def copy(source, destination):
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, destination)


def rust_notices(destination):
    metadata = json.loads(subprocess.check_output([
        'cargo', 'metadata', '--locked', '--format-version', '1',
        '--filter-platform', TARGET, '--manifest-path', str(ROOT / 'Cargo.toml'),
    ], text=True, encoding='utf-8'))
    resolved = {node['id'] for node in metadata['resolve']['nodes']}
    inventory = []
    missing = []
    for package in sorted(metadata['packages'], key=lambda p: (p['name'], p['version'])):
        if package['id'] not in resolved or package['source'] is None:
            continue
        source = pathlib.Path(package['manifest_path']).parent
        name = f"{package['name']}-{package['version']}"
        files = [p for p in source.rglob('*') if p.is_file() and
                 any(token in part.lower() for part in p.relative_to(source).parts
                     for token in ('license', 'licence', 'notice', 'copying', 'copyright'))]
        if package.get('license_file'):
            files.append(source / package['license_file'])
        files = sorted(set(files))
        supplemental = ROOT / 'licenses/rust-supplemental' / name
        extra = sorted(p for p in supplemental.rglob('*') if p.is_file())
        if not files and not extra:
            missing.append(name)
        for path in files:
            copy(path, destination / name / path.relative_to(source))
        for path in extra:
            copy(path, destination / name / 'upstream' / path.relative_to(supplemental))
        inventory.append({
            'name': package['name'], 'version': package['version'],
            'license': package['license'], 'authors': package['authors'],
            'repository': package['repository'], 'source': package['source'],
            'notices': [str(p.relative_to(source)).replace('\\', '/') for p in files] +
                       ['upstream/' + p.relative_to(supplemental).as_posix() for p in extra],
        })
    (destination / 'inventory.json').write_text(json.dumps(inventory, indent=2) + '\n', encoding='utf-8')
    if missing:
        raise SystemExit('Missing dependency license texts; resolve before packaging: ' + ', '.join(missing))
    return len(inventory)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--compiler', type=pathlib.Path, required=True)
    parser.add_argument('--vc-runtime', type=pathlib.Path, required=True)
    parser.add_argument('--vs-notices', type=pathlib.Path, required=True)
    args = parser.parse_args()
    version = tomllib.loads((ROOT / 'Cargo.toml').read_text(encoding='utf-8'))['package']['version']
    output = REPO / 'dist'
    output.mkdir(exist_ok=True)
    installer = output / f'Beaver3D-{version}-windows-x64-setup.exe'
    if installer.exists():
        raise SystemExit(f'Refusing to overwrite an existing release: {installer}')
    stage = ROOT / 'target' / 'windows-package' / uuid.uuid4().hex / 'Beaver3D'
    stage.mkdir(parents=True)
    profile = ROOT / 'target' / TARGET / 'release'
    copy(profile / 'beaver3d-rust.exe', stage / 'Beaver3D.exe')
    for name in ('dxcompiler.dll', 'dxil.dll'):
        copy(profile / name, stage / name)
    shutil.copytree(profile / 'dxc-licenses', stage / 'dxc-licenses')
    shutil.copytree(profile / 'runtime/ffmpeg', stage / 'runtime/ffmpeg')
    runtime = ROOT / '.runtime'
    info = json.loads((runtime / 'runtime.json').read_text(encoding='utf-8'))
    prefix = (runtime / info['prefix']).resolve()
    if not prefix.is_relative_to((runtime / 'python').resolve()):
        raise SystemExit('Runtime prefix must be inside the provisioned Python directory')
    expected = hashlib.sha256((ROOT / 'tools/requirements-usd.txt').read_bytes()).hexdigest()
    if info['requirementsHash'] != expected:
        raise SystemExit('OpenUSD runtime is stale; run tools/setup_usd_runtime.py')
    shutil.copytree(prefix, stage / 'runtime/python', ignore=shutil.ignore_patterns('__pycache__', '*.pyc', '*.pyo'))
    copy(runtime / 'runtime.json', stage / 'runtime/provenance.json')
    for name in ('LICENSE', 'THIRD_PARTY_NOTICES.md'):
        copy(REPO / name, stage / name)
    shutil.copytree(ROOT / 'licenses', stage / 'licenses')
    copy(ROOT / 'vendor/glm/LICENSE', stage / 'licenses/GLM.txt')
    copy(ROOT / 'vendor/openpbr/LICENSE', stage / 'licenses/OpenPBR.txt')
    copy(ROOT / 'presets/OpenPBR-Playground-Final.json', stage / 'presets/OpenPBR-Playground-Final.json')
    for name in ('OpenPBR-Playground-ArnoldCamera.usda', 'OpenPBR-Playground-ArnoldBottle.usda'):
        copy(ROOT / 'presets' / name, stage / 'presets' / name)
    copy(ROOT / 'presets/README.md', stage / 'presets/README.md')
    # App-local Microsoft CRT: no machine-wide redistributable install or elevation.
    for path in args.vc_runtime.glob('*.dll'):
        copy(path, stage / path.name)
    for name in ('vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll'):
        if not (stage / name).is_file():
            raise SystemExit(f'Microsoft redistributable missing: {name}')
    copy(args.vs_notices, stage / 'licenses/Microsoft-VisualStudio-Redist.txt')
    count = rust_notices(stage / 'licenses/rust')
    readme = f'''Beaver3D {version} - Windows x64 Preview

Launch Beaver3D from the Start menu. No separate Python, USD SDK, DXC, FFmpeg,
Visual Studio, or Rust installation is required. Internet is not required.
The installer installs for the current user without administrator access.

Requires 64-bit Windows 10/11 and a GPU/driver supporting DirectX 12.
Full OpenPBR shader compilation can take several minutes on first use.
GPU compatibility and final image quality remain experimental.
Legacy SceneKit project conversion requires the macOS application.
Blender, Substance 3D Painter, ZBrush, and SpaceMouse software are separate.

This preview is unsigned; Windows may show an unknown-publisher warning.
Keep the runtime, DLLs and notices with the application if moving it.
Uninstall from Windows Settings > Apps; user projects are not removed.

Issues: https://github.com/cass-teri/Beaver3D/issues
Licensing: LICENSE, THIRD_PARTY_NOTICES.md, licenses/, dxc-licenses/,
runtime/python/LICENSE.txt, Python package *.dist-info directories, and
runtime/ffmpeg/, which also holds FFmpeg's complete corresponding source.
The Rust inventory includes {count} resolved dependencies, including build
and test dependencies, to retain their complete distributed notices.
'''
    (stage / 'README.txt').write_text(readme, encoding='utf-8')
    manifest = {
        'version': version, 'target': TARGET,
        'commit': subprocess.check_output(['git', '-C', str(REPO), 'rev-parse', 'HEAD'], text=True).strip(),
        'sourceDirty': bool(subprocess.check_output(['git', '-C', str(REPO), 'status', '--porcelain'], text=True).strip()),
        'runtime': info,
        'files': {str(p.relative_to(stage)).replace('\\', '/'): hashlib.sha256(p.read_bytes()).hexdigest()
                  for p in sorted(stage.rglob('*')) if p.is_file()},
    }
    (stage / 'build-info.json').write_text(json.dumps(manifest, indent=2) + '\n', encoding='utf-8')
    # build.rs converts the macOS app icon artwork for the executable and installer.
    icon = profile / 'Beaver3D.ico'
    if not icon.is_file():
        raise SystemExit(f'Application icon missing; rebuild for {TARGET}: {icon}')
    subprocess.run([str(args.compiler.resolve()), f'/DAppVersion={version}',
                    f'/DStageDir={stage}', f'/DOutputPath={output}', f'/DSetupIcon={icon}',
                    str(ROOT / 'installer/windows.iss')], check=True)
    digest = hashlib.sha256(installer.read_bytes()).hexdigest()
    installer.with_suffix('.exe.sha256').write_text(f'{digest}  {installer.name}\n', encoding='utf-8')
    print(f'Installer: {installer}\nSHA-256: {digest}\nStaged files: {stage}')


if __name__ == '__main__':
    main()
