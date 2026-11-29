"""Read-only Painter authoring inventory, using public APIs only.

The inventory is provenance, not a serialization of painted strokes. Native
Painter data remains in the user's project; mesh returns leave it untouched.
"""
import dataclasses
import enum
import json
import pathlib


def name_of(obj, key='name'):
    value = getattr(obj, key)
    return str(value() if not isinstance(value, str) and callable(value) else value)


def plain(value):
    if value is None or isinstance(value, (str, int, float, bool)):
        return value
    if isinstance(value, enum.Enum):
        return value.name
    if dataclasses.is_dataclass(value):
        return {field.name: plain(getattr(value, field.name)) for field in dataclasses.fields(value)}
    if isinstance(value, dict):
        return {str(plain(k)): plain(v) for k, v in value.items()}
    if isinstance(value, (list, tuple, set)):
        return [plain(v) for v in value]
    if hasattr(value, 'url'):
        return value.url()
    if hasattr(value, 'value_raw') and hasattr(value, 'color_space'):
        return {'value': plain(value.value_raw), 'colorSpace': plain(value.color_space)}
    if hasattr(value, 'uid'):
        return {'nodeId': value.uid()}
    if isinstance(getattr(value, 'name', None), str):
        return value.name
    raise ValueError('Unsupported public API value: ' + type(value).__name__)


def capture():
    import substance_painter.js as js
    import substance_painter.layerstack as layers
    import substance_painter.project as project
    import substance_painter.textureset as textureset

    warnings = []

    def optional(obj, method, *args):
        if not hasattr(obj, method):
            return None
        try:
            value = getattr(obj, method)
            return plain(value(*args) if callable(value) else value)
        except (RuntimeError, ValueError, TypeError) as error:
            warnings.append(type(obj).__name__ + '.' + method + ': ' + str(error))
            return None

    def source(value, depth=0):
        result = {'type': type(value).__name__}
        for key in ('resource_id', 'get_parameters', 'get_color', 'get_color_space', 'get_levels', 'anchor'):
            if hasattr(value, key):
                result[key] = optional(value, key)
        if depth < 16 and hasattr(value, 'image_inputs'):
            result['imageInputs'] = {key: source(value.get_source(key), depth + 1)
                                     for key in value.image_inputs}
        return result

    def node(value, channels, depth=0):
        if depth > 128:
            raise ValueError('Painter layer hierarchy exceeds 128 levels.')
        result = {'id': value.uid(), 'type': type(value).__name__,
                  'name': value.get_name(), 'visible': value.is_visible()}
        for key in ('has_mask', 'get_mask_background', 'get_parameters', 'get_projection_mode',
                    'get_projection_parameters', 'get_geometry_mask'):
            if hasattr(value, key):
                result[key] = optional(value, key)
        if hasattr(value, 'has_blending') and value.has_blending():
            blending_channels = [None] if value.is_in_mask_stack() else channels
            result['blending'] = {getattr(channel, 'name', 'mask'): {
                'mode': optional(value, 'get_blending_mode', channel),
                'opacity': optional(value, 'get_opacity', channel)} for channel in blending_channels}
        if hasattr(value, 'get_source'):
            try:
                mode = getattr(getattr(value, 'source_mode', None), 'name', None)
                if mode == 'Material':
                    result['material'] = source(value.get_material_source())
                elif mode == 'Split':
                    result['sources'] = {c.name: source(value.get_source(c)) for c in value.active_channels}
                else:
                    result['source'] = source(value.get_source())
            except (RuntimeError, ValueError, TypeError) as error:
                warnings.append(result['name'] + ': ' + str(error))
        for key in ('sub_layers', 'content_effects', 'mask_effects'):
            if hasattr(value, key):
                result[key] = [node(child, channels, depth + 1) for child in getattr(value, key)()]
        if 'Paint' in result['type']:
            result['storage'] = 'native-painter-project'
        return result

    sets = []
    for texture_set in textureset.all_texture_sets():
        stacks = []
        for stack in texture_set.all_stacks():
            channels = stack.all_channels()
            stacks.append({'channels': [c.name for c in channels],
                           'channelSettings': {c.name: {'format': optional(info, 'format'),
                                                       'label': optional(info, 'label')}
                                               for c, info in channels.items()} if isinstance(channels, dict) else {},
                           'layers': [node(n, channels) for n in layers.get_root_layer_nodes(stack)]})
        sets.append({'name': name_of(texture_set), 'originalName': name_of(texture_set, 'original_name'),
                     'resolution': optional(texture_set, 'get_resolution'), 'stacks': stacks})
    return {'version': 1, 'projectId': str(project.get_uuid()), 'source': project.file_path(),
            'textureSets': sets, 'shaders': json.loads(js.evaluate(
                'JSON.stringify(alg.shaders.shaderInstancesToObject())')),
            'warnings': warnings, 'nativeDataRequired': True}


def write(directory):
    context = capture()
    (pathlib.Path(directory) / 'PainterContext.json').write_text(
        json.dumps(context, ensure_ascii=False), encoding='utf-8')
    return context


def validate_target(source, project_id=None):
    import substance_painter.project as project
    if not project.is_open() or not project.is_in_edition_state():
        raise RuntimeError('Open the linked project in Painter and wait for it to finish loading.')
    if project_id:
        if str(project.get_uuid()) != project_id:
            raise RuntimeError('The open Painter project has a different identity. Open the linked project before returning the mesh.')
    elif not project.file_path() or pathlib.Path(project.file_path()).resolve() != pathlib.Path(source).resolve():
        raise RuntimeError('Open the linked project in Painter before returning the mesh.')
