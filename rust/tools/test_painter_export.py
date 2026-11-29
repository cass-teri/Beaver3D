"""Exercise the actual remote script with no shelf preset API installed."""
import json
import pathlib
import sys
import tempfile
import types
import unittest
from unittest.mock import patch


class ExportTests(unittest.TestCase):
    def test_callable_string_name_is_read_without_deprecation(self):
        class CallableName(str):
            def __call__(self):
                raise AssertionError('Deprecated string property was called')

        self.check_export(['BaseColor', 'Roughness', 'Metallic', 'Emissive', 'Opacity'],
                          name=CallableName('Renamed'))

    def test_openpbr_channel_names(self):
        self.check_export(['BaseColor', 'SpecularRoughness', 'BaseMetalness', 'EmissionColor', 'Opacity'])

    def test_legacy_channel_names(self):
        self.check_export(['BaseColor', 'Roughness', 'Metallic', 'Emissive', 'Opacity'])

    def check_export(self, channel_names, name=lambda: 'Renamed'):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            configs = []
            def export_textures(config):
                configs.append(config)
                for output in config['exportPresets'][0]['maps']:
                    self.assertEqual(output['parameters']['dithering'], False)
                for output in config['exportPresets'][0]['maps']:
                    (directory / (output['fileName'].replace('(.$udim)', '') + '.png')).touch()
                return types.SimpleNamespace(status='success')
            export_api = types.ModuleType('substance_painter.export')
            export_api.export_project_textures = export_textures
            export_api.export_mesh = lambda *_: types.SimpleNamespace(status='success')
            export_api.ExportStatus = types.SimpleNamespace(Success='success')
            export_api.MeshExportOption = types.SimpleNamespace(TriangulatedMesh='mesh')
            texture_api = types.ModuleType('substance_painter.textureset')
            available = [types.SimpleNamespace(name=n) for n in channel_names]
            # Match the API's enum-keyed channel dictionary.
            stack = types.SimpleNamespace(all_channels=lambda: available)
            texture_api.all_texture_sets = lambda: [types.SimpleNamespace(name=name, original_name='Original', get_stack=lambda: stack)]
            package = types.ModuleType('substance_painter')
            package.export = export_api
            package.textureset = texture_api
            with patch.dict(sys.modules, {'substance_painter': package, 'substance_painter.export': export_api, 'substance_painter.textureset': texture_api}):
                scope = {'_beaver_directory': str(directory)}
                exec(pathlib.Path(__file__).with_name('painter_export.py').read_text(), scope, scope)
            manifest = json.loads((directory / 'Painter.json').read_text())
            self.assertEqual(set(manifest['Original']), {'diffuseColor', 'roughness', 'metallic', 'normal', 'emissiveColor', 'opacity'})
            self.assertEqual(configs[0]['exportList'], [{'rootPath': 'Renamed'}])
            normal = next(m for m in configs[0]['exportPresets'][0]['maps'] if 'normal' in m['fileName'])
            self.assertTrue(all(c['srcMapName'] == 'Normal_OpenGL' for c in normal['channels']))


if __name__ == '__main__':
    unittest.main()
