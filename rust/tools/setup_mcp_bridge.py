#!/usr/bin/env python3
"""Give MCP clients a stable copy of this checkout's MCP bridge.

MCP clients keep `Beaver3D --mcp` running for as long as they are open. Windows
locks a running executable, so a client pointed straight at Cargo's output
would make every release build fail, and `cargo clean` would delete it. This
script copies the newest build to rust/.runtime/mcp-bridge and writes a Claude
Desktop extension (Beaver3D-dev.mcpb) and Codex TOML snippet that start that copy.

Run it after each build. Install the extension once with --install; later runs
only refresh the bridge. Tool calls are answered by the Beaver3D app you have
open, so the bridge only needs a restart in Claude (turn the extension off and
on, or restart Claude) after a build that adds or changes MCP tools.
Use --install-codex to register the bridge in OpenAI Codex's configuration.
"""
import argparse
import filecmp
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time
import zipfile

ROOT = Path(__file__).resolve().parents[1]
WINDOWS = sys.platform == 'win32'
EXE = '.exe' if WINDOWS else ''
BRIDGE_DIR = ROOT / '.runtime' / 'mcp-bridge'
BRIDGE = BRIDGE_DIR / f'Beaver3D-MCP{EXE}'
BUNDLE = BRIDGE_DIR / 'Beaver3D-dev.mcpb'
CODEX_CONFIG = BRIDGE_DIR / 'Beaver3D-dev.codex.toml'
PLATFORM = {'win32': 'win32', 'darwin': 'darwin'}.get(sys.platform, 'linux')
BUILD = 'cargo build --release --locked --manifest-path rust/Cargo.toml'


def newest_build():
    """The most recently built app in rust/target, release or debug, any target triple."""
    name = f'beaver3d-rust{EXE}'
    found = [
        path
        for pattern in (f'target/*/{name}', f'target/*/*/{name}')
        for path in ROOT.glob(pattern)
        if path.parent.name in ('release', 'debug') and path.is_file()
    ]
    return max(found, key=lambda path: path.stat().st_mtime, default=None)


def refresh(source):
    """Copy source over the bridge. Returns 'current', 'updated' or 'pending'."""
    BRIDGE_DIR.mkdir(parents=True, exist_ok=True)
    if BRIDGE.is_file() and filecmp.cmp(source, BRIDGE, shallow=False):
        return 'current'
    staged = BRIDGE.with_name(BRIDGE.name + '.new')
    shutil.copy2(source, staged)
    status = 'updated'
    try:
        os.replace(staged, BRIDGE)
    except PermissionError:
        # Windows will not overwrite a running executable but does let it be
        # renamed. The running bridge keeps working; Claude starts the new copy
        # the next time it starts the server.
        os.replace(BRIDGE, BRIDGE.with_name(f'Beaver3D-MCP.{time.time_ns()}.old{EXE}'))
        os.replace(staged, BRIDGE)
        status = 'pending'
    for retired in BRIDGE_DIR.glob(f'Beaver3D-MCP.*.old{EXE}'):
        try:
            retired.unlink()
        except OSError:
            pass  # Still running; removed by a later run.
    return status


def version():
    text = (ROOT / 'Cargo.toml').read_text(encoding='utf-8')
    match = re.search(r'^version\s*=\s*"([^"]+)"', text, re.MULTILINE)
    return match.group(1) if match else '0.0.0'


