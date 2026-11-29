#!/usr/bin/env python3
"""Stage or install Beaver3D's ZBrush GoZ entry without altering other GoZ apps.

ZBrush sends SubTools to Beaver3D through this entry. Beaver3D sends models
back with File > Send to ZBrush; the IMPORT flags mirror the EXPORT flags so
ZBrush reads returned meshes in the layout it wrote them in."""
import argparse
import os
from pathlib import Path
import shlex
import shutil

root = Path(__file__).resolve().parents[2]
parser = argparse.ArgumentParser()
parser.add_argument('--app', type=Path, default=root / 'dist/Beaver3D.app')
parser.add_argument('--install', action='store_true')
args = parser.parse_args()
app = args.app.resolve()
if not (app / 'Contents/MacOS/Beaver3D').is_file():
    parser.error('Build Beaver3D.app first with sh rust/build-macos.sh')
staging = root / 'dist/GoZ/Beaver3D'
staging.mkdir(parents=True, exist_ok=True)
target = Path('/Users/Shared/Pixologic/GoZApps/Beaver3D')
info = '''NAME = "Beaver3D"
GOZ_VERSION = 1
EXTENSION = ".GoZ"
TAMPLATE = "GoZ Complete Binary.GoZ"
LOCATE_COMMAND = "Locate.command"
EDIT_COMMAND = "Receive.command"
EXPORT_FLIP_X = FALSE
EXPORT_FLIP_Y = FALSE
EXPORT_FLIP_Z = FALSE
EXPORT_SWITCH_YZ = FALSE
EXPORT_FLIP_NORMALS = FALSE
IMPORT_FLIP_X = FALSE
IMPORT_FLIP_Y = FALSE
IMPORT_FLIP_Z = FALSE
'''
(staging / 'GoZ_Info.txt').write_text(info)
(staging / 'GoZ_Config.txt').write_text('PATH = "' + str(app) + '"\n')
locate = '#!/bin/zsh\nset -euo pipefail\n'
locate += 'printf \'%s\\n\' ' + shlex.quote(str(app)) + ' > ' + shlex.quote(str(target / 'GoZ_AppPathList.txt')) + '\n'
(staging / 'Locate.command').write_text(locate)
receive = '''#!/bin/zsh
set -euo pipefail
bridge_dir=${0:A:h}
source_list=/Users/Shared/Pixologic/GoZBrush/GoZ_ObjectList.txt
transfer="$bridge_dir/Incoming.beavergoz"
cp "$source_list" "$transfer.tmp"
mv "$transfer.tmp" "$transfer"
'''
receive += '/usr/bin/open -a ' + shlex.quote(str(app)) + ' "$transfer"\n'
(staging / 'Receive.command').write_text(receive)
for name in ['Locate.command', 'Receive.command']:
    (staging / name).chmod(0o755)
if args.install:
    if not target.parent.is_dir(): parser.error('ZBrush GoZApps folder not found; initialize GoZ in ZBrush first.')
    target.mkdir(exist_ok=True)
    for source in staging.iterdir():
        temporary = target / (source.name + '.tmp')
        shutil.copy2(source, temporary)
        os.replace(temporary, target / source.name)
    print('Installed GoZ bridge:', target)
else:
    print('Staged GoZ bridge:', staging)
print('Restart ZBrush, select Beaver3D using the R button beside GoZ, then use GoZ / All / Visible.')
print('Send models back from Beaver3D with File > Send to ZBrush.')
