#!/usr/bin/env python3
"""Stage or install Beaver3D's GoZ entry on Windows or macOS."""
import argparse
import os
from pathlib import Path
import shlex
import shutil
import sys

ROOT = Path(__file__).resolve().parents[2]


def stage(app, shared, staging, *, windows, bridge=None):
    target = shared / 'GoZApps/Beaver3D'
    staging.mkdir(parents=True, exist_ok=True)
    info = '''NAME = "Beaver3D"
GOZ_VERSION = 1
EXTENSION = ".GoZ"
TAMPLATE = "GoZ Complete Binary.GoZ"
EXPORT_FLIP_X = FALSE
EXPORT_FLIP_Y = FALSE
EXPORT_FLIP_Z = FALSE
EXPORT_SWITCH_YZ = FALSE
EXPORT_FLIP_NORMALS = FALSE
IMPORT_FLIP_X = FALSE
IMPORT_FLIP_Y = FALSE
IMPORT_FLIP_Z = FALSE
IMPORT_SWITCH_YZ = FALSE
IMPORT_FLIP_NORMALS = FALSE
IMPORT_POLYGROUPS = TRUE
'''
    files = {
        'GoZ_Config.txt': f'PATH = "{app}"\n',
        'GoZ_AppPathList.txt': f'{app}\n',
    }
    if windows:
        if bridge is None or not bridge.is_file():
            raise ValueError('Run python rust/tools/setup_mcp_bridge.py first, or pass --bridge with a stable MCP bridge outside rust/target.')
        if ROOT / 'rust/target' in bridge.resolve().parents:
            raise ValueError('The MCP bridge must be a stable copy outside rust/target.')
        python = Path(sys.executable)
        pythonw = python.with_name('pythonw.exe')
        if pythonw.is_file():
            python = pythonw
        if any(c in str(python) for c in '\r\n"%'):
            raise ValueError('The Python path cannot be represented safely in a GoZ batch command.')
        info += 'EDIT_COMMAND = "Receive.bat"\n'
        files['Receive.bat'] = f'@"{python}" "%~dp0Receive.py"\n'
        files['Receive.py'] = (
            f'BRIDGE = {str(bridge)!r}\n'
            f'OBJECT_LIST = {str(shared / "GoZBrush/GoZ_ObjectList.txt")!r}\n'
            + (Path(__file__).with_name('receive_goz.py')).read_text(encoding='utf-8')
        )
    else:
        info += 'LOCATE_COMMAND = "Locate.command"\nEDIT_COMMAND = "Receive.command"\n'
        files['Locate.command'] = (
            '#!/bin/zsh\nset -euo pipefail\n'
            + "printf '%s\\n' " + shlex.quote(str(app)) + ' > '
            + shlex.quote(str(target / 'GoZ_AppPathList.txt')) + '\n'
        )
        files['Receive.command'] = (
            '#!/bin/zsh\nset -euo pipefail\nbridge_dir=${0:A:h}\n'
            + 'source_list=' + shlex.quote(str(shared / 'GoZBrush/GoZ_ObjectList.txt')) + '\n'
            + 'transfer="$bridge_dir/Incoming.beavergoz"\n'
            + 'cp "$source_list" "$transfer.tmp"\nmv "$transfer.tmp" "$transfer"\n'
            + '/usr/bin/open -a ' + shlex.quote(str(app)) + ' "$transfer"\n'
        )
    files['GoZ_Info.txt'] = info
    for name, content in files.items():
        (staging / name).write_text(content, encoding='utf-8')
        if name.endswith('.command'):
            (staging / name).chmod(0o755)
    return files


def install(staging, shared, files, *, select=False):
    if not (shared / 'GoZBrush').is_dir():
        raise ValueError('ZBrush GoZBrush folder not found; initialize GoZ in ZBrush first.')
    target = shared / 'GoZApps/Beaver3D'
    target.mkdir(parents=True, exist_ok=True)
    # Publish the descriptor last so ZBrush cannot discover a partial entry.
    for name in files:
        temporary = target / (name + '.tmp')
        shutil.copy2(staging / name, temporary)
        os.replace(temporary, target / name)
    if select:
        selection = shared / 'GoZBrush/GoZ_Application.txt'
        if selection.is_file():
            backup = selection.with_suffix('.before-beaver3d.bak')
            if not backup.exists():
                shutil.copy2(selection, backup)
        selection.write_text('Beaver3D\n', encoding='utf-8')
    return target


def main():
    windows = sys.platform == 'win32'
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--app', type=Path, default=ROOT / ('rust/target/release/beaver3d-rust.exe' if windows else 'dist/Beaver3D.app'))
    parser.add_argument('--bridge', type=Path, default=ROOT / 'rust/.runtime/mcp-bridge/Beaver3D-MCP.exe')
    parser.add_argument('--install', action='store_true')
    parser.add_argument('--select', action='store_true', help='select Beaver3D as the active GoZ application (with --install)')
    args = parser.parse_args()
    app = args.app.resolve()
    if not (app if windows else app / 'Contents/MacOS/Beaver3D').is_file():
        parser.error('Build Beaver3D first, or pass --app with the built application.')
    if args.select and not args.install:
        parser.error('--select requires --install')
    shared = Path(os.environ.get('PUBLIC', r'C:\Users\Public')) / 'Pixologic' if windows else Path('/Users/Shared/Pixologic')
    staging = ROOT / 'dist/GoZ/Beaver3D'
    try:
        files = stage(app, shared, staging, windows=windows, bridge=args.bridge.resolve())
        if args.install:
            print('Installed GoZ bridge:', install(staging, shared, files, select=args.select))
        else:
            print('Staged GoZ bridge:', staging)
    except (ValueError, OSError) as error:
        parser.error(str(error))
    print('Restart ZBrush after installing a new GoZ entry. Send with File > Send to ZBrush.')
    if windows:
        print('Returns from ZBrush use the open Beaver3D app with its MCP Server enabled. Receive.log records errors; no project is saved automatically.')


if __name__ == '__main__':
    main()
