"""Run only inside Blender, with automatic execution of file scripts disabled."""
import pathlib
import sys
import bpy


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


if __name__ == '__main__':
    export(pathlib.Path(sys.argv[sys.argv.index('--') + 1]))