def write_bundle():
    """Write the Claude Desktop extension that starts the bridge copy."""
    command = str(BRIDGE)
    manifest = {
        'manifest_version': '0.3',
        # Its own name, so it never shadows or is shadowed by an installed
        # Beaver3D's extension.
        'name': 'beaver3d-dev',
        'display_name': 'Beaver3D (dev build)',
        'version': f'{version()}-dev',
        'description': 'Lets Claude read and change Beaver3D render settings, materials and the camera, '
        'render, and compare against a reference image.',
        'long_description': f'Starts {command} --mcp, the development build copied from this checkout by '
        'rust/tools/setup_mcp_bridge.py, never an installed Beaver3D. It forwards each tool call to the running Beaver3D app: '
        'turn on Plugins > MCP Server there and keep the app open while Claude works.',
        'author': {'name': 'Cassandra Thompson', 'url': 'https://github.com/cass-teri/Beaver3D'},
        'homepage': 'https://github.com/cass-teri/Beaver3D',
        'license': 'MIT',
        'server': {
            'type': 'binary',
            'entry_point': command,
            'mcp_config': {'command': command, 'args': ['--mcp']},
        },
        'compatibility': {'platforms': [PLATFORM]},
    }
    staged = BUNDLE.with_name(BUNDLE.name + '.new')
    with zipfile.ZipFile(staged, 'w', zipfile.ZIP_DEFLATED) as bundle:
        bundle.writestr('manifest.json', json.dumps(manifest, indent=2, ensure_ascii=False) + '\n')
    os.replace(staged, BUNDLE)


def open_bundle():
    if WINDOWS:
        os.startfile(BUNDLE)
    elif sys.platform == 'darwin':
        subprocess.run(['open', str(BUNDLE)], check=True)
    else:
        sys.exit('Claude Desktop extensions are available on Windows and macOS. Use the Claude Code command above.')


def write_codex_config():
    """Write a snippet for Codex's config.toml; leave the user's other settings alone."""
    CODEX_CONFIG.write_text(
        '[mcp_servers.beaver3d-dev]\n'
        f'command = {json.dumps(str(BRIDGE), ensure_ascii=False)}\n'
        'args = ["--mcp"]\n', encoding='utf-8')


def install_codex():
    """Let Codex merge the server into its own configuration without a shell."""
    codex = shutil.which('codex')
    if codex is None:
        sys.exit(f'Could not find codex on PATH. Add the contents of {CODEX_CONFIG} to your Codex config.toml.')
    subprocess.run([codex, 'mcp', 'add', 'beaver3d-dev', '--', str(BRIDGE), '--mcp'], check=True)


def codex_command():
    command = str(BRIDGE).replace("'", "''" if WINDOWS else "'\"'\"'")
    return f"codex mcp add beaver3d-dev -- '{command}' --mcp"


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--exe', type=Path, help='build to copy (default: the newest in rust/target)')
    parser.add_argument('--install', action='store_true', help='open the extension so Claude Desktop installs it')
    parser.add_argument('--install-codex', action='store_true', help='register the bridge with OpenAI Codex (requires codex on PATH)')
    args = parser.parse_args()
    source = args.exe.resolve() if args.exe else newest_build()
    if source is None or not source.is_file():
        parser.error(f'No Beaver3D build found. Build it first: {BUILD}')

    status = refresh(source)
    first_run = not BUNDLE.exists()
    write_bundle()
    write_codex_config()
    print({'current': 'Bridge already matches', 'updated': 'Bridge updated from', 'pending': 'Bridge updated from'}[status], source)
    print(f'Bridge:    {BRIDGE}')
    print(f'Extension: {BUNDLE}')
    print(f'Claude Code: claude mcp add --scope user beaver3d-dev -- "{BRIDGE}" --mcp')
    print(f'OpenAI Codex: {codex_command()}')
    print(f'Codex config snippet: {CODEX_CONFIG}')
    if status == 'pending':
        print('An MCP client is still running the previous bridge. If this build changed MCP tools, '
              'restart the server in that client or restart the client.')
    if args.install_codex:
        install_codex()
        print('Registered beaver3d-dev with OpenAI Codex. Restart Codex to load the server.')
    if args.install:
        open_bundle()
        print('Opened the extension. Approve the install in Claude Desktop; this is only needed once.')
    elif first_run:
        print('Run again with --install, or open the extension file, to add it to Claude Desktop.')


if __name__ == '__main__':
    main()
