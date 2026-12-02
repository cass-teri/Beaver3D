"""Executed inside Painter: apply an evaluated Beaver OpenPBR hand-off.

Uses public Python layer/resource APIs and the public JS shader-instance API.
Existing paint layers and prior Beaver groups are retained. No project save.
"""
import copy
import json
import pathlib

import substance_painter.colormanagement as cm
import substance_painter.js as js
import substance_painter.layerstack as layers
import substance_painter.resource as resource
import substance_painter.textureset as textureset


CHANNELS = {
    'base_weight': 'BaseWeight', 'base_color': 'BaseColor',
    'base_metalness': 'BaseMetalness', 'base_diffuse_roughness': 'BaseDiffuseRoughness',
    'specular_weight': 'SpecularWeight', 'specular_color': 'SpecularColor',
    'specular_roughness': 'SpecularRoughness',
    'specular_roughness_anisotropy': 'SpecularRoughnessAnisotropy',
    'transmission_weight': 'TransmissionWeight', 'transmission_color': 'TransmissionColor',
    'subsurface_weight': 'SubsurfaceWeight', 'subsurface_color': 'SubsurfaceColor',
    'subsurface_radius_scale': 'SubsurfaceRadiusScale',
    'coat_weight': 'CoatWeight', 'coat_color': 'CoatColor', 'coat_roughness': 'CoatRoughness',
    'coat_roughness_anisotropy': 'CoatRoughnessAnisotropy',
    'fuzz_weight': 'FuzzWeight', 'fuzz_color': 'FuzzColor', 'fuzz_roughness': 'FuzzRoughness',
    'emission_color': 'EmissionColor', 'thin_film_weight': 'ThinFilmWeight',
    'geometry_opacity': 'Opacity', 'geometry_normal': 'Normal',
    'geometry_tangent': 'Tangent', 'geometry_coat_normal': 'CoatNormal',
    'geometry_coat_tangent': 'CoatTangent',
}
# OpenPBR inputs exposed as shader parameters rather than paintable channels.
UNIFORMS = {
    'specular_ior': ('Specular', 'specularIoR'),
    'coat_ior': ('Coat', 'coatIoR'), 'coat_darkening': ('Coat', 'coatDarkening'),
    'emission_luminance': ('Emission', 'emissionLuminance'),
    'subsurface_radius': ('Subsurface', 'subsurfaceRadius'),
    'subsurface_scatter_anisotropy': ('Subsurface', 'subsurfaceScatterAnisotropy'),
    'thin_film_thickness': ('Thin-film', 'thinFilmThickness'),
    'thin_film_ior': ('Thin-film', 'thinFilmIoR'),
    'transmission_depth': ('Raytracer only', 'transmissionDepth'),
    'transmission_scatter': ('Raytracer only', 'transmissionScatter'),
    'transmission_scatter_anisotropy': ('Raytracer only', 'transmissionScatterAnisotropy'),
    'transmission_dispersion_scale': ('Raytracer only', 'transmissionDispersionScale'),
    'transmission_dispersion_abbe_number': ('Raytracer only', 'transmissionDispersionAbbeNumber'),
    'geometry_thin_walled': ('Raytracer only', 'geometryThinWalled'),
}
ENABLES = {
    'base_diffuse_roughness': ('Base Surface', 'diffuseRoughnessEnabled'),
    'specular_roughness_anisotropy': ('Specular', 'anisotropyEnabled'),
    'specular_color': ('Specular', 'specularEdgeColorEnabled'),
    'transmission_weight': ('Transmission', 'transmissiveEnabled'),
    'transmission_color': ('Transmission', 'absorptionEnabled'),
    'subsurface_weight': ('Subsurface', 'sssEnabled'),
    'coat_weight': ('Coat', 'coatEnabled'),
    'coat_roughness_anisotropy': ('Coat', 'coatAnisotropyEnabled'),
    'fuzz_weight': ('Fuzz', 'sheenEnabled'),
    'thin_film_weight': ('Thin-film', 'thinFilmEnabled'),
    'geometry_opacity': ('Geometry/Opacity', 'alphaBlendEnabled'),
}
GROUP = 'Beaver3D OpenPBR'


def set_bitmap_color_space(source, entry, material, key, path):
    space = (cm.NormalColorSpace.NormalXYZRight if entry['direction'] else
             cm.GenericColorSpace.sRGB if entry.get('color') else cm.GenericColorSpace.Raw)
    try:
        source.set_color_space(space)
    except ValueError as error:
        available = ', '.join(str(value) for value in source.list_available_color_spaces())
        raise RuntimeError(
            f'{material}/{key}: Painter rejected {space} for {path}. '
            f'Available bitmap color spaces: {available}. {error}') from error


def load_manifest(path):
    manifest = json.loads(pathlib.Path(path).read_text(encoding='utf-8'))
    if manifest.get('version') != 1 or not manifest.get('materials'):
        raise RuntimeError('Invalid or empty Beaver3D material hand-off.')
    missing = [name for name in CHANNELS.values() if not hasattr(textureset.ChannelType, name)]
    if missing or not hasattr(layers, 'insert_fill'):
        raise RuntimeError('This transfer needs Painter with OpenPBR channels and the layer-stack API (12.1 or newer).')
    for material in manifest['materials']:
        for entry in material['inputs'].values():
            for filename in entry.get('textures', []):
                if not pathlib.Path(filename).is_file():
                    raise RuntimeError('Missing material texture: ' + filename)
    return manifest


def name_of(obj, name='name'):
    value = getattr(obj, name)
    # Painter's string properties remain callable for compatibility, but
    # calling them logs a deprecation warning. Only invoke legacy methods.
    return str(value() if not isinstance(value, str) and callable(value) else value)


