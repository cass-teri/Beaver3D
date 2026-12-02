"""Material hand-off contract and rollback checks against the public Painter API."""
import copy
from contextlib import contextmanager
import enum
import json
import pathlib
import runpy
import sys
import tempfile
import types
import unittest
from unittest.mock import patch


NAMES = '''BaseWeight BaseColor BaseMetalness BaseDiffuseRoughness SpecularWeight
SpecularColor SpecularRoughness SpecularRoughnessAnisotropy TransmissionWeight
TransmissionColor SubsurfaceWeight SubsurfaceColor SubsurfaceRadiusScale CoatWeight
CoatColor CoatRoughness CoatRoughnessAnisotropy FuzzWeight FuzzColor FuzzRoughness
EmissionColor ThinFilmWeight Opacity Normal Tangent CoatNormal CoatTangent'''.split()
Channel = enum.Enum('ChannelType', NAMES + ['User'+str(i) for i in range(32)])


class CallableName(str):
    def __call__(self):
        raise AssertionError('Deprecated string property was called')


class Stack:
    def __init__(self):
        self.channels = {Channel.BaseColor: types.SimpleNamespace(label=lambda: '')}
        self.roots = []

    def all_channels(self):
        return self.channels

    def add_channel(self, channel, fmt, label=None):
        self.channels[channel] = types.SimpleNamespace(label=lambda: label)

    def remove_channel(self, channel):
        del self.channels[channel]


class Node:
    count = 0

    def __init__(self, stack, root=True):
        Node.count += 1
        self.id = Node.count
        self.name = 'Existing paint'
        self.stack = stack
        self.visible = True
        self.children = []
        self.sources = {}
        if root:
            stack.roots.append(self)

    def uid(self): return self.id
    def set_name(self, name): self.name = name
    def get_name(self): return self.name
    def is_visible(self): return self.visible
    def set_visible(self, value): self.visible = value
    def set_projection_mode(self, mode): self.projection = mode

    def set_source(self, channel, value):
        if self.name == 'FAIL':
            raise RuntimeError('Texture assignment failed')
        source = types.SimpleNamespace(value=value)
        source.set_color_space = lambda value: setattr(source, 'space', value)
        self.sources[channel] = source
        return source


class Painter:
    def __init__(self):
        self.stack = Stack()
        self.paint = Node(self.stack)
        self.other = Stack()
        self.sets = [types.SimpleNamespace(name=CallableName('Renamed body'), original_name='body',
                                          all_stacks=lambda: [self.stack]),
                     types.SimpleNamespace(name='Other', original_name='Other',
                                          all_stacks=lambda: [self.other])]
        self.snapshot = {'format': {'version': '1.0'},
                         'shaders': {'Main': {'shader': 'open-pbr', 'shaderInstance': 'Main',
                                              'parameters': {}}},
                         'texturesets': {'Renamed body': {'shader': 'Main'}, 'Other': {'shader': 'Main'}}}
        self.original = copy.deepcopy(self.snapshot)
        self.imported = []
        self.reject_bitmap_space = False
        self.batching = False
        self.batches = 0

    def modules(self):
        package = types.ModuleType('substance_painter')
        modules = {'substance_painter': package}
        for name in ('colormanagement', 'js', 'layerstack', 'resource', 'textureset'):
            module = types.ModuleType('substance_painter.'+name)
            setattr(package, name, module)
            modules[module.__name__] = module
        cm = package.colormanagement
        cm.GenericColorSpace = types.SimpleNamespace(Raw='raw', sRGB='srgb')
        cm.NormalColorSpace = types.SimpleNamespace(NormalXYZRight='opengl')
        cm.Color = lambda *values, color_space: (values, color_space)
        package.textureset.ChannelType = Channel
        package.textureset.ChannelFormat = types.SimpleNamespace(RGB32F='rgb32f', L32F='l32f')
        package.textureset.all_texture_sets = lambda: self.sets
        layer = package.layerstack

        @contextmanager
        def modification(name):
            self.batches += 1
            self.batching = True
            try:
                yield
            finally:
                self.batching = False

        def group(stack):
            assert self.batching, 'Layer creation must defer texture recomputation'
            return Node(stack)

        def delete(node):
            assert self.batching, 'Rollback must also defer texture recomputation'
            node.stack.roots.remove(node)

        layer.ScopedModification = modification
        layer.InsertPosition = types.SimpleNamespace(from_textureset_stack=lambda s: s,
                                                      inside_node=lambda n, _: n)
        layer.NodeStack = types.SimpleNamespace(Substack='substack')
        layer.ProjectionMode = types.SimpleNamespace(Fill='fill')
        layer.insert_group = group

        def fill(group):
            node = Node(group.stack, root=False)
            original = node.set_source

            def set_source(channel, value):
                source = original(channel, value)
                if self.reject_bitmap_space and isinstance(value, str):
                    def reject(space):
                        raise ValueError("Invalid colorspace 'standard sRGB'")
                    source.set_color_space = reject
                    source.list_available_color_spaces = lambda: ['raw']
                return source

            node.set_source = set_source
            group.children.append(node)
            return node

        layer.insert_fill = fill
        layer.get_root_layer_nodes = lambda stack: list(stack.roots)
        layer.delete_node = delete
        package.resource.Usage = types.SimpleNamespace(TEXTURE='texture')

        def imported(path, usage, **kw):
            self.imported.append((path, usage, kw))
            return types.SimpleNamespace(identifier=lambda: path)

        package.resource.import_project_resource = imported

        def evaluate(code):
            if code.startswith('JSON.stringify'):
                return json.dumps(self.snapshot)
            self.snapshot = json.loads(code[len('alg.shaders.shaderInstancesFromObject('):-1])

        package.js.evaluate = evaluate
        return modules


