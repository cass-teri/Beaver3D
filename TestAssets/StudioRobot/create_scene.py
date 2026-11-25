"""Run with Blender --background --factory-startup --python create_scene.py."""
import bpy
import math
import json
import numpy as np
from pathlib import Path
from mathutils import Vector

ROOT = Path(__file__).resolve().parent
TEXTURES = ROOT / 'textures'
TEXTURES.mkdir(exist_ok=True)
bpy.ops.object.select_all(action='SELECT')
bpy.ops.object.delete(use_global=False)

def material(name, color, metallic=0, roughness=.4, emission=0):
    mat = bpy.data.materials.new(name)
    mat.use_nodes = True
    shader = mat.node_tree.nodes.get('Principled BSDF')
    shader.inputs['Base Color'].default_value = (*color, 1)
    shader.inputs['Metallic'].default_value = metallic
    shader.inputs['Roughness'].default_value = roughness
    shader.inputs['Emission Color'].default_value = (*color, 1)
    shader.inputs['Emission Strength'].default_value = emission
    mat.diffuse_color = (*color, 1)
    return mat

orange = material('01 | Safety orange paint', (.92, .19, .025), .25, .3)
metal = material('02 | Satin titanium', (.48, .56, .63), 1, .24)
rubber = material('03 | Dark rubber', (.018, .025, .035), 0, .78)
ceramic = material('04 | Ivory ceramic', (.79, .83, .8), 0, .2)
glow = material('05 | Cyan emission', (.015, .65, .9), .15, .25, 2)
card = material('06 | UV checker and opacity', (.8, .8, .8), 0, .45)