def shader_parameters(inputs):
    params = {}
    for key, (group, identifier) in UNIFORMS.items():
        if key not in inputs:
            continue
        entry = inputs[key]
        value = entry['value'] if key == 'transmission_scatter' else entry['value'][0]
        if key == 'geometry_thin_walled':
            value = value > .5
        params.setdefault(group, {})[identifier] = value
    for key, (group, identifier) in ENABLES.items():
        if key in inputs:
            entry = inputs[key]
            enabled = bool(entry.get('textures')) or any(v != 0 for v in entry['value'])
            if key == 'geometry_opacity':
                enabled = bool(entry.get('textures')) or any(v < 1 for v in entry['value'])
            params.setdefault(group, {})[identifier] = enabled
    return params


def apply_materials(manifest):
    sets = {}
    for texture_set in textureset.all_texture_sets():
        sets[name_of(texture_set)] = texture_set
        sets[name_of(texture_set, 'original_name')] = texture_set
    # Preflight every set before changing any layer or shader.
    targets = []
    for material in manifest['materials']:
        texture_set = sets.get(material['name'])
        if texture_set is None:
            raise RuntimeError('No Painter Texture Set matches ' + material['name'])
        stacks = texture_set.all_stacks()
        if len(stacks) != 1:
            raise RuntimeError(material['name'] + ' uses shader material layering; send to a new OpenPBR project.')
        targets.append((material, texture_set, stacks[0]))

    snapshot = json.loads(js.evaluate('JSON.stringify(alg.shaders.shaderInstancesToObject())'))
    updated = copy.deepcopy(snapshot)
    new_groups, hidden_groups, added_channels = [], [], []
    warnings = []
    try:
        for material, texture_set, stack in targets:
            name = name_of(texture_set)
            shader_name = 'Beaver3D OpenPBR: ' + name
            params = shader_parameters(material['inputs'])
            updated['shaders'][shader_name] = {'shader': 'open-pbr', 'shaderInstance': shader_name,
                                              'parameters': params}
            updated['texturesets'][name]['shader'] = shader_name
        js.evaluate('alg.shaders.shaderInstancesFromObject(' + json.dumps(updated) + ')')

        for material, texture_set, stack in targets:
            group = layers.insert_group(layers.InsertPosition.from_textureset_stack(stack))
            new_groups.append(group)
            group.set_name(GROUP)
            for key, entry in material['inputs'].items():
                # Shader-only constants already went into this set's shader instance.
                if key in UNIFORMS and not entry.get('textures'):
                    continue
                channel_name = CHANNELS.get(key)
                user_label = None
                if channel_name is None:
                    # Painter cannot texture shader uniforms. Keep these maps in
                    # explicitly labelled editable data channels, and report it.
                    user_label = 'OpenPBR ' + key
                    available = stack.all_channels()
                    channel = next((c for c, info in available.items()
                                    if c.name.startswith('User') and info.label() == user_label), None)
                    if channel is None:
                        channel = next((getattr(textureset.ChannelType, 'User' + str(i))
                                        for i in range(32)
                                        if getattr(textureset.ChannelType, 'User' + str(i)) not in available), None)
                    if channel is None:
                        raise RuntimeError('No free Painter data channel for ' + key)
                    warnings.append(material['name'] + '/' + key + ': map retained in ' + user_label + '; shader uses its constant value')
                else:
                    channel = getattr(textureset.ChannelType, channel_name)
                if channel not in stack.all_channels():
                    fmt = textureset.ChannelFormat.RGB32F if entry['vector'] else textureset.ChannelFormat.L32F
                    stack.add_channel(channel, fmt, label=user_label)
                    added_channels.append((stack, channel))
                fill = layers.insert_fill(layers.InsertPosition.inside_node(group, layers.NodeStack.Substack))
                fill.set_name(key)
                fill.active_channels = {channel}
                paths = entry.get('textures', [])
                if paths:
                    imported = resource.import_project_resource(paths[0], resource.Usage.TEXTURE,
                                                                 name=pathlib.Path(paths[0]).stem,
                                                                 group='Beaver3D')
                    source = fill.set_source(channel, imported.identifier())
                    set_bitmap_color_space(source, entry, material['name'], key, paths[0])
                    fill.set_projection_mode(layers.ProjectionMode.Fill)
                else:
                    values = entry['value']
                    if entry['direction']:
                        values = [v * .5 + .5 for v in values]
                    if entry.get('color'):
                        values = [12.92*v if v <= .0031308 else 1.055*v**(1/2.4)-.055 for v in values]
                    fill.set_source(channel, cm.Color(*values, color_space=cm.GenericColorSpace.sRGB if entry.get('color') else cm.GenericColorSpace.Raw))
            # Hide earlier Beaver hand-offs only after this one succeeded.
            for old in layers.get_root_layer_nodes(stack):
                if old.uid() != group.uid() and old.get_name() == GROUP and old.is_visible():
                    old.set_visible(False)
                    hidden_groups.append(old)
        return {'materials': len(targets), 'warnings': warnings}
    except Exception:
        for group in reversed(new_groups):
            layers.delete_node(group)
        for old in hidden_groups:
            old.set_visible(True)
        for stack, channel in reversed(added_channels):
            stack.remove_channel(channel)
        js.evaluate('alg.shaders.shaderInstancesFromObject(' + json.dumps(snapshot) + ')')
        raise


_manifest = load_manifest(_beaver_material_manifest)
if _beaver_apply_materials:
    # Recompute textures once, after the transfer (or its rollback), rather
    # than after every fill/channel edit across all Texture Sets.
    with layers.ScopedModification('Import Beaver3D OpenPBR materials'):
        result = apply_materials(_manifest)
else:
    result = True
