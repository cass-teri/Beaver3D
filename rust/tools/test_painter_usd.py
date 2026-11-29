import json
import pathlib
import tempfile
import unittest
from PIL import Image
from painter_usd import convert, read_obj
from import_usd import Importer


class PainterTests(unittest.TestCase):
    def fixture(self, directory):
        (directory / 'Painter.obj').write_text('v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nvn 0 0 1\nusemtl Painted body\nf -3/1/1 -2/2/1 -1/3/1\n')
        Image.new('RGB', (4, 4), (180, 80, 30)).save(directory / 'color.png')
        (directory / 'Painter.json').write_text(json.dumps({'Painted body': {'diffuseColor': 'color.png'}}))

    def test_texture_binding_survives_packaging(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            self.fixture(directory)
            output = directory / 'scene.usdc'
            convert(directory, output)
            snapshot = directory / 'snapshot'
            Importer(output, snapshot, {}).run()
            header = json.loads((snapshot / 'Import.json').read_text())
            self.assertEqual(header['triangleCount'], 1)
            self.assertTrue(any(m['inputs'].get('base_color', {}).get('texture', {}).get('data') for m in header['materials']))
            self.assertTrue((snapshot / 'Source.usdz').is_file())

    def test_materials_keep_their_texture_set_and_project_through_reload(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            self.fixture(directory)
            output = directory / 'scene.usdc'
            source = directory / 'Hero.spp'
            convert(directory, output, source)
            snapshot = directory / 'snapshot'
            Importer(output, snapshot, {}).run()
            # Reevaluating a saved project imports its packaged USD snapshot.
            reloaded = directory / 'reloaded'
            Importer(snapshot / 'Source.usdz', reloaded, {}).run()
            for folder in (snapshot, reloaded):
                header = json.loads((folder / 'Import.json').read_text())
                material = next(m for m in header['materials'] if 'beaverPainterTextureSet' in m)
                self.assertEqual(material['name'], 'Painted body')
                self.assertEqual(material['beaverPainterTextureSet'], 'Painted body')
                self.assertEqual(material['beaverPainterSource'], str(source))

    def test_missing_material_fails_clearly(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            self.fixture(directory)
            (directory / 'Painter.json').write_text('{}')
            with self.assertRaisesRegex(ValueError, 'No Painter Texture Set'):
                convert(directory, directory / 'bad.usdc')

    def test_authoring_context_survives_packaging_and_reevaluation(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            self.fixture(directory)
            context = {'version': 1, 'projectId': 'hero', 'nativeDataRequired': True,
                       'shaders': {'original': {'ior': 1.6}},
                       'textureSets': [{'name': 'Renamed body', 'originalName': 'Painted body',
                                        'stacks': [{'layers': [{'name': 'Dirt mask', 'seed': 42}]}]}]}
            (directory / 'PainterContext.json').write_text(json.dumps(context))
            output = directory / 'scene.usdc'
            convert(directory, output, directory / 'Hero.spp')
            snapshot = directory / 'snapshot'
            Importer(output, snapshot, {}).run()
            reloaded = directory / 'reloaded'
            Importer(snapshot / 'Source.usdz', reloaded, {}).run()
            for folder in (snapshot, reloaded):
                header = json.loads((folder / 'Import.json').read_text())
                material = next(m for m in header['materials'] if 'beaverPainterContext' in m)
                self.assertEqual(material['beaverPainterContext'], context)

    def test_missing_uv_fails_clearly(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            self.fixture(directory)
            obj = directory / 'Painter.obj'
            obj.write_text(obj.read_text().replace('-3/1/1 -2/2/1 -1/3/1', '-3//1 -2//1 -1//1'))
            with self.assertRaisesRegex(ValueError, 'missing UVs'):
                convert(directory, directory / 'bad.usdc')

    def test_obj_rejects_invalid_indices(self):
        with tempfile.TemporaryDirectory() as temp:
            obj = pathlib.Path(temp) / 'bad.obj'
            obj.write_text('v 0 0 0\nf 1 2 3\n')
            with self.assertRaisesRegex(ValueError, 'outside mesh array'):
                read_obj(obj)


if __name__ == '__main__':
    unittest.main()
