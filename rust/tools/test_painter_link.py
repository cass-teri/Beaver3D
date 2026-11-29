"""Real socket transport and Painter plugin preflight/lifecycle regressions."""
import importlib.util
import json
import pathlib
import socket
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
from unittest.mock import Mock, patch

import painter_context
import painter_link
import setup_painter_plugin


class LinkTests(unittest.TestCase):
    def test_socket_dispatch_runs_only_on_the_pump_thread_and_cleans_up(self):
        with tempfile.TemporaryDirectory() as temp:
            path = pathlib.Path(temp) / 'discovery.json'
            threads, results = [], []

            def handler(operation, args, finish):
                threads.append(threading.get_ident())
                finish({'echo': args})

            server = painter_link.Server(handler, path)
            try:
                worker = threading.Thread(target=lambda: results.append(
                    painter_link.request('status', {'test': 'é'}, discovery=path, timeout=3)))
                worker.start()
                deadline = time.monotonic() + 3
                while server.pending.empty() and time.monotonic() < deadline:
                    time.sleep(.005)
                self.assertEqual(threads, [])
                server.pump()
                worker.join(4)
                self.assertEqual(threads, [threading.get_ident()])
                self.assertEqual(results, [{'echo': {'test': 'é'}}])
            finally:
                server.close()
            self.assertFalse(path.exists())

    def test_rejects_wrong_token_version_and_executable_operations(self):
        with tempfile.TemporaryDirectory() as temp:
            path = pathlib.Path(temp) / 'discovery.json'
            handler = Mock()
            server = painter_link.Server(handler, path)
            try:
                for extra in ({'token': 'bad'}, {'version': 999}, {'operation': 'exec'}):
                    packet = {'token': server.token, 'version': 1, 'operation': 'status', 'arguments': {}}
                    packet.update(extra)
                    with socket.create_connection(server.socket.server_address, timeout=2) as connection:
                        connection.sendall(json.dumps(packet).encode() + b'\n')
                        response = json.loads(connection.makefile('rb').readline())
                    self.assertIn('error', response)
                server.pump()
                handler.assert_not_called()
            finally:
                server.close()

    def test_expired_queued_mesh_reload_is_not_executed(self):
        with tempfile.TemporaryDirectory() as temp:
            handler = Mock()
            server = painter_link.Server(handler, pathlib.Path(temp) / 'link.json')
            try:
                done, replies = threading.Event(), []
                server.pending.put(({'operation': 'reload_mesh', 'arguments': {}},
                                    time.monotonic() - 1, done, replies))
                server.pump()
                self.assertTrue(done.is_set())
                self.assertIn('expired', replies[0]['error'])
                handler.assert_not_called()
            finally:
                server.close()


def load_plugin():
    support = types.ModuleType('beaver3d_support')
    support.painter_context = painter_context
    support.painter_link = painter_link
    path = pathlib.Path(__file__).parents[1] / 'painter_plugin/beaver3d.py'
    spec = importlib.util.spec_from_file_location('test_beaver3d_plugin', path)
    module = importlib.util.module_from_spec(spec)
    with patch.dict(sys.modules, {'beaver3d_support': support}):
        spec.loader.exec_module(module)
    return module


