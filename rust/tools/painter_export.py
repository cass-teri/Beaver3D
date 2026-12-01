# Executed in Painter's Python interpreter by import_spp.py.
import json
import pathlib
import time
import substance_painter.export as painter_export
import substance_painter.textureset as textureset

_directory = pathlib.Path(_beaver_directory)
def _progress(message):
    # Beaver polls this file, and Windows refuses to replace a file another
    # process (Beaver, an antivirus scan) has open. Progress is advisory:
    # retry briefly, then skip this update rather than fail the export.
    temporary = _directory / 'PainterProgress.next'
    for _ in range(40):
        try:
            temporary.write_text(json.dumps({'message': message}))
            temporary.replace(_directory / 'PainterProgress.json')
            return
        except PermissionError:
            time.sleep(.025)


_sets = textureset.all_texture_sets()
# Define the export contract ourselves; shelf presets can be unavailable during
# startup, renamed, removed, or disabled in the user's resource library.
_maps = []
for _source_name, _vector, _virtual in [
    ('baseColor', True, False), ('roughness', False, False),
    ('metallic', False, False), ('Normal_OpenGL', True, True),
    ('emissive', True, False), ('opacity', False, False),
]:
    _maps.append({'channels': [
        {'destChannel': c, 'srcChannel': c, 'srcMapName': _source_name,
         'srcMapType': 'virtualMap' if _virtual else 'documentMap'}
        for c in (('R', 'G', 'B') if _vector else ('L',))
    ]})
_manifest = {}
for _index, _set in enumerate(_sets):
    _name = _set.name
    _name = _name() if not isinstance(_name, str) and callable(_name) else _name
    _progress(f'Exporting texture set {_index + 1}/{len(_sets)}: {_name}…')
    _outputs = []
    _bindings = {}
    for _map in _maps:
        _source = _map['channels'][0]['srcMapName']
        _suffix = {'baseColor':'basecolor', 'Normal_DirectX':'normal', 'Normal_OpenGL':'normal'}.get(_source, _source.lower())
        # Newer Painter releases expose OpenPBR channel enum names while the
        # document-map export API retains its established names.
        _aliases = {'specularroughness': 'roughness', 'basemetalness': 'metallic',
                    'emissioncolor': 'emissive'}
        _available = {_aliases.get(c.name.lower(), c.name.lower())
                      for c in _set.get_stack().all_channels()}
        if _suffix not in ('normal',) and _source.lower() not in _available:
            continue
        _targets = {'basecolor': 'diffuseColor', 'roughness': 'roughness',
                    'metallic': 'metallic', 'normal': 'normal',
                    'emissive': 'emissiveColor', 'opacity': 'opacity'}
        if _suffix not in _targets:
            continue
        _copy = json.loads(json.dumps(_map))
        _copy['fileName'] = f'set{_index}_{_suffix}(.$udim)'
        _copy['channels'] = [c for c in _copy['channels'] if c['destChannel'] != 'A']
        for _channel in _copy['channels']:
            if _suffix == 'normal':
                _channel['srcMapName'] = 'Normal_OpenGL'
        _copy.setdefault('parameters', {}).update(fileFormat='png', bitDepth='16', dithering=False)
        _outputs.append(_copy)
        _bindings[_targets[_suffix]] = f'set{_index}_{_suffix}.<UDIM>.png'
    _config = {'exportPath': str(_directory), 'exportShaderParams': False,
               'defaultExportPreset': 'Beaver',
               'exportPresets': [{'name': 'Beaver', 'maps': _outputs}],
               'exportList': [{'rootPath': _name}],
               'exportParameters': [{'parameters': {'paddingAlgorithm': 'infinite'}}]}
    _exported = painter_export.export_project_textures(_config)
    if _exported.status != painter_export.ExportStatus.Success:
        raise RuntimeError('Painter texture export incomplete: ' + _exported.message)
    # Non-UDIM projects may omit the tile wildcard entirely.
    for _key, _pattern in list(_bindings.items()):
        _matches = list(_directory.glob(_pattern.replace('<UDIM>', '*')))
        if not _matches:
            _matches = list(_directory.glob(_pattern.replace('.<UDIM>', '')))
        if not _matches:
            raise RuntimeError('Missing Painter texture: ' + _pattern)
        if len(_matches) == 1:
            _bindings[_key] = _matches[0].name
    # Mesh export keeps the imported material name even after a Texture Set rename.
    _original = str(_set.original_name)
    if _original in _manifest:
        raise RuntimeError('Ambiguous original Painter material: ' + _original)
    _manifest[_original] = _bindings
_progress('Exporting triangulated Painter mesh…')
_option = painter_export.MeshExportOption.TriangulatedMesh
_mesh = painter_export.export_mesh(str(_directory / 'Painter.obj'), _option)
if _mesh.status != painter_export.ExportStatus.Success:
    raise RuntimeError('Painter mesh export failed: ' + _mesh.message)
(_directory / 'Painter.json').write_text(json.dumps(_manifest))
# The source SPP is never saved or modified; leave it open for the user.
