"""Painter remote bridge. Runs under Beaver's OpenUSD Python, not Painter's."""
import argparse
import base64
import http.client
import json
import pathlib
import socket
import subprocess
import time
import traceback
import painter_link


def progress(directory, message):
    # Beaver polls this file, and Windows refuses to replace a file another
    # process (Beaver, an antivirus scan) has open. Progress is advisory:
    # retry briefly, then skip this update rather than fail the import.
    temporary = directory / 'PainterProgress.next'
    for _ in range(40):
        try:
            temporary.write_text(json.dumps({'message': message}))
            temporary.replace(directory / 'PainterProgress.json')
            return
        except PermissionError:
            time.sleep(.025)


def remote(code, directory, timeout=30):
    reply = directory / 'reply.json'
    reply.unlink(missing_ok=True)
    # Painter's remote executor may use separate globals/locals dictionaries.
    # Run in one explicit namespace so helper functions see the export context.
    wrapped = ('import json, traceback\ntry:\n'
               '    _scope = {}\n' +
               f'    exec({code!r}, _scope, _scope)\n' +
               '    _reply = {"result": _scope["result"]}\nexcept Exception:\n'
               '    _reply = {"error": traceback.format_exc()}\n' +
               f'with open({str(reply)!r}, "w") as _f: json.dump(_reply, _f)\n')
    # Painter binds to localhost, which may resolve to IPv6 rather than IPv4.
    connection = http.client.HTTPConnection('localhost', 60041, timeout=timeout)
    try:
        connection.request('POST', '/run.json', json.dumps({
            'python': base64.b64encode(wrapped.encode()).decode()
        }), {'Content-Type': 'application/json'})
        response = connection.getresponse()
        body = response.read()
        if response.status != 200:
            raise RuntimeError(f'Painter scripting failed: {body.decode(errors="replace")}')
    except (TimeoutError, socket.timeout) as error:
        raise RuntimeError('Painter stopped responding to the import request. Check Painter for dialogs or a busy operation, then retry. Painter has been left open.') from error
    finally:
        connection.close()
    if not reply.is_file():
        raise RuntimeError('Painter did not execute the import request. Check its Python console.')
    value = json.loads(reply.read_text())
    if 'error' in value:
        raise RuntimeError(value['error'])
    return value['result']


def connected():
    connection = http.client.HTTPConnection('localhost', 60041, timeout=1)
    try:
        connection.connect()
        return True
    except OSError:
        return False
    finally:
        connection.close()


def select_project(source, directory, retry=None):
    """Make `source` Painter's open project. Another open project is closed only
    when Painter reports it saved; `retry` ends the messages that ask the user
    to save first."""
    retry = retry or f'retry importing {source.name}'
    progress(directory, 'Opening the Painter project…')
    state = remote(f"""
import pathlib
import substance_painter.project as project

requested = pathlib.Path({str(source)!r})
retry = {retry!r}
if not requested.is_file():
    raise RuntimeError(f"Painter project file not found: {{requested}}")

result = 'closed'
if project.is_open():
    current = project.file_path()
    current = pathlib.Path(current) if current else None
    if current and (current.resolve() == requested or
                    (current.is_file() and current.samefile(requested))):
        result = 'selected'
    else:
        label = current.name if current else 'the untitled project'
        if not project.is_in_edition_state():
            raise RuntimeError(f"Painter is busy with {{label}}. Wait for it to finish, then retry.")
        # Painter's close() discards unsaved changes. Check in the same remote
        # execution so no user action can intervene between the check and close.
        needs_saving = getattr(project, 'needs_saving', None)
        if not current or not current.is_file() or needs_saving is None:
            raise RuntimeError(f"Save and close {{label}} in Painter, then {{retry}}.")
        if needs_saving():
            raise RuntimeError(f"{{label}} has unsaved changes in Painter. Save it, then {{retry}}.")
        project.close()
        result = 'switching'
""", directory, timeout=120)

    if state == 'selected':
        return
    if state == 'switching':
        progress(directory, 'Switching to the selected Painter project…')
        deadline = time.monotonic() + 30
        while remote('import substance_painter.project as project\nresult = project.is_open()', directory):
            if time.monotonic() >= deadline:
                raise RuntimeError('Painter did not finish closing its previous project. Check Painter and retry.')
            time.sleep(.25)
    remote('import substance_painter.project as project\n'
           f'project.open({str(source)!r})\nresult = True', directory, timeout=120)


def start_painter(directory, executable, action='Import scene'):
    """Connect to Painter's scripting service, launching Painter if needed.
    `action` names the Beaver command to retry in the startup failure message."""
    if not connected():
        progress(directory, "Starting Painter scripting service…")
        # Keep Painter running after import; never terminate the user's application.
        with open(directory / 'painter-startup.log', 'w') as log:
            subprocess.Popen([executable, '--enable-remote-scripting'], stdout=log, stderr=log)
        started = time.monotonic()
        deadline = started + 180
        while not connected():
            elapsed = time.monotonic() - started
            progress(directory, f"Waiting for Painter scripting ({int(elapsed)}s / 180s)… Check Painter for startup dialogs.")
            # Steam/macOS launchers may exit before the actual application is ready.
            # A launcher exit is not evidence that the scripting service failed.
            if time.monotonic() > deadline:
                raise RuntimeError(f'Painter scripting is unavailable. If Painter is already open, save your work and quit Painter, then retry {action} in Beaver; Beaver will launch it with scripting enabled. Check Painter for startup or licensing dialogs.')
            time.sleep(.5)


def export_project(source, directory, executable):
    if painter_link.available() is not None:
        progress(directory, 'Exporting through the Beaver3D Painter plugin…')
        painter_link.request('export', {'source': str(source), 'directory': str(directory)})
        return
    start_painter(directory, executable)
    select_project(source, directory)
    progress(directory, 'Waiting for Painter to finish loading the project…')
    deadline = time.monotonic() + 300
    while not remote('import substance_painter.project as project\nresult = project.is_in_edition_state()', directory):
        if time.monotonic() > deadline:
            raise RuntimeError('Timed out waiting for Painter to open the project. Check Painter for dialogs.')
        time.sleep(.5)
    script = pathlib.Path(__file__).with_name('painter_export.py').read_text()
    progress(directory, 'Exporting Painter mesh and textures…')
    remote(f'_beaver_directory = {str(directory)!r}\n' + script + '\nresult = True', directory, timeout=600)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--input', required=True)
    parser.add_argument('--output', required=True)
    parser.add_argument('--painter', required=True)
    args = parser.parse_args()
    output = pathlib.Path(args.output)
    source = pathlib.Path(args.input).resolve()
    try:
        export_project(source, output.parent, args.painter)
        progress(output.parent, 'Converting Painter mesh and material bindings…')
        from painter_usd import convert
        convert(output.parent, output, source)
    except Exception as error:
        detail = traceback.format_exc().strip()
        lines = str(error).strip().splitlines()
        summary = lines[-1].strip() if lines else type(error).__name__
        # A remote traceback can itself be the exception's message.
        # Keep its final error in the status bar and the whole stack for copying.
        (output.parent / 'PainterFailure.json').write_text(json.dumps({
            'summary': summary, 'detail': detail,
        }), encoding='utf-8')
        raise


if __name__ == '__main__':
    main()