class PluginTests(unittest.TestCase):
    def test_installer_produces_a_complete_self_contained_plugin_package(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            plugin = setup_painter_plugin.install(directory / 'plugins', sys.executable)
            self.assertTrue(plugin.is_file())
            support = plugin.with_name('beaver3d_support')
            config = json.loads((support / 'config.json').read_text(encoding='utf-8'))
            self.assertEqual(pathlib.Path(config['python']), pathlib.Path(sys.executable).resolve())
            for filename in ('painter_link.py', 'painter_context.py', 'painter_export.py', 'painter_usd.py'):
                self.assertTrue((support / filename).is_file())
            self.assertEqual(list(directory.rglob('*.spp')), [])
            # Import the installed copy without this checkout or mocked helpers.
            subprocess.run([sys.executable, '-I', '-B', '-c',
                            'import sys; sys.path.insert(0, sys.argv[1]); '
                            'import beaver3d; '
                            'assert callable(beaver3d.start_plugin); '
                            'assert callable(beaver3d.painter_link.Server)',
                            str(plugin.parent)], check=True, capture_output=True, text=True)

    def test_failed_helper_copy_does_not_publish_a_broken_entry_point(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp) / 'plugins'
            with patch.object(setup_painter_plugin.shutil, 'copy2', side_effect=PermissionError('blocked')):
                with self.assertRaises(PermissionError):
                    setup_painter_plugin.install(directory, sys.executable)
            self.assertFalse((directory / 'beaver3d.py').exists())

    def setUp(self):
        from test_painter_send import FakePainter, FakeTextureSet
        self.painter = FakePainter(pathlib.Path('/art/Hero.spp'),
                                   [FakeTextureSet('Renamed body', 'body')], unsaved=True)
        self.painter.project.get_uuid = lambda: 'hero-identity'
        self.modules = self.painter.modules()
        self.plugin = load_plugin()

    def test_return_keeps_native_state_and_accepts_a_moved_project_with_same_uuid(self):
        with tempfile.TemporaryDirectory() as temp, patch.dict(sys.modules, self.modules):
            mesh = pathlib.Path(temp) / 'Hero.obj'
            mesh.touch()
            finish = Mock()
            self.plugin._handle('reload_mesh', {'source': '/old/Hero.spp', 'projectId': 'hero-identity',
                                                'mesh': str(mesh), 'names': ['body']}, finish)
            self.assertEqual(len(self.painter.reloaded), 1)
            self.assertTrue(self.painter.reloaded[0][1].preserve_strokes)
            self.assertFalse(self.plugin._busy)
            self.painter.project.close.assert_not_called()
            self.painter.project.open.assert_not_called()
            self.assertIn('editable layers', finish.call_args.args[0]['message'])

    def test_wrong_identity_and_missing_sets_fail_before_reload(self):
        with patch.dict(sys.modules, self.modules):
            with self.assertRaisesRegex(RuntimeError, 'different identity'):
                self.plugin._handle('reload_mesh', {'source': '/art/Hero.spp', 'projectId': 'other'}, Mock())
            with self.assertRaisesRegex(RuntimeError, 'would remove.*Renamed body'):
                self.plugin._handle('reload_mesh', {'source': '/art/Hero.spp', 'projectId': 'hero-identity',
                                                    'names': []}, Mock())
        self.assertEqual(self.painter.reloaded, [])

    def test_inventory_captures_masks_generator_parameters_and_shader_without_mutation(self):
        channel = types.SimpleNamespace(name='BaseColor')
        procedural = types.SimpleNamespace(resource_id=types.SimpleNamespace(name='dirt', url=lambda: 'resource://dirt'),
                                           get_parameters=lambda: {'seed': 42, 'balance': .25})
        class GeneratorEffectNode:
            def uid(self): return 2
            def get_name(self): return 'Dirt'
            def is_visible(self): return True
            def get_source(self): return procedural
        class PaintLayerNode:
            def uid(self): return 1
            def get_name(self): return 'Hand painted mask'
            def is_visible(self): return True
            def has_mask(self): return True
            def mask_effects(self): return [GeneratorEffectNode()]
        stack = types.SimpleNamespace(all_channels=lambda: [channel])
        texture_set = self.painter.package.textureset.all_texture_sets()[0]
        texture_set.all_stacks = lambda: [stack]
        layers = types.ModuleType('substance_painter.layerstack')
        layers.get_root_layer_nodes = lambda _: [PaintLayerNode()]
        js = types.ModuleType('substance_painter.js')
        js.evaluate = lambda _: json.dumps({'shaders': {'Original': {'ior': 1.6}}})
        with patch.dict(sys.modules, {**self.modules, 'substance_painter.layerstack': layers,
                                      'substance_painter.js': js}):
            context = painter_context.capture()
        self.assertEqual(context['projectId'], 'hero-identity')
        layer = context['textureSets'][0]['stacks'][0]['layers'][0]
        self.assertTrue(layer['has_mask'])
        self.assertEqual(layer['storage'], 'native-painter-project')
        self.assertEqual(layer['mask_effects'][0]['source']['get_parameters']['seed'], 42)
        self.assertEqual(layer['mask_effects'][0]['source']['resource_id'], 'resource://dirt')
        self.assertEqual(context['shaders']['shaders']['Original']['ior'], 1.6)
        self.assertEqual(context['warnings'], [])
        self.painter.project.close.assert_not_called()


if __name__ == '__main__':
    unittest.main()
