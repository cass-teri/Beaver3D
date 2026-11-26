"""Run only inside Blender, with automatic execution of file scripts disabled.

Arguments after `--`: the USD output path and, optionally, an FBX path for
animation. When the scene is animated, the FBX receives baked animation with
the same material names as the USD so Beaver can pair them. Changes made here
prepare the export only; the .blend file is never saved.
"""
import json
import pathlib
import re
import sys
import bpy

DEFAULT_MATERIAL = 'BeaverDefault'
SAFE = re.compile(r'[A-Za-z_][A-Za-z0-9_]*')


def export(output):
    # RNA filtering accommodates Blender's renamed/removed export options.
    supported = bpy.ops.wm.usd_export.get_rna_type().properties.keys()
    options = dict(
        filepath=str(output), check_existing=False, selected_objects_only=False,
        export_animation=False, export_uvmaps=True, rename_uvmaps=False,
        export_normals=True, export_materials=True, generate_preview_surface=True,
        export_textures=True, export_textures_mode='NEW', overwrite_textures=True,
        relative_paths=True, evaluation_mode='RENDER',
    )
    if 'export_textures' not in supported and 'export_textures_mode' not in supported:
        raise RuntimeError('Blender lacks USD texture export; install Blender 4.1 or newer')
    result = bpy.ops.wm.usd_export(**{k: v for k, v in options.items() if k in supported})
    if 'FINISHED' not in result or not output.is_file():
        raise RuntimeError('Blender did not produce a USD scene')


def has_animation(block):
    data = getattr(block, 'animation_data', None)
    return bool(data and (data.action or data.drivers or any(t.strips for t in data.nla_tracks)))


def animated(scene):
    """Whether any object, its data or its shape keys are animated."""
    if scene.frame_end <= scene.frame_start:
        return False
    for ob in scene.objects:
        keys = getattr(ob.data, 'shape_keys', None)
        if has_animation(ob) or has_animation(ob.data) or (keys and has_animation(keys)):
            return True
    return False


def safe_name(name, used):
    """A USD prim identifier that Blender's USD writer keeps unchanged."""
    safe = re.sub(r'[^A-Za-z0-9_]', '_', name) or 'Material'
    if safe[0].isdigit():
        safe = '_' + safe
    candidate, suffix = safe, 1
    while candidate in used:
        candidate, suffix = f'{safe}_{suffix}', suffix + 1
    used.add(candidate)
    return candidate


def match_materials(scene):
    """Give USD material prims and FBX materials identical, unique names, and
    give every face a material, so each mesh can be paired by material."""
    shaded = [ob for ob in scene.objects
              if ob.type in {'MESH', 'CURVE', 'SURFACE', 'FONT', 'META'} and ob.library is None]
    empty = [ob for ob in shaded if not ob.material_slots
             or any(slot.material is None for slot in ob.material_slots)]
    if empty:
        fallback = bpy.data.materials.get(DEFAULT_MATERIAL) or bpy.data.materials.new(DEFAULT_MATERIAL)
        for ob in empty:
            if not ob.material_slots and ob.data.library is None:
                ob.data.materials.append(fallback)
            for slot in ob.material_slots:
                if slot.material is None:
                    slot.material = fallback
    # Already-safe and linked names are kept (Beaver also matches sanitized
    # names). New names are valid identifiers, so they cannot collide with a
    # name still waiting to be renamed, and Blender never adds a ".001" suffix.
    used = {m.name for m in bpy.data.materials if m.library is not None or SAFE.fullmatch(m.name)}
    for material in sorted(bpy.data.materials, key=lambda m: m.name):
        if material.library is None and not SAFE.fullmatch(material.name):
            material.name = safe_name(material.name, used)


def render_evaluation(scene):
    """Blender's FBX writer evaluates viewport settings; the USD export uses
    render settings. Make the viewport match render for the FBX export."""
    for collection in bpy.data.collections:
        if collection.library is None:
            collection.hide_viewport = collection.hide_render
    for ob in scene.objects:
        if ob.library is None:
            ob.hide_viewport = ob.hide_render
            for modifier in ob.modifiers:
                modifier.show_viewport = modifier.show_render
                if modifier.type == 'SUBSURF':
                    modifier.levels = modifier.render_levels
                elif modifier.type == 'MULTIRES':
                    modifier.levels = modifier.render_levels


def export_animation(output, scene):
    supported = bpy.ops.export_scene.fbx.get_rna_type().properties.keys()
    options = dict(
        filepath=str(output), check_existing=False, use_selection=False, use_visible=False,
        use_active_collection=False, object_types={'ARMATURE', 'EMPTY', 'MESH', 'OTHER'},
        use_mesh_modifiers=True, mesh_smooth_type='OFF', use_subsurf=False, use_tspace=False,
        use_triangles=False, use_custom_props=False, add_leaf_bones=False,
        apply_unit_scale=True, apply_scale_options='FBX_SCALE_NONE', axis_forward='-Z', axis_up='Y',
        bake_space_transform=False, bake_anim=True, bake_anim_use_all_bones=True,
        bake_anim_use_nla_strips=False, bake_anim_use_all_actions=False,
        bake_anim_force_startend_keying=True, bake_anim_step=1.0, bake_anim_simplify_factor=1.0,
        path_mode='STRIP', embed_textures=False, batch_mode='OFF',
    )
    result = bpy.ops.export_scene.fbx(**{k: v for k, v in options.items() if k in supported})
    if 'FINISHED' not in result or not output.is_file():
        raise RuntimeError('Blender did not produce an FBX animation')
    output.with_suffix('.json').write_text(json.dumps({
        'scene': scene.name,
        'frame': scene.frame_current,
        'start': scene.frame_start,
        'end': scene.frame_end,
        'fps': scene.render.fps / scene.render.fps_base,
    }))


def main(args):
    scene = bpy.context.scene
    animation = pathlib.Path(args[1]) if len(args) > 1 and animated(scene) else None
    if animation:
        match_materials(scene)
    export(pathlib.Path(args[0]))
    if animation:
        render_evaluation(scene)
        export_animation(animation, scene)


if __name__ == '__main__':
    main(sys.argv[sys.argv.index('--') + 1:])
