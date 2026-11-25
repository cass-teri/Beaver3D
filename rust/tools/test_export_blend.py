"""Contract tests for Blender API version differences; no Blender required."""
import pathlib
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

sys.modules.setdefault('bpy', types.SimpleNamespace())
from export_blend import export


class ExportTests(unittest.TestCase):
    def run_export(self, texture_option, finished=True):
        with tempfile.TemporaryDirectory() as directory:
            output = pathlib.Path(directory) / 'scene.usdc'
            received = {}

            def call(**options):
                received.update(options)
                if finished:
                    output.touch()
                return {'FINISHED'} if finished else {'CANCELLED'}

            call.get_rna_type = lambda: types.SimpleNamespace(properties=dict.fromkeys([
                'filepath', 'export_materials', 'export_uvmaps', texture_option,
            ]))
            bpy = types.SimpleNamespace(ops=types.SimpleNamespace(wm=types.SimpleNamespace(usd_export=call)))
            with patch('export_blend.bpy', bpy):
                export(output)
            return received

    def test_legacy_texture_switch(self):
        self.assertTrue(self.run_export('export_textures')['export_textures'])

    def test_current_texture_mode(self):
        options = self.run_export('export_textures_mode')
        self.assertEqual(options['export_textures_mode'], 'NEW')
        self.assertTrue(options['export_materials'])
        self.assertTrue(options['export_uvmaps'])

    def test_cancelled_export_is_failure(self):
        with self.assertRaisesRegex(RuntimeError, 'did not produce'):
            self.run_export('export_textures', finished=False)

    def test_no_texture_export_is_failure(self):
        with self.assertRaisesRegex(RuntimeError, 'lacks USD texture export'):
            self.run_export('unsupported')


if __name__ == '__main__':
    unittest.main()
