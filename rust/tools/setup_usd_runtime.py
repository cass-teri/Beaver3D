#!/usr/bin/env python3
"""Provision a relocatable, project-local OpenUSD runtime; never use system site-packages."""
import hashlib, json, os, pathlib, subprocess, sys
ROOT = pathlib.Path(__file__).resolve().parents[1]
RUNTIME = ROOT / '.runtime'
BOOTSTRAP = RUNTIME / 'bootstrap'
PYTHON_VERSION = '3.12.16'
RUNTIME.mkdir(exist_ok=True)
# pip --target installs scripts with its home scheme, which uses bin/ on Windows too.
uv = BOOTSTRAP / ('bin/uv.exe' if os.name == 'nt' else 'bin/uv')
if not uv.exists():
    subprocess.run([sys.executable, '-m', 'pip', 'install', '--disable-pip-version-check', '--target', str(BOOTSTRAP), 'uv==0.13.8'], check=True)
base = [str(uv), '--cache-dir', str(RUNTIME / 'cache')]
subprocess.run(base + ['python', 'install', PYTHON_VERSION, '--install-dir', str(RUNTIME / 'python'), '--no-bin'], check=True)
candidates = list((RUNTIME / 'python').glob('cpython-' + PYTHON_VERSION + '-*'))
if len(candidates) != 1:
    raise SystemExit('Expected exactly one managed Python runtime, found: ' + str(candidates))
prefix = candidates[0]
python = prefix / ('python.exe' if os.name == 'nt' else 'bin/python3.12')
site = prefix / ('Lib/site-packages' if os.name == 'nt' else 'lib/python3.12/site-packages')
subprocess.run(base + ['pip', 'install', '--python', str(python), '--target', str(site), '-r', str(ROOT / 'tools/requirements-usd.txt')], check=True)
subprocess.run([str(python), '-I', '-B', '-c', 'from pxr import Usd; import PyOpenColorIO as ocio; print("OpenUSD", Usd.GetVersion(), "OpenColorIO", ocio.GetVersion())'], check=True)
(RUNTIME / 'runtime.json').write_text(json.dumps({'prefix': prefix.relative_to(RUNTIME).as_posix(), 'python': python.relative_to(RUNTIME).as_posix(), 'usdVersion': '26.11', 'requirementsHash': hashlib.sha256((ROOT / 'tools/requirements-usd.txt').read_bytes()).hexdigest()}, indent=2))
print('OpenUSD runtime ready:', prefix)