def entry(value, **kw):
    return {'value': value, 'vector': False, 'direction': False, **kw}


class MaterialTests(unittest.TestCase):
    def execute(self, painter, directory, materials):
        path = directory/'materials.json'
        path.write_text(json.dumps({'version': 1, 'materials': materials}))
        with patch.dict(sys.modules, painter.modules()):
            namespace = runpy.run_path(str(pathlib.Path(__file__).with_name('painter_materials.py')),
                                       init_globals={'_beaver_material_manifest': str(path),
                                                     '_beaver_apply_materials': True})
        return namespace['result']

    def test_matches_renamed_sets_and_keeps_independent_shader_values(self):
        painter = Painter()
        with tempfile.TemporaryDirectory() as temp:
            result = self.execute(painter, pathlib.Path(temp), [
                {'name': 'body', 'inputs': {'base_color': entry([.5,.25,0], vector=True, color=True),
                                           'specular_ior': entry([1.8]*3)}},
                {'name': 'Other', 'inputs': {'specular_ior': entry([1.2]*3)}}])
        self.assertEqual(result['materials'], 2)
        self.assertEqual(painter.batches, 1)
        self.assertFalse(painter.batching)
        shaders = painter.snapshot['shaders']
        self.assertEqual(shaders['Beaver3D OpenPBR: Renamed body']['parameters']['Specular']['specularIoR'], 1.8)
        self.assertEqual(shaders['Beaver3D OpenPBR: Other']['parameters']['Specular']['specularIoR'], 1.2)
        fill = painter.stack.roots[-1].children[0]
        colour, space = fill.sources[Channel.BaseColor].value
        self.assertAlmostEqual(colour[0], .735356983, places=6)
        self.assertEqual(space, 'srgb')
        self.assertTrue(painter.paint.visible)

    def test_imports_udim_maps_and_retains_shader_only_maps_as_data(self):
        painter = Painter()
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            texture = directory/'normal.1001.exr'
            texture.touch()
            result = self.execute(painter, directory, [{'name': 'body', 'inputs': {
                'geometry_normal': entry([1]*3, vector=True, direction=True, textures=[str(texture)]),
                'coat_ior': entry([1.7]*3, textures=[str(texture)])}}])
        fills = painter.stack.roots[-1].children
        self.assertEqual(fills[0].sources[Channel.Normal].space, 'opengl')
        self.assertEqual(fills[0].projection, 'fill')
        self.assertEqual(painter.stack.channels[Channel.User0].label(), 'OpenPBR coat_ior')
        self.assertIn('shader uses its constant value', result['warnings'][0])
        self.assertEqual(len(painter.imported), 2)

    def test_repeated_send_hides_prior_beaver_group_and_preserves_paint(self):
        painter = Painter()
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            materials = [{'name': 'body', 'inputs': {'base_color': entry([.2]*3, vector=True)}}]
            self.execute(painter, directory, materials)
            first = painter.stack.roots[-1]
            self.execute(painter, directory, materials)
        self.assertFalse(first.visible)
        self.assertTrue(painter.stack.roots[-1].visible)
        self.assertTrue(painter.paint.visible)
        self.assertEqual(painter.snapshot['texturesets']['Other'], painter.original['texturesets']['Other'])

    def test_failure_restores_layers_channels_and_shader_assignments(self):
        painter = Painter()
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaisesRegex(RuntimeError, 'assignment failed'):
                self.execute(painter, pathlib.Path(temp), [{'name': 'body', 'inputs': {'FAIL': entry([1]*3)}}])
        self.assertEqual(painter.stack.roots, [painter.paint])
        self.assertEqual(list(painter.stack.channels), [Channel.BaseColor])
        self.assertEqual(painter.snapshot, painter.original)
        self.assertEqual(painter.batches, 1)
        self.assertFalse(painter.batching)

    def test_missing_set_fails_before_changes(self):
        painter = Painter()
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaisesRegex(RuntimeError, 'No Painter Texture Set matches'):
                self.execute(painter, pathlib.Path(temp), [{'name': 'missing', 'inputs': {}}])
        self.assertEqual(painter.snapshot, painter.original)
        self.assertEqual(painter.stack.roots, [painter.paint])

    def test_bitmap_color_space_error_identifies_input_and_restores_project(self):
        painter = Painter()
        painter.reject_bitmap_space = True
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp)
            texture = directory/'color.exr'
            texture.touch()
            with self.assertRaises(RuntimeError) as raised:
                self.execute(painter, directory, [{'name': 'body', 'inputs': {
                    'emission_color': entry([1]*3, vector=True, color=True,
                                            textures=[str(texture)])}}])
        message = str(raised.exception)
        self.assertIn('body/emission_color', message)
        self.assertIn(str(texture), message)
        self.assertIn('Available bitmap color spaces: raw', message)
        self.assertIn("Invalid colorspace 'standard sRGB'", message)
        self.assertEqual(painter.stack.roots, [painter.paint])
        self.assertEqual(list(painter.stack.channels), [Channel.BaseColor])
        self.assertEqual(painter.snapshot, painter.original)


if __name__ == '__main__':
    unittest.main()
