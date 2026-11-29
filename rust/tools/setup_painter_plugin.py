"""Install the Beaver3D Python plugin and its private helper modules in Painter."""
import argparse
import json
import pathlib
import shutil
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]


def install(destination, python):
    destination = pathlib.Path(destination).expanduser().resolve()
    python = pathlib.Path(python).expanduser().resolve()
    if not python.is_file():
        raise RuntimeError('OpenUSD Python executable not found: ' + str(python))
    support = destination / 'beaver3d_support'
    support.mkdir(parents=True, exist_ok=True)
    for filename in ('painter_link.py', 'painter_context.py', 'painter_export.py', 'painter_usd.py'):
        shutil.copy2(ROOT / 'tools' / filename, support / filename)
    (support / '__init__.py').write_text('', encoding='utf-8')
    (support / 'config.json').write_text(json.dumps({'python': str(python)}), encoding='utf-8')
    # Publish the entry point only after all of its dependencies are installed.
    shutil.copy2(ROOT / 'painter_plugin/beaver3d.py', destination / 'beaver3d.py')
    return destination / 'beaver3d.py'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--plugins-dir', type=pathlib.Path, required=True,
                        help="Painter's python/plugins directory (use Python > Plugins Folder).")
    parser.add_argument('--python', type=pathlib.Path, help='Python with pxr/OpenUSD; defaults to the source runtime.')
    args = parser.parse_args()
    python = args.python
    if python is None:
        info = json.loads((ROOT / '.runtime/runtime.json').read_text(encoding='utf-8'))
        python = ROOT / '.runtime' / info['python']
    print('Installed ' + str(install(args.plugins_dir, python)))
    print('Enable Python > beaver3d in Painter and enable Beaver3D\'s MCP Server plugin.')


if __name__ == '__main__':
    main()
