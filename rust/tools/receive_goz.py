"""Windows GoZ receiver; the installer prepends BRIDGE and OBJECT_LIST paths.

Reuse the open Beaver3D through its stable MCP bridge, preserving other models.
The receiver never discards unsaved work, starts a second app, or saves projects.
"""
import json
from pathlib import Path
import subprocess


def call(bridge, name, arguments):
    request = {'jsonrpc': '2.0', 'id': 1, 'method': 'tools/call',
               'params': {'name': name, 'arguments': arguments}}
    result = subprocess.run(
        [str(bridge), '--mcp'], input=json.dumps(request) + '\n',
        capture_output=True, text=True, timeout=60,
        creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0),
    )
    if result.returncode:
        raise RuntimeError(result.stderr or 'The MCP bridge failed.')
    replies = [json.loads(line) for line in result.stdout.splitlines() if line.strip()]
    reply = next((r for r in replies if r.get('id') == 1), {})
    if 'error' in reply:
        raise RuntimeError(str(reply['error']))
    value = reply.get('result')
    if value is None or value.get('isError'):
        raise RuntimeError(str(value or 'No reply from Beaver3D.'))
    return value


def receive(bridge, object_list, directory):
    # Observe the app before any mutation. An unavailable/disabled MCP Server
    # leaves both the current scene and ZBrush's object list untouched.
    call(bridge, 'get_application_state', {'section': 'status'})
    transfer = directory / 'Incoming.beavergoz'
    temporary = transfer.with_suffix('.tmp')
    temporary.write_bytes(object_list.read_bytes())
    temporary.replace(transfer)
    return call(bridge, 'project', {
        'action': 'append', 'path': str(transfer.resolve()),
        'reason': 'Receive SubTools from ZBrush through GoZ',
    })


if __name__ == '__main__':
    directory = Path(__file__).resolve().parent
    try:
        result = receive(Path(BRIDGE), Path(OBJECT_LIST), directory)
    except Exception as error:
        (directory / 'Receive.log').write_text(str(error) + '\n', encoding='utf-8')
        raise SystemExit(1)
    (directory / 'Receive.log').write_text(json.dumps(result) + '\n', encoding='utf-8')