# Image textures, rather than procedural Blender shaders, exercise USD Preview Surface.
size = 4096
grid = np.indices((size, size), dtype=np.int32)
checker = ((grid[0] // 256 + grid[1] // 256) % 2).astype(np.float32)
rgba = np.ones((size, size, 4), dtype=np.float32)
for channel, values in enumerate([(.035, .82), (.12, .86), (.18, .82)]):
    rgba[:, :, channel] = values[0] + checker * (values[1] - values[0])
holes = ((grid[0] % 512 - 256)**2 + (grid[1] % 512 - 256)**2) < 115**2
rgba[:, :, 3] = np.where(holes, 0, 1)
image = bpy.data.images.new('UV checker 4K RGBA', size, size, alpha=True)
image.pixels.foreach_set(rgba.ravel())
image.filepath_raw = str(TEXTURES / 'checker_opacity_4k.png')
image.file_format = 'PNG'
image.save()
image.pack()
shader = card.node_tree.nodes.get('Principled BSDF')
texture = card.node_tree.nodes.new('ShaderNodeTexImage')
texture.image = image
card.node_tree.links.new(texture.outputs['Color'], shader.inputs['Base Color'])
card.node_tree.links.new(texture.outputs['Alpha'], shader.inputs['Alpha'])
card.surface_render_method = 'DITHERED'
del grid, checker, rgba, holes

assets = []
def finish(obj, name, mat, bevel=0):
    obj.name = name
    obj.data.materials.append(mat)
    if bevel:
        mod = obj.modifiers.new('Manufactured edge bevel', 'BEVEL')
        mod.width = bevel
        mod.segments = 4
        obj.modifiers.new('Weighted corner normals', 'WEIGHTED_NORMAL')
    for face in obj.data.polygons:
        face.use_smooth = obj.type == 'MESH' and not bevel
    assets.append(obj)
    return obj

def box(name, loc, scale, mat, bevel=.07):
    bpy.ops.mesh.primitive_cube_add(size=1, location=loc)
    obj = bpy.context.object
    obj.scale = scale
    bpy.ops.object.transform_apply(location=False, rotation=False, scale=True)
    return finish(obj, name, mat, bevel)

def sphere(name, loc, scale, mat):
    bpy.ops.mesh.primitive_uv_sphere_add(segments=64, ring_count=32, location=loc)
    obj = bpy.context.object
    obj.scale = scale
    return finish(obj, name, mat)

def cylinder(name, loc, radius, depth, mat, front=False):
    bpy.ops.mesh.primitive_cylinder_add(vertices=96, radius=radius, depth=depth, location=loc)
    obj = bpy.context.object
    if front: obj.rotation_euler.x = math.pi / 2
    return finish(obj, name, mat, .018)

def torus(name, loc, radius, thickness, mat, front=False):
    bpy.ops.mesh.primitive_torus_add(major_segments=96, minor_segments=24, location=loc, major_radius=radius, minor_radius=thickness)
    obj = bpy.context.object
    if front: obj.rotation_euler.x = math.pi / 2
    return finish(obj, name, mat)

# A static game prop with recesses, thin parts, smooth curves, and hard edges.
box('Chassis / orange shell', (0, 0, 1.55), (1.6, .95, 1.65), orange, .16)
box('Top cap / ceramic', (0, 0, 2.4), (1.4, .88, .18), ceramic)
box('Front inset / rubber', (0, -.495, 1.6), (1.32, .10, 1.23), rubber)
cylinder('Lens housing / titanium', (0, -.61, 1.86), .48, .2, metal, True)
cylinder('Lens / ceramic', (0, -.73, 1.86), .36, .08, ceramic, True)
torus('Lens / emissive ring', (0, -.79, 1.86), .285, .035, glow, True)
cylinder('Lens / black pupil', (0, -.80, 1.86), .205, .06, rubber, True)
sphere('Lens / highlight bead', (-.07, -.84, 1.94), (.045, .025, .045), glow)

for side in [-1, 1]:
    sphere('Shoulder joint', (side*.94, 0, 1.95), (.23, .23, .23), metal)
    box('Arm / orange armor', (side*1.13, 0, 1.53), (.35, .5, .75), orange)
    sphere('Hand / rubber grip', (side*1.13, -.025, 1.08), (.24, .29, .22), rubber)
    cylinder('Hip joint', (side*.48, 0, .71), .19, .33, metal)
    box('Foot / rubber boot', (side*.48, -.09, .30), (.62, .91, .36), rubber)
    box('Foot / metal toe', (side*.48, -.44, .35), (.56, .18, .18), metal, .035)
    for z in [1.15, 2.10]:
        cylinder('Front fastener', (side*.56, -.56, z), .043, .03, metal, True)

for index in range(5):
    box('Front ventilation slot', ((index-2)*.18, -.565, 1.27), (.085, .03, .20), metal, .02)
cylinder('Antenna stem', (.48, .1, 2.65), .035, .4, metal)
sphere('Antenna emissive tip', (.48, .1, 2.89), (.09, .09, .09), glow)

# Low platform remains part of the asset; a studio catcher is supplied by Beaver3D.
cylinder('Display plinth', (0, 0, .06), 1.48, .12, rubber)
torus('Plinth accent rim', (0, 0, .095), 1.43, .025, metal)

# Side sample card: image-based base color + opacity and visible UV orientation.
box('Opacity card frame', (1.95, .08, .80), (.88, .08, 1.32), metal, .035)
bpy.ops.mesh.primitive_plane_add(size=1, location=(1.95, -.01, .80), rotation=(math.pi/2, 0, 0))
obj = bpy.context.object
obj.scale = (.78, 1.22, 1)
finish(obj, '4K texture / perforated checker card', card)
# Frame center must be open for alpha to be visible.
frame = bpy.data.objects['Opacity card frame']
assets.remove(frame)
bpy.data.objects.remove(frame, do_unlink=True)
for x in [1.52, 2.38]: box('Card frame upright', (x, .04, .8), (.04, .07, 1.32), metal, .012)
for z in [.14, 1.46]: box('Card frame rail', (1.95, .04, z), (.9, .07, .04), metal, .012)

scene = bpy.context.scene
scene.unit_settings.system = 'METRIC'
scene.world.use_nodes = True
scene.world.node_tree.nodes['Background'].inputs[0].default_value = (.15, .18, .23, 1)
scene.world.node_tree.nodes['Background'].inputs[1].default_value = .45

def aim(obj, target): obj.rotation_euler = (Vector(target) - obj.location).to_track_quat('-Z', 'Y').to_euler()
def area(name, loc, energy, size, color):
    bpy.ops.object.light_add(type='AREA', location=loc)
    light = bpy.context.object
    light.name = name
    light.data.energy, light.data.shape, light.data.size, light.data.color = energy, 'DISK', size, color
    aim(light, (.3, 0, 1.3))
area('Reference key', (1, -4, 6), 650, 4, (1, .86, .71))
area('Reference fill', (-4, -1, 3), 450, 3, (.62, .8, 1))
area('Reference rim', (2, 3, 4), 900, 3, (.65, .9, 1))
bpy.ops.object.camera_add(location=(5.8, -9, 5.1))
scene.camera = bpy.context.object
scene.camera.data.type = 'ORTHO'
scene.camera.data.ortho_scale = 5.3
aim(scene.camera, (.45, 0, 1.4))
scene.render.engine = 'CYCLES'
scene.cycles.samples = 48
scene.cycles.use_denoising = True
scene.render.resolution_x = 1200
scene.render.resolution_y = 1200
scene.render.resolution_percentage = 100
scene.render.image_settings.file_format = 'PNG'
scene.render.image_settings.color_mode = 'RGBA'
scene.render.film_transparent = True
scene.view_settings.view_transform = 'AgX'

bpy.ops.object.select_all(action='DESELECT')
for obj in assets: obj.select_set(True)
kwargs = dict(filepath=str(ROOT/'StudioRobot.usdc'), selected_objects_only=True,
              export_materials=True, generate_preview_surface=True, export_normals=True,
              export_lights=False, export_cameras=False, convert_orientation=True,
              export_global_forward_selection='NEGATIVE_Z', export_global_up_selection='Y')
props = bpy.ops.wm.usd_export.get_rna_type().properties
if 'export_textures' in props: kwargs['export_textures'] = True
if 'export_textures_mode' in props: kwargs['export_textures_mode'] = 'NEW'
bpy.ops.wm.usd_export(**kwargs)
# Blender's // prefix resolves paths beside the saved .blend file.
image.filepath = '//textures/checker_opacity_4k.png'
scene.render.use_stamp_filename = False
for screen in bpy.data.screens:
    for area in screen.areas:
        for space in area.spaces:
            if space.type == 'FILE_BROWSER' and space.params is not None:
                space.params.directory = b'//'
bpy.ops.wm.save_as_mainfile(filepath=str(ROOT/'StudioRobot.blend'), relative_remap=False)
depsgraph = bpy.context.evaluated_depsgraph_get()
faces = 0
for obj in assets:
    evaluated = obj.evaluated_get(depsgraph)
    mesh = evaluated.to_mesh()
    faces += len(mesh.polygons)
    evaluated.to_mesh_clear()
(ROOT/'manifest.json').write_text(json.dumps(dict(objects=len(assets), evaluated_polygons=faces, materials=6, texture_resolution=4096, blender=bpy.app.version_string), indent=2))
scene.render.filepath = str(ROOT/'Blender-reference-transparent.png')
bpy.ops.render.render(write_still=True)
scene.render.film_transparent = False
scene.render.filepath = str(ROOT/'Blender-reference-solid.png')
bpy.ops.render.render(write_still=True)
print('BEAVER_TEST_SCENE_COMPLETE', faces)
