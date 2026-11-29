"""Run painter_send.py's remote code against a stand-in Painter API."""
import argparse
import json
import pathlib
import sys
import tempfile
import types
import unittest
from unittest.mock import Mock, patch

import import_spp
import painter_send


class FakeTextureSet:
    def __init__(self, name, original):
        self._name = name
        self.original_name = original

    def name(self):
        return self._name


class FakePainter:
    """Just enough of substance_painter for the bridge's remote requests."""

    def __init__(self, current=None, sets=(), unsaved=False):
        self.package = types.ModuleType('substance_painter')
        project = types.ModuleType('substance_painter.project')
        textureset = types.ModuleType('substance_painter.textureset')
        self.package.project = project
        self.package.textureset = textureset
        self.open_path = current
        self.reloaded = []
        self.created = []
        project.ReloadMeshStatus = types.SimpleNamespace(SUCCESS=0, ERROR=2)
        project.NormalMapFormat = types.SimpleNamespace(OpenGL='OpenGL')
        project.ProjectWorkflow = types.SimpleNamespace(Default='Default', UVTile='UVTile')

        class MeshReloadingSettings:
            def __init__(self, import_cameras=True, preserve_strokes=True):
                self.import_cameras = import_cameras
                self.preserve_strokes = preserve_strokes
                self.auto_unwrap_settings = None

        project.MeshReloadingSettings = MeshReloadingSettings
        project.AutoUnwrapSettings = lambda: 'unwrap'
        project.Settings = lambda **options: options
        project.is_open = lambda: self.open_path is not None
        project.is_in_edition_state = lambda: True
        project.file_path = lambda: str(self.open_path) if self.open_path else None
        project.needs_saving = lambda: unsaved
        project.close = Mock(side_effect=lambda: setattr(self, 'open_path', None))
        project.open = Mock(side_effect=lambda path: setattr(self, 'open_path', pathlib.Path(path)))

        def reload_mesh(path, settings, callback):
            self.reloaded.append((path, settings))
            callback(project.ReloadMeshStatus.SUCCESS)

        def create(mesh_file_path, settings):
            self.created.append((mesh_file_path, settings))
            self.open_path = pathlib.Path('untitled')

        project.reload_mesh = reload_mesh
        project.create = create
        textureset.all_texture_sets = lambda: list(sets)
        self.project = project

    def modules(self):
        return {'substance_painter': self.package,
                'substance_painter.project': self.package.project,
                'substance_painter.textureset': self.package.textureset}


def execute(code, directory, timeout=30):
    namespace = {}
    exec(code, namespace, namespace)
    return namespace['result']


