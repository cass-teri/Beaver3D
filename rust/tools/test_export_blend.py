"""Contract tests for Blender API version differences; no Blender required."""
import pathlib
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

sys.modules.setdefault('bpy', types.SimpleNamespace())
import export_blend
from export_blend import export, safe_name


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


class Material(types.SimpleNamespace):
    pass


class Materials(list):
    def get(self, name):
        return next((m for m in self if m.name == name), None)

    def new(self, name):
        material = Material(name=name, library=None)
        self.append(material)
        return material


class AnimationTests(unittest.TestCase):
    def test_safe_names_are_unique_identifiers(self):
        used = {'Paint_Red'}
        self.assertEqual(safe_name('Paint.Red', used), 'Paint_Red_1')
        self.assertEqual(safe_name('2nd coat', used), '_2nd_coat')
        self.assertEqual(safe_name('', used), 'Material')
        self.assertIn('Paint_Red_1', used)

    def test_materials_get_matching_names_and_every_face_a_material(self):
        materials = Materials([
            Material(name='Paint.Red', library=None),
            Material(name='Paint_Red', library=None),
            Material(name='Linked.Mat', library='lib.blend'),
        ])
        bare = types.SimpleNamespace(materials=[], library=None)
        bare_object = types.SimpleNamespace(type='MESH', library=None, data=bare, material_slots=[])
        gap = types.SimpleNamespace(material=None)
        gapped = types.SimpleNamespace(type='MESH', library=None, data=None, material_slots=[gap])
        scene = types.SimpleNamespace(objects=[bare_object, gapped])
        with patch('export_blend.bpy', types.SimpleNamespace(data=types.SimpleNamespace(materials=materials))):
            export_blend.match_materials(scene)
        names = sorted(m.name for m in materials)
        self.assertEqual(names, ['BeaverDefault', 'Linked.Mat', 'Paint_Red', 'Paint_Red_1'])
        self.assertEqual(bare.materials[0].name, 'BeaverDefault')
        self.assertIs(gap.material, bare.materials[0])

    def test_static_scenes_export_only_usd(self):
        scene = types.SimpleNamespace(frame_start=1, frame_end=48, objects=[
            types.SimpleNamespace(animation_data=None, data=types.SimpleNamespace(shape_keys=None, animation_data=None))
        ])
        bpy = types.SimpleNamespace(context=types.SimpleNamespace(scene=scene))
        with patch('export_blend.bpy', bpy), patch('export_blend.export') as usd, \
                patch('export_blend.export_animation') as fbx, patch('export_blend.match_materials') as match:
            export_blend.main(['scene.usdc', 'scene.fbx'])
        usd.assert_called_once()
        fbx.assert_not_called()
        match.assert_not_called()

    def test_animated_scenes_also_export_fbx(self):
        action = types.SimpleNamespace(action=object(), drivers=[], nla_tracks=[])
        scene = types.SimpleNamespace(frame_start=1, frame_end=48, objects=[
            types.SimpleNamespace(animation_data=action, data=None)
        ])
        bpy = types.SimpleNamespace(context=types.SimpleNamespace(scene=scene))
        with patch('export_blend.bpy', bpy), patch('export_blend.export') as usd, \
                patch('export_blend.export_animation') as fbx, patch('export_blend.match_materials') as match, \
                patch('export_blend.render_evaluation') as render:
            export_blend.main(['scene.usdc', 'scene.fbx'])
        match.assert_called_once_with(scene)
        usd.assert_called_once()
        render.assert_called_once_with(scene)
        self.assertEqual(str(fbx.call_args.args[0]), 'scene.fbx')


if __name__ == '__main__':
    unittest.main()
