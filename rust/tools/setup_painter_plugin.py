"""Install the Beaver3D Python plugin and its private helper modules in Painter."""
import argparse
import json
import pathlib
import shutil
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
HELPERS = ('painter_link.py', 'painter_context.py', 'painter_export.py', 'painter_usd.py')


def _remove_legacy_install(destination):
    # Earlier versions installed beaver3d.py beside a beaver3d_support package. Painter lists
    # every module in python/plugins as a plugin, so enabling the helper package failed with
    # "module 'beaver3d_support' has no attribute 'start_plugin'".
    (destination / 'beaver3d.py').unlink(missing_ok=True)
    support = destination / 'beaver3d_support'
    if (support / 'painter_link.py').is_file():
        shutil.rmtree(support)


def install(destination, python):
    destination = pathlib.Path(destination).expanduser().resolve()
    python = pathlib.Path(python).expanduser().resolve()
    if not python.is_file():
        raise RuntimeError('OpenUSD Python executable not found: ' + str(python))
    package = destination / 'beaver3d'
    entry = package / '__init__.py'
    package.mkdir(parents=True, exist_ok=True)
    # Painter ignores a folder without __init__.py, so an interrupted update leaves no
    # plugin rather than an entry point running against mismatched helpers.
    entry.unlink(missing_ok=True)
    for filename in HELPERS:
        shutil.copy2(ROOT / 'tools' / filename, package / filename)
    (package / 'config.json').write_text(json.dumps({'python': str(python)}), encoding='utf-8')
    # Publish the entry point only after all of its dependencies are installed.
    shutil.copy2(ROOT / 'painter_plugin/beaver3d/__init__.py', entry)
    _remove_legacy_install(destination)
    return package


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
    print('Restart Painter, enable Python > beaver3d, and enable Beaver3D\'s MCP Server plugin.')


if __name__ == '__main__':
    main()