class SendTests(unittest.TestCase):
    def test_texture_set_check_does_not_call_compatibility_string_properties(self):
        class CallableName(str):
            def __call__(self):
                raise AssertionError('Deprecated string property was called')

        texture_set = types.SimpleNamespace(name=CallableName('Renamed body'),
                                            original_name=CallableName('body'))
        painter = FakePainter(sets=[texture_set])
        with patch.dict(sys.modules, painter.modules()), \
             patch.object(import_spp, 'remote', side_effect=execute):
            self.assertEqual(painter_send.missing_texture_sets(['body'], None), [])
            self.assertEqual(painter_send.missing_texture_sets([], None), ['Renamed body'])

    def run_send(self, painter, directory, **options):
        mesh = directory / 'Hero.obj'
        mesh.write_text('v 0 0 0\n')
        names = directory / 'names.json'
        names.write_text(json.dumps(options.pop('names', ['body', 'eyes'])))
        args = argparse.Namespace(mesh=str(mesh), names=str(names), painter='painter',
                                  materials=options.pop('materials', None),
                                  directory=str(directory), project=options.pop('project', None),
                                  udim=options.pop('udim', False), unwrap=options.pop('unwrap', False))
        with patch.dict(sys.modules, painter.modules()), \
             patch.object(import_spp, 'remote', side_effect=execute), \
             patch.object(import_spp, 'start_painter') as start, \
             patch.object(import_spp.time, 'sleep'):
            sys.modules.pop('_beaver_send', None)
            message = painter_send.send(args)
            start.assert_called_once()
        return message, mesh

    def test_reloads_the_open_project_keeping_strokes(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            project = directory / 'Hero.spp'
            project.touch()
            # The second set was renamed in Painter; its original name still matches.
            painter = FakePainter(project, [FakeTextureSet('body', 'body'),
                                            FakeTextureSet('Eye whites', 'eyes')], unsaved=True)
            message, mesh = self.run_send(painter, directory, project=str(project), unwrap=True)
            self.assertIn('Hero.spp', message)
            (path, settings), = painter.reloaded
            self.assertEqual(path, str(mesh.resolve()))
            self.assertFalse(settings.import_cameras)
            self.assertTrue(settings.preserve_strokes)
            self.assertEqual(settings.auto_unwrap_settings, 'unwrap')
            # Unsaved edits in the target project are kept, not closed.
            painter.project.close.assert_not_called()

    def test_refuses_to_drop_texture_sets(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            project = directory / 'Hero.spp'
            project.touch()
            painter = FakePainter(project, [FakeTextureSet('body', 'body'),
                                            FakeTextureSet('cape', 'cape')])
            with self.assertRaisesRegex(RuntimeError, 'would remove Texture Sets from Hero.spp: cape'):
                self.run_send(painter, directory, project=str(project))
            self.assertEqual(painter.reloaded, [])

    def test_opens_the_linked_project_when_another_saved_one_is_open(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            project, other = directory / 'Hero.spp', directory / 'Other.spp'
            project.touch()
            other.touch()
            painter = FakePainter(other, [FakeTextureSet('body', 'body')])
            self.run_send(painter, directory, project=str(project), names=['body'])
            painter.project.close.assert_called_once_with()
            painter.project.open.assert_called_once_with(str(project.resolve()))
            self.assertEqual(len(painter.reloaded), 1)

    def test_new_project_uses_uv_tiles_and_respects_unsaved_work(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            painter = FakePainter()
            message, mesh = self.run_send(painter, directory, udim=True)
            self.assertIn('new project', message)
            (path, settings), = painter.created
            self.assertEqual(path, str(mesh.resolve()))
            self.assertEqual(settings['project_workflow'], 'UVTile')
            self.assertEqual(settings['normal_map_format'], 'OpenGL')
            self.assertNotIn('auto_unwrap_settings', settings)

            current = directory / 'Busy.spp'
            current.touch()
            painter = FakePainter(current, unsaved=True)
            with self.assertRaisesRegex(RuntimeError, 'Busy.spp has unsaved changes'):
                self.run_send(painter, directory)
            self.assertEqual(painter.created, [])

    def test_failure_is_recorded_for_beaver(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            argv = ['painter_send', '--mesh', str(directory / 'x.obj'), '--names', str(directory / 'n.json'),
                    '--painter', 'painter', '--directory', str(directory)]
            with patch('sys.argv', argv), \
                 patch.object(painter_send, 'send', side_effect=RuntimeError('Traceback\nRuntimeError: Painter is busy')):
                with self.assertRaises(RuntimeError):
                    painter_send.main()
            failure = json.loads((directory / 'PainterFailure.json').read_text())
            self.assertEqual(failure['summary'], 'RuntimeError: Painter is busy')
            self.assertFalse((directory / 'PainterResult.json').exists())

    def test_materials_are_checked_before_mesh_changes_and_applied_afterwards(self):
        with tempfile.TemporaryDirectory() as temp:
            painter = FakePainter()
            with patch.object(painter_send, 'transfer_materials', side_effect=[True, {'materials': 2, 'warnings': []}]) as transfer:
                message, _ = self.run_send(painter, pathlib.Path(temp), materials='materials.json')
            self.assertIn('Transferred 2 OpenPBR materials', message)
            self.assertEqual(transfer.call_args_list[0].args[0], 'materials.json')
            self.assertEqual(transfer.call_args_list[1].kwargs, {'apply': True})
            with patch.object(painter_send, 'transfer_materials', side_effect=RuntimeError('OpenPBR unavailable')):
                other = FakePainter()
                with self.assertRaisesRegex(RuntimeError, 'OpenPBR unavailable'):
                    self.run_send(other, pathlib.Path(temp), materials='materials.json')
                self.assertEqual(other.created, [])

    def test_linked_return_never_replaces_painter_materials(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            project = directory / 'Hero.spp'
            project.touch()
            painter = FakePainter(project, [FakeTextureSet('body', 'body')])
            with patch.object(painter_send, 'transfer_materials') as transfer, \
                 patch.object(painter_send.painter_link, 'available', return_value=None):
                message, _ = self.run_send(painter, directory, project=str(project),
                                           names=['body'], materials='must-not-be-read.json')
            transfer.assert_not_called()
            self.assertIn('Preserved Painter layers', message)

    def test_linked_return_uses_plugin_without_remote_scripting(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            with patch.object(painter_send.painter_link, 'available', return_value={'version': 1}), \
                 patch.object(painter_send.painter_link, 'request', return_value={'message': 'kept native stack'}) as call, \
                 patch.object(import_spp, 'start_painter') as start:
                mesh = directory / 'mesh.obj'
                mesh.touch()
                names = directory / 'names.json'
                names.write_text('["body"]')
                context = directory / 'context.json'
                context.write_text('[{"version":1,"projectId":"hero"}]')
                args = argparse.Namespace(directory=str(directory), mesh=str(mesh), names=str(names),
                                          project='/old/Hero.spp', context=str(context), unwrap=False)
                self.assertEqual(painter_send.send(args), 'kept native stack')
                self.assertEqual(call.call_args.args[0], 'reload_mesh')
                self.assertEqual(call.call_args.args[1]['projectId'], 'hero')
                start.assert_not_called()


if __name__ == '__main__':
    unittest.main()
