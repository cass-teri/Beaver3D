"""Versioned, authenticated localhost link to the Beaver3D Painter plugin.

Only named operations are accepted; no remote Python execution. Painter calls
Server.pump on its UI thread; socket workers never access Painter's API.
"""
import hmac
import json
import os
import pathlib
import queue
import secrets
import socket
import socketserver
import sys
import threading
import time

VERSION = 1
MAX_MESSAGE = 1024 * 1024


def settings_directory():
    if sys.platform == 'win32':
        return pathlib.Path(os.environ['APPDATA']) / 'Beaver3D'
    if sys.platform == 'darwin':
        return pathlib.Path.home() / 'Library/Application Support/Beaver3D'
    return pathlib.Path(os.environ.get('XDG_CONFIG_HOME', pathlib.Path.home() / '.config')) / 'Beaver3D'


def discovery_path():
    return pathlib.Path(os.environ.get('BEAVER_PAINTER_DISCOVERY',
                                       settings_directory() / 'painter-plugin.json'))


class NotRunning(ConnectionError):
    """No plugin is listening on the advertised port: Painter is closed or the plugin is off."""


def _discover(discovery=None):
    info = json.loads(pathlib.Path(discovery or discovery_path()).read_text(encoding='utf-8'))
    if info.get('version') != VERSION:
        raise RuntimeError('Incompatible Beaver3D Painter plugin; reinstall the plugin.')
    return info


def _exchange(info, operation, arguments, timeout, connect_timeout):
    packet = json.dumps({'version': VERSION, 'token': info['token'],
                         'operation': operation, 'arguments': arguments or {},
                         'timeout': timeout}).encode() + b'\n'
    if len(packet) > MAX_MESSAGE:
        raise RuntimeError('Painter link request exceeds 1 MiB.')
    try:
        connection = socket.create_connection(('127.0.0.1', info['port']), timeout=connect_timeout)
    except OSError as error:
        # A Painter that exits without stopping the plugin (crash, kill, some
        # shutdowns) leaves its discovery file behind. Any failure to connect
        # means nothing listens there. Windows retries a refused loopback
        # connect for about two seconds, so it often surfaces as a timeout.
        raise NotRunning('The Beaver3D Painter plugin is not running.') from error
    with connection:
        connection.settimeout(timeout + 2)
        connection.sendall(packet)
        with connection.makefile('rb') as stream:
            line = stream.readline(MAX_MESSAGE + 1)
    if not line or len(line) > MAX_MESSAGE or not line.endswith(b'\n'):
        raise RuntimeError('Invalid Painter link reply.')
    result = json.loads(line)
    if 'error' in result:
        raise RuntimeError(result['error'])
    return result['result']


def request(operation, arguments=None, timeout=600, discovery=None, connect_timeout=5):
    return _exchange(_discover(discovery), operation, arguments, timeout, connect_timeout)


def available(timeout=10, discovery=None):
    """The plugin's status, or None when no plugin is running so callers fall
    back to Painter's remote scripting. A plugin that accepts the connection
    but does not answer raises instead: falling back would launch a second
    Painter beside the one that is stuck."""
    try:
        info = _discover(discovery)
    except FileNotFoundError:
        return None
    try:
        return _exchange(info, 'status', None, timeout, connect_timeout=2)
    except NotRunning:
        return None
    except (OSError, ValueError, RuntimeError) as error:
        raise RuntimeError('The Beaver3D plugin in Painter is not responding. Close any open '
                           'dialog in Painter or wait for its current task to finish, then retry.') from error


class Server:
    def __init__(self, handler, path=None):
        self.handler = handler
        self.path = pathlib.Path(path or discovery_path())
        self.token = secrets.token_hex(32)
        self.pending = queue.Queue(maxsize=4)
        self.slots = threading.BoundedSemaphore(4)
        self.closed = False
        owner = self

        class Handler(socketserver.StreamRequestHandler):
            def handle(self):
                self.connection.settimeout(10)
                try:
                    line = self.rfile.readline(MAX_MESSAGE + 1)
                    if len(line) > MAX_MESSAGE or not line.endswith(b'\n'):
                        raise RuntimeError('Invalid Painter link request.')
                    packet = json.loads(line)
                    token = packet.get('token', '')
                    if not isinstance(token, str) or not hmac.compare_digest(token, owner.token):
                        raise RuntimeError('Painter link authentication failed.')
                    if packet.get('version') != VERSION:
                        raise RuntimeError('Incompatible Painter link version.')
                    if packet.get('operation') not in ('status', 'export', 'reload_mesh'):
                        raise RuntimeError('Unsupported Painter link operation.')
                    if not isinstance(packet.get('arguments'), dict):
                        raise RuntimeError('Painter link arguments must be an object.')
                    timeout = max(1, min(600, float(packet.get('timeout', 600))))
                    done, replies = threading.Event(), []
                    owner.pending.put_nowait((packet, time.monotonic() + timeout, done, replies))
                    if not done.wait(timeout):
                        raise RuntimeError('Painter link timed out. A mesh reload already running may still finish; check Painter before retrying.')
                    response = replies[0]
                except Exception as error:
                    response = {'error': str(error)}
                encoded = json.dumps(response).encode() + b'\n'
                if len(encoded) > MAX_MESSAGE:
                    encoded = b'{"error":"Painter link reply exceeds 1 MiB."}\n'
                try:
                    self.wfile.write(encoded)
                except OSError:
                    pass

        class TCPServer(socketserver.ThreadingTCPServer):
            daemon_threads = True
            block_on_close = False

            def process_request(self, request, client_address):
                if not owner.slots.acquire(blocking=False):
                    self.shutdown_request(request)
                    return
                try:
                    super().process_request(request, client_address)
                except Exception:
                    owner.slots.release()
                    raise

            def process_request_thread(self, request, client_address):
                try:
                    super().process_request_thread(request, client_address)
                finally:
                    owner.slots.release()

        self.socket = TCPServer(('127.0.0.1', 0), Handler)
        self.thread = threading.Thread(target=self.socket.serve_forever, daemon=True)
        self.thread.start()
        self.path.parent.mkdir(parents=True, exist_ok=True)
        temporary = self.path.with_suffix('.next')
        fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, 'w', encoding='utf-8') as stream:
            json.dump({'version': VERSION, 'port': self.socket.server_address[1],
                       'token': self.token, 'pid': os.getpid()}, stream)
        temporary.replace(self.path)

    def pump(self):
        """Must run on Painter's main thread. Callbacks can finish asynchronously."""
        while not self.pending.empty():
            packet, deadline, done, replies = self.pending.get_nowait()
            if time.monotonic() >= deadline or self.closed:
                replies.append({'error': 'Painter request expired before execution.'})
                done.set()
                continue

            def finish(result=None, error=None, done=done, replies=replies):
                if not done.is_set():
                    replies.append({'error': str(error)} if error else {'result': result})
                    done.set()

            try:
                self.handler(packet['operation'], packet['arguments'], finish)
            except Exception as error:
                finish(error=error)

    def close(self):
        self.closed = True
        self.socket.shutdown()
        self.socket.server_close()
        while not self.pending.empty():
            _, _, done, replies = self.pending.get_nowait()
            replies.append({'error': 'Painter plugin stopped.'})
            done.set()
        try:
            if json.loads(self.path.read_text(encoding='utf-8')).get('token') == self.token:
                self.path.unlink()
        except (OSError, ValueError):
            pass
