"""Beaver3D link: Painter Python plugin. Installed by setup_painter_plugin.py.

The plugin is one package so Painter lists only `beaver3d`: Painter treats every
module in python/plugins as a plugin, including helper packages.
"""
import importlib
import json
import os
import pathlib
import queue
import runpy
import socket
import subprocess
import tempfile
import threading

from . import painter_context, painter_link

# The helper modules and config.json are installed beside this file.
_support = pathlib.Path(__file__).parent
_server = None
_timer = None
_actions = []
_messages = queue.Queue()
_busy = False


def _export(directory):
    import substance_painter.project as project
    if not project.is_open() or not project.is_in_edition_state() or not project.file_path():
        raise RuntimeError('Save the Painter project once and wait for it to finish loading before sending.')
    folder = pathlib.Path(directory)
    if not folder.is_absolute():
        raise RuntimeError('Export directory must be absolute.')
    folder.mkdir(parents=True, exist_ok=True)
    # No save or resource copying: the editable data stays in this project.
    context = painter_context.write(folder)
    runpy.run_path(str(_support / 'painter_export.py'), init_globals={'_beaver_directory': str(folder)})
    return {'source': project.file_path(), 'projectId': context['projectId'],
            'context': str(folder / 'PainterContext.json')}


def _handle(operation, arguments, finish):
    global _busy
    import substance_painter.project as project
    import substance_painter.textureset as textureset
    if operation == 'status':
        finish({'version': 1, 'busy': _busy, 'source': project.file_path() if project.is_open() else None,
                'projectId': str(project.get_uuid()) if project.is_open() else None})
        return
    if _busy:
        raise RuntimeError('The Painter link is already transferring a project. Wait for it to finish.')
    if operation == 'export':
        painter_context.validate_target(arguments['source'])
        _busy = True
        try:
            finish(_export(arguments['directory']))
        finally:
            _busy = False
        return
    painter_context.validate_target(arguments['source'], arguments.get('projectId'))
    incoming = set(arguments['names'])
    missing = [painter_context.name_of(s) for s in textureset.all_texture_sets()
               if painter_context.name_of(s) not in incoming
               and painter_context.name_of(s, 'original_name') not in incoming]
    if missing:
        raise RuntimeError('Sending would remove Painter Texture Sets: ' + ', '.join(missing))
    mesh = pathlib.Path(arguments['mesh'])
    if not mesh.is_absolute() or not mesh.is_file():
        raise RuntimeError('The returned mesh must be an existing absolute path.')
    settings = project.MeshReloadingSettings(import_cameras=False, preserve_strokes=True)
    if arguments.get('unwrap'):
        settings.auto_unwrap_settings = project.AutoUnwrapSettings()
    _busy = True

    def finished(status):
        global _busy
        _busy = False
        if status != project.ReloadMeshStatus.SUCCESS:
            finish(error='Painter could not reload the mesh; check Painter before saving.')
        else:
            finish({'message': 'Painter reloaded the linked mesh. Its editable layers, masks, generators, resources and shader settings were retained. Review it in Painter and save when ready.'})

    try:
        project.reload_mesh(str(mesh), settings, finished)
    except Exception:
        _busy = False
        raise


def _beaver_call(tool, arguments):
    discovery = pathlib.Path(os.environ.get('BEAVER_MCP_DISCOVERY',
                                            painter_link.settings_directory() / 'mcp-server.json'))
    info = json.loads(discovery.read_text(encoding='utf-8'))
    with socket.create_connection(('127.0.0.1', info['port']), timeout=10) as connection:
        connection.settimeout(60)
        connection.sendall(json.dumps({'token': info['token'], 'tool': tool,
                                       'arguments': arguments}).encode() + b'\n')
        with connection.makefile('rb') as stream:
            line = stream.readline(painter_link.MAX_MESSAGE + 1)
    if not line or len(line) > painter_link.MAX_MESSAGE:
        raise RuntimeError('Invalid Beaver3D reply.')
    response = json.loads(line)
    if 'error' in response:
        raise RuntimeError(str(response['error']))
    if response.get('isError'):
        raise RuntimeError(' '.join(c.get('text', '') for c in response.get('content', [])))
    return response


def _send(append=False):
    global _busy
    if _busy:
        return
    _busy = True
    try:
        config = json.loads((_support / 'config.json').read_text(encoding='utf-8'))
        # Each transfer stays available until Beaver has packaged its source.
        root = painter_link.settings_directory() / 'PainterTransfers'
        root.mkdir(parents=True, exist_ok=True)
        directory = pathlib.Path(tempfile.mkdtemp(prefix='painter-', dir=root))
        exported = _export(directory)
        _busy = True
    except Exception as error:
        _busy = False
        print('Beaver3D: ' + str(error))
        return

    def worker():
        try:
            output = directory / 'Painter.usdc'
            options = {'capture_output': True, 'text': True}
            if os.name == 'nt':
                options['creationflags'] = subprocess.CREATE_NO_WINDOW
            converted = subprocess.run([config['python'], '-B', str(_support / 'painter_usd.py'),
                                        '--directory', str(directory), '--output', str(output),
                                        '--source', exported['source']], timeout=600, **options)
            if converted.returncode:
                raise RuntimeError(converted.stderr.strip() or 'Painter USD conversion failed.')
            _beaver_call('project', {'action': 'append' if append else 'open', 'path': str(output)})
            _messages.put('Import started in Beaver3D. Check its import status before returning the mesh.')
        except Exception as error:
            _messages.put('Transfer failed: ' + str(error))
        finally:
            _messages.put(None)

    threading.Thread(target=worker, daemon=True).start()


def _pump():
    global _busy
    _server.pump()
    while not _messages.empty():
        message = _messages.get_nowait()
        if message is None:
            _busy = False
        else:
            print('Beaver3D: ' + message)


def start_plugin():
    global _server, _timer
    import substance_painter.ui as ui
    try:
        from PySide6 import QtCore, QtGui
        Action = QtGui.QAction
    except ImportError:
        from PySide2 import QtCore, QtWidgets
        Action = QtWidgets.QAction
    if _server is not None:
        return
    _server = painter_link.Server(_handle)
    _timer = QtCore.QTimer()
    _timer.timeout.connect(_pump)
    _timer.start(100)
    for label, append in [('Send to Beaver3D', False), ('Append to Beaver3D', True)]:
        action = Action(label)
        action.triggered.connect(lambda checked=False, append=append: _send(append))
        ui.add_action(ui.ApplicationMenu.File, action)
        _actions.append(action)
    print('Beaver3D link enabled. Keep this project open for editable round trips.')


def close_plugin():
    global _server, _timer
    import substance_painter.ui as ui
    if _timer:
        _timer.stop()
        _timer = None
    if _server:
        _server.close()
        _server = None
    for action in _actions:
        ui.delete_ui_element(action)
    _actions.clear()


def reload_plugin():
    # Painter reloads only this module; reload the helpers so a reinstall takes effect.
    importlib.reload(painter_link)
    importlib.reload(painter_context)
