import json
import base64
import io
import pathlib
import sys
import tempfile
import types
import unittest
from unittest.mock import Mock, patch
import import_spp


class BridgeTests(unittest.TestCase):
    def test_probe_and_import_support_ipv4_or_ipv6_only_painter(self):
        ipv4 = (import_spp.socket.AF_INET, import_spp.socket.SOCK_STREAM,
                import_spp.socket.IPPROTO_TCP, '', ('127.0.0.1', 60041))
        ipv6 = (import_spp.socket.AF_INET6, import_spp.socket.SOCK_STREAM,
                import_spp.socket.IPPROTO_TCP, '', ('::1', 60041, 0, 0))
        for available_family in (import_spp.socket.AF_INET, import_spp.socket.AF_INET6):
            with self.subTest(family=available_family), tempfile.TemporaryDirectory() as temp:
                def addresses(host, port, *args):
                    # A numeric IPv4 address cannot reach an IPv6-only listener.
                    return [ipv6, ipv4] if host == 'localhost' else [ipv4]

                def transport(family, *args):
                    channel = Mock()
                    if family != available_family:
                        channel.connect.side_effect = ConnectionRefusedError('No listener')
                    sent = bytearray()
                    channel.sendall.side_effect = sent.extend

                    def response_file(*args):
                        payload = bytes(sent).split(b'\r\n\r\n', 1)[1]
                        code = base64.b64decode(json.loads(payload)['python']).decode()
                        exec(code, {}, {})
                        return io.BytesIO(b'HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n')

                    channel.makefile.side_effect = response_file
                    return channel

                with patch.object(import_spp.socket, 'getaddrinfo', side_effect=addresses), \
                     patch.object(import_spp.socket, 'socket', side_effect=transport):
                    self.assertTrue(import_spp.connected())
                    self.assertEqual(import_spp.remote('result = 42', pathlib.Path(temp)), 42)

    def test_launcher_exit_does_not_abort_delayed_service(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            with patch.object(import_spp, 'connected', side_effect=[False, False, True]), \
                 patch.object(import_spp.subprocess, 'Popen') as launch, \
                 patch.object(import_spp, 'remote', return_value=True), \
                 patch.object(import_spp.time, 'sleep') as sleep:
                launch.return_value.poll.return_value = 0
                import_spp.export_project(directory / 'test.spp', directory, 'painter')
                sleep.assert_called_once()
                launch.return_value.poll.assert_not_called()

    def test_stale_plugin_discovery_falls_back_to_remote_scripting(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            discovery = directory / 'painter-plugin.json'
            discovery.write_text(json.dumps({'version': 1, 'port': 50123, 'token': 'stale'}), encoding='utf-8')
            with patch.dict(import_spp.painter_link.os.environ, {'BEAVER_PAINTER_DISCOVERY': str(discovery)}), \
                 patch.object(import_spp.painter_link.socket, 'create_connection',
                              side_effect=TimeoutError('timed out')), \
                 patch.object(import_spp, 'connected', return_value=True), \
                 patch.object(import_spp, 'select_project'), \
                 patch.object(import_spp, 'remote', return_value=True) as remote:
                import_spp.export_project(directory / 'test.spp', directory, 'painter')
            # The export script ran through Painter's remote scripting instead of aborting.
            self.assertTrue(remote.call_args.args[0].startswith('_beaver_directory = '))
            self.assertEqual(remote.call_args.kwargs.get('timeout'), 600)

    def test_service_startup_has_a_deadline(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            with patch.object(import_spp, 'connected', return_value=False), \
                 patch.object(import_spp.subprocess, 'Popen'), \
                 patch.object(import_spp.time, 'monotonic', side_effect=[0, 181, 181]):
                with self.assertRaisesRegex(RuntimeError, 'save your work and quit Painter'):
                    import_spp.export_project(directory / 'test.spp', directory, 'painter')

    def test_helpers_can_read_export_context_with_split_remote_namespace(self):
        with tempfile.TemporaryDirectory() as temp:
            connection = Mock()
            def request(method, route, payload, headers):
                code = base64.b64decode(json.loads(payload)['python']).decode()
                exec(code, {}, {})
            connection.request.side_effect = request
            connection.getresponse.return_value.status = 200
            connection.getresponse.return_value.read.return_value = b''
            with patch.object(import_spp.http.client, 'HTTPConnection', return_value=connection):
                result = import_spp.remote('context = 42\ndef helper():\n    return context\nresult = helper()', pathlib.Path(temp))
            self.assertEqual(result, 42)

    def test_unresponsive_remote_has_actionable_timeout(self):
        with tempfile.TemporaryDirectory() as temp:
            connection = Mock()
            connection.getresponse.side_effect = TimeoutError()
            with patch.object(import_spp.http.client, 'HTTPConnection', return_value=connection):
                with self.assertRaisesRegex(RuntimeError, 'stopped responding'):
                    import_spp.remote('result = True', pathlib.Path(temp), timeout=1)
            connection.close.assert_called_once()

    def test_switches_saved_projects_but_preserves_unsaved_work(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            current = directory / 'Current.spp'
            requested = directory / 'Requested.spp'
            for path in (current, requested):
                path.touch()
            package = types.ModuleType('substance_painter')
            project = types.ModuleType('substance_painter.project')
            package.project = project

            def execute(code, directory, timeout=30):
                namespace = {}
                exec(code, namespace, namespace)
                return namespace['result']

            modules = {'substance_painter': package, 'substance_painter.project': project}
            with patch.dict(sys.modules, modules), patch.object(import_spp, 'remote', side_effect=execute):
                project.is_open = Mock(side_effect=[True, False])
                project.file_path = Mock(return_value=str(current))
                project.is_in_edition_state = Mock(return_value=True)
                project.needs_saving = Mock(return_value=False)
                project.close = Mock()
                project.open = Mock()
                import_spp.select_project(requested, directory)
                project.close.assert_called_once_with()
                project.open.assert_called_once_with(str(requested))

                project.is_open = Mock(return_value=True)
                project.close.reset_mock()
                project.open.reset_mock()
                project.needs_saving.return_value = True
                with self.assertRaisesRegex(RuntimeError, 'Current.spp has unsaved changes'):
                    import_spp.select_project(requested, directory)
                import_spp.select_project(current, directory)
                project.close.assert_not_called()
                project.open.assert_not_called()

    def test_failed_bridge_records_remote_exception_before_traceback(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            argv = ['import_spp', '--input', str(directory / 'test.spp'),
                    '--output', str(directory / 'mesh.usdc'), '--painter', 'painter']
            remote_error = 'Traceback (most recent call last):\nValueError: missing mesh UVs\n'
            with patch('sys.argv', argv), \
                 patch.object(import_spp, 'export_project', side_effect=RuntimeError(remote_error)):
                with self.assertRaises(RuntimeError):
                    import_spp.main()
            failure = json.loads((directory / 'PainterFailure.json').read_text())
            self.assertEqual(failure['summary'], 'ValueError: missing mesh UVs')
            self.assertIn('Traceback (most recent call last):', failure['detail'])

    def test_progress_is_readable_json(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            import_spp.progress(directory, 'Exporting texture set 2/3')
            self.assertEqual(json.loads((directory / 'PainterProgress.json').read_text())['message'], 'Exporting texture set 2/3')

    def test_progress_waits_out_a_locked_file_and_never_fails(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            published = directory / 'PainterProgress.json'
            replace = pathlib.Path.replace
            attempts = []

            def locked_twice(path, target):
                attempts.append(target)
                if len(attempts) <= 2:
                    raise PermissionError(5, 'Access is denied')
                return replace(path, target)

            with patch.object(pathlib.Path, 'replace', locked_twice), patch.object(import_spp.time, 'sleep'):
                import_spp.progress(directory, 'Exporting texture set 6/7')
            self.assertEqual(len(attempts), 3)
            self.assertEqual(json.loads(published.read_text())['message'], 'Exporting texture set 6/7')
            with patch.object(pathlib.Path, 'replace', side_effect=PermissionError(5, 'Access is denied')), \
                 patch.object(import_spp.time, 'sleep'):
                import_spp.progress(directory, 'Exporting texture set 7/7')
            self.assertEqual(json.loads(published.read_text())['message'], 'Exporting texture set 6/7')


if __name__ == '__main__':
    unittest.main()
