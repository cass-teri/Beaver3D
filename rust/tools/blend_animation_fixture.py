"""Build .blend fixtures for Beaver's Blender animation import test.

Run inside Blender: blender --background --factory-startup --python
blend_animation_fixture.py -- OUTPUT_FOLDER. Writes Animated.blend (object
transforms, armature skinning, shape keys, a constraint-only follower, render-level
subdivision, a render-hidden helper, a mesh without material and a material
name that collides once sanitized) and Static.blend (no animation).
"""
import math
import pathlib
import sys
import bpy


def reset():
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.context.preferences.edit.keyframe_new_interpolation_type = 'LINEAR'
    scene = bpy.context.scene
    scene.render.fps, scene.render.fps_base = 24, 1.0
    scene.frame_start, scene.frame_end = 1, 48
    return scene


def material(name, color):
    m = bpy.data.materials.new(name)
    m.diffuse_color = (*color, 1)
    return m


def column(name, half_width, height, mat=None, rings=1):
    """A box from z=0 to z=height, built from stacked rings so skinning bends it."""
    w = half_width
    verts = [(x, y, height * i / rings) for i in range(rings + 1)
             for x, y in ((-w, -w), (w, -w), (w, w), (-w, w))]
    faces = [(4 * i + k, 4 * i + (k + 1) % 4, 4 * i + 4 + (k + 1) % 4, 4 * i + 4 + k)
             for i in range(rings) for k in range(4)]
    faces += [(3, 2, 1, 0), tuple(4 * rings + k for k in range(4))]
    mesh = bpy.data.meshes.new(name)
    mesh.from_pydata(verts, [], faces)
    mesh.update()
    ob = bpy.data.objects.new(name, mesh)
    bpy.context.scene.collection.objects.link(ob)
    if mat:
        mesh.materials.append(mat)
    return ob


def animated(folder):
    scene = reset()
    red = material('Paint.Red', (0.8, 0.1, 0.1))
    blue = material('Paint_Red', (0.1, 0.1, 0.8))  # "Paint.Red" sanitizes to this name
    skin = material('Skin', (0.8, 0.6, 0.5))
    clay = material('Clay', (0.5, 0.5, 0.5))

    mover = column('Mover', 0.5, 1.0, red)
    for frame, x, angle in ((1, 0.0, 0.0), (48, 3.0, math.pi / 2)):
        mover.location.x, mover.rotation_euler.z = x, angle
        mover.keyframe_insert('location', index=0, frame=frame)
        mover.keyframe_insert('rotation_euler', index=2, frame=frame)

    follower = column('Follower', 0.2, 0.4, red)
    follower.location.z = 2.0
    constraint = follower.constraints.new('COPY_LOCATION')
    constraint.target, constraint.use_offset = mover, True

    still = column('Still', 0.25, 0.5, blue)
    still.location.x = -2.0

    rig = bpy.data.objects.new('Rig', bpy.data.armatures.new('Rig'))
    scene.collection.objects.link(rig)
    rig.location.y = 3.0
    bpy.context.view_layer.objects.active = rig
    bpy.ops.object.mode_set(mode='EDIT')
    bone = rig.data.edit_bones.new('Bend')
    bone.head, bone.tail = (0, 0, 0), (0, 0, 1)
    bpy.ops.object.mode_set(mode='OBJECT')
    limb = column('Limb', 0.1, 1.0, skin, rings=4)
    limb.parent = rig
    limb.vertex_groups.new(name='Bend').add(list(range(len(limb.data.vertices))), 1.0, 'REPLACE')
    limb.modifiers.new('Armature', 'ARMATURE').object = rig
    pose = rig.pose.bones['Bend']
    pose.rotation_mode = 'XYZ'
    for frame, angle in ((1, 0.0), (48, math.pi / 2)):
        pose.rotation_euler.x = angle
        pose.keyframe_insert('rotation_euler', index=0, frame=frame)

    mesh = bpy.data.meshes.new('Flag')
    mesh.from_pydata([(-0.5, 0, 0), (0.5, 0, 0), (0.5, 0, 1), (-0.5, 0, 1)], [], [(0, 1, 2, 3)])
    flag = bpy.data.objects.new('Flag', mesh)  # no material
    scene.collection.objects.link(flag)
    flag.location.y = -3.0
    flag.shape_key_add(name='Basis')
    wave = flag.shape_key_add(name='Wave')
    for i in (2, 3):
        wave.data[i].co.y += 1.0
    for frame, value in ((1, 0.0), (48, 1.0)):
        wave.value = value
        wave.keyframe_insert('value', frame=frame)

    smooth = column('Smooth', 0.4, 0.8, clay)
    smooth.location = (-2.0, -2.0, 0.0)
    subdivision = smooth.modifiers.new('Subdivision', 'SUBSURF')
    subdivision.levels, subdivision.render_levels = 0, 2

    helper = column('Helper', 0.3, 0.6, clay)
    helper.location = (4.0, 4.0, 4.0)
    helper.hide_render = True

    camera = bpy.data.objects.new('Camera', bpy.data.cameras.new('Camera'))
    scene.collection.objects.link(camera)
    camera.location = (8.0, -8.0, 6.0)
    scene.camera = camera
    scene.frame_set(12)
    bpy.ops.wm.save_as_mainfile(filepath=str(folder / 'Animated.blend'))


def static(folder):
    reset()
    column('Lonely', 0.5, 1.0, material('Plain', (0.3, 0.6, 0.3)))
    bpy.ops.wm.save_as_mainfile(filepath=str(folder / 'Static.blend'))


if __name__ == '__main__':
    output = pathlib.Path(sys.argv[sys.argv.index('--') + 1])
    animated(output)
    static(output)
