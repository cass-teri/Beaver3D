"""Send a Beaver3D mesh to Substance 3D Painter. Runs under Beaver's Python, not Painter's.

With --project, the mesh replaces the mesh of that saved Painter project, as
Edit > Project Configuration does: layers and strokes are kept and Texture
Sets are matched to the OBJ's material names. Without it, Painter creates a
new project from the mesh. Beaver never saves Painter projects.
"""
import argparse
import json
import pathlib
import time
import traceback

import import_spp
import painter_link


def wait_until_ready(directory, seconds=300):
    deadline = time.monotonic() + seconds
    while not import_spp.remote('import substance_painter.project as project\n'
                     'result = project.is_open() and project.is_in_edition_state()', directory):
        if time.monotonic() > deadline:
            raise RuntimeError('Timed out waiting for Painter to finish loading. Check Painter for dialogs.')
        time.sleep(.5)


def missing_texture_sets(names, directory):
    """Texture Sets of the open project that no material of the mesh would keep."""
    return import_spp.remote(f"""
import substance_painter.textureset as textureset
incoming = set({list(names)!r})
result = []
for texture_set in textureset.all_texture_sets():
    # name became a property in newer Painter releases.
    name = texture_set.name
    name = name() if not isinstance(name, str) and callable(name) else name
    original = getattr(texture_set, 'original_name', None)
    original = original() if not isinstance(original, str) and callable(original) else original
    if str(name) not in incoming and str(original or name) not in incoming:
        result.append(str(name))
""", directory)


def reload_mesh(mesh, unwrap, directory):
    import_spp.remote(f"""
import sys, types
import substance_painter.project as project
# Each request runs in a fresh namespace; the callback reports through a module.
state = sys.modules.setdefault('_beaver_send', types.ModuleType('_beaver_send'))
state.status = None
def finished(status, state=state, project=project):
    state.status = 'success' if status == project.ReloadMeshStatus.SUCCESS else 'error'
settings = project.MeshReloadingSettings(import_cameras=False, preserve_strokes=True)
if {unwrap!r} and hasattr(project, 'AutoUnwrapSettings'):
    settings.auto_unwrap_settings = project.AutoUnwrapSettings()
project.reload_mesh({str(mesh)!r}, settings, finished)
result = True
""", directory, timeout=120)
    deadline = time.monotonic() + 600
    while True:
        status = import_spp.remote("import sys\nresult = getattr(sys.modules.get('_beaver_send'), 'status', None)", directory)
        if status == 'success':
            break
        if status == 'error':
            raise RuntimeError('Painter could not load the new mesh; its log has the reason. Check the project in Painter before saving it.')
        if time.monotonic() > deadline:
            raise RuntimeError('Timed out waiting for Painter to reload the mesh. Check Painter for dialogs.')
        time.sleep(.25)
    wait_until_ready(directory)


def close_open_project(directory):
    """Close Painter's open project if it is saved, so a new one can be created."""
    state = import_spp.remote("""
import pathlib
import substance_painter.project as project
result = 'closed'
if project.is_open():
    current = project.file_path()
    label = pathlib.Path(current).name if current else 'the untitled project'
    if not project.is_in_edition_state():
        raise RuntimeError(f"Painter is busy with {label}. Wait for it to finish, then send again.")
    # close() discards unsaved changes; check and close in one request.
    needs_saving = getattr(project, 'needs_saving', None)
    if not current or needs_saving is None:
        raise RuntimeError(f"Save and close {label} in Painter, then send again.")
    if needs_saving():
        raise RuntimeError(f"{label} has unsaved changes in Painter. Save it, then send again.")
    project.close()
    result = 'closing'
""", directory, timeout=120)
    if state == 'closing':
        deadline = time.monotonic() + 30
        while import_spp.remote('import substance_painter.project as project\nresult = project.is_open()', directory):
            if time.monotonic() >= deadline:
                raise RuntimeError('Painter did not finish closing its project. Check Painter and send again.')
            time.sleep(.25)


def create_project(mesh, udim, unwrap, directory):
    import_spp.remote(f"""
import substance_painter.project as project
options = {{'normal_map_format': project.NormalMapFormat.OpenGL, 'import_cameras': False}}
workflow = getattr(project, 'ProjectWorkflow', None)
if workflow is not None:
    options['project_workflow'] = workflow.UVTile if {udim!r} else workflow.Default
if {unwrap!r} and hasattr(project, 'AutoUnwrapSettings'):
    options['auto_unwrap_settings'] = project.AutoUnwrapSettings()
try:
    settings = project.Settings(**options)
except TypeError:
    # Older releases accept fewer project settings.
    settings = project.Settings(normal_map_format=project.NormalMapFormat.OpenGL)
project.create(mesh_file_path={str(mesh)!r}, settings=settings)
result = True
""", directory, timeout=600)
    wait_until_ready(directory)


def transfer_materials(manifest, directory, apply=False):
    script = pathlib.Path(__file__).with_name('painter_materials.py').read_text(encoding='utf-8')
    return import_spp.remote(f'_beaver_material_manifest = {str(manifest)!r}\n'
                             f'_beaver_apply_materials = {apply!r}\n' + script,
                             directory, timeout=600)


def send(args):
    directory = pathlib.Path(args.directory)
    mesh = pathlib.Path(args.mesh).resolve()
    names = json.loads(pathlib.Path(args.names).read_text(encoding='utf-8'))
    context_path = getattr(args, 'context', None)
    contexts = json.loads(pathlib.Path(context_path).read_text(encoding='utf-8')) if context_path else []
    project_ids = {c['projectId'] for c in contexts if c.get('projectId')}
    if len(project_ids) > 1:
        raise RuntimeError('The models belong to different Painter project identities.')
    if args.project and painter_link.available() is not None:
        import_spp.progress(directory, 'Returning the mesh through the Painter plugin; preserving its editable stack…')
        response = painter_link.request('reload_mesh', {
            'source': str(pathlib.Path(args.project).resolve()), 'mesh': str(mesh),
            'names': names, 'unwrap': args.unwrap,
            'projectId': next(iter(project_ids), None)})
        return response['message']
    import_spp.start_painter(directory, args.painter, 'Send to Painter')
    materials = getattr(args, 'materials', None)
    if materials and not args.project:
        import_spp.progress(directory, 'Checking Painter OpenPBR material support…')
        transfer_materials(materials, directory)
    if args.project:
        project = pathlib.Path(args.project).resolve()
        import_spp.select_project(project, directory, f'send to {project.name} again')
        import_spp.progress(directory, 'Waiting for Painter to finish loading the project…')
        wait_until_ready(directory)
        import_spp.progress(directory, 'Checking Texture Sets…')
        missing = missing_texture_sets(names, directory)
        if missing:
            raise RuntimeError(
                f'Sending would remove Texture Sets from {project.name}: {", ".join(missing)}. '
                'Include the models that use them, or send as a new Painter project.')
        import_spp.progress(directory, f'Reloading the mesh of {project.name} in Painter…')
        reload_mesh(mesh, args.unwrap, directory)
        message = f'Painter reloaded the mesh of {project.name}.'
    else:
        import_spp.progress(directory, 'Preparing Painter for a new project…')
        close_open_project(directory)
        import_spp.progress(directory, 'Creating a Painter project from the mesh…')
        create_project(mesh, args.udim, args.unwrap, directory)
        message = 'Painter created a new project from the mesh.'
    if materials and not args.project:
        import_spp.progress(directory, 'Importing textures and OpenPBR materials into Painter…')
        summary = transfer_materials(materials, directory, apply=True)
        message += f" Transferred {summary['materials']} OpenPBR materials with textures into editable Beaver3D groups."
        if summary['warnings']:
            message += ' ' + '; '.join(summary['warnings']) + '.'
    if args.project:
        message += ' Preserved Painter layers, masks, generators, resources and shader settings.'
    return message + ' Review it in Painter and save when ready.'


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--mesh', required=True)
    parser.add_argument('--names', required=True, help='JSON list of the mesh material names')
    parser.add_argument('--materials', help='Prepared OpenPBR materials and texture paths')
    parser.add_argument('--context', help='Painter authoring contexts retained by Beaver3D')
    parser.add_argument('--painter', required=True)
    parser.add_argument('--directory', required=True, help='Folder for progress and reply files')
    parser.add_argument('--project', help='Saved .spp whose mesh is replaced')
    parser.add_argument('--udim', action='store_true', help='Use the UV Tiles workflow for a new project')
    parser.add_argument('--unwrap', action='store_true', help='Let Painter unwrap surfaces without UVs')
    args = parser.parse_args()
    directory = pathlib.Path(args.directory)
    try:
        message = send(args)
        (directory / 'PainterResult.json').write_text(json.dumps({'message': message}), encoding='utf-8')
    except Exception as error:
        lines = str(error).strip().splitlines()
        (directory / 'PainterFailure.json').write_text(json.dumps({
            'summary': lines[-1].strip() if lines else type(error).__name__,
            'detail': traceback.format_exc().strip(),
        }), encoding='utf-8')
        raise


if __name__ == '__main__':
    main()
