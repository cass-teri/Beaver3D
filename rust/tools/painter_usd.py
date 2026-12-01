"""Convert Painter's triangulated OBJ and explicit texture manifest to USD."""
import json
import time
from pxr import Gf, Sdf, Usd, UsdGeom, UsdShade


def progress(directory, message):
    # Beaver polls this file, and Windows refuses to replace a file another
    # process (Beaver, an antivirus scan) has open. Progress is advisory:
    # retry briefly, then skip this update rather than fail the conversion.
    temporary = directory / 'PainterProgress.next'
    for _ in range(40):
        try:
            temporary.write_text(json.dumps({'message': message}))
            temporary.replace(directory / 'PainterProgress.json')
            return
        except PermissionError:
            time.sleep(.025)


def read_obj(path):
    points, uvs, normals, groups = [], [], [], {}
    material = ''
    with path.open() as source:
        for line in source:
            parts = line.strip().split()
            if not parts or parts[0].startswith('#'):
                continue
            kind, values = parts[0], parts[1:]
            if kind == 'v':
                points.append(tuple(map(float, values[:3])))
            elif kind == 'vt':
                uvs.append(tuple(map(float, values[:2])))
            elif kind == 'vn':
                normals.append(tuple(map(float, values[:3])))
            elif kind == 'usemtl':
                material = ' '.join(values)
            elif kind == 'f':
                if len(values) != 3:
                    raise ValueError('Painter mesh must be triangulated')
                face = []
                for vertex in values:
                    indices = vertex.split('/')
                    corner = []
                    for index, array in zip(range(3), (points, uvs, normals)):
                        raw = int(indices[index]) if index < len(indices) and indices[index] else None
                        resolved = (raw - 1 if raw > 0 else len(array) + raw) if raw else None
                        if resolved is not None and not 0 <= resolved < len(array):
                            raise ValueError('OBJ index outside mesh array')
                        corner.append(resolved)
                    if corner[0] is None:
                        raise ValueError('OBJ face is missing a position')
                    face.append(corner)
                groups.setdefault(material, []).append(face)
    if not groups:
        raise ValueError('Painter exported no triangles')
    return points, uvs, normals, groups


def convert(directory, output, source=None):
    """Write the Painter export in `directory` as USD. `source` is the .spp it
    came from; each material records it with its Texture Set name so Beaver
    can send an edited mesh back to the same project."""
    progress(directory, 'Reading exported Painter mesh…')
    manifest = json.loads((directory / 'Painter.json').read_text())
    context_path = directory / 'PainterContext.json'
    context = json.loads(context_path.read_text(encoding='utf-8')) if context_path.is_file() else None
    if context is not None and context.get('version') != 1:
        raise ValueError('Unsupported Painter authoring context version')
    points, uvs, normals, groups = read_obj(directory / 'Painter.obj')
    stage = Usd.Stage.CreateNew(str(output))
    UsdGeom.SetStageUpAxis(stage, UsdGeom.Tokens.y)
    UsdGeom.SetStageMetersPerUnit(stage, 1.)
    root = UsdGeom.Xform.Define(stage, '/Painter')
    stage.SetDefaultPrim(root.GetPrim())
    for index, (name, faces) in enumerate(groups.items()):
        progress(directory, f'Converting Painter material {index + 1}/{len(groups)}: {name}…')
        if name not in manifest:
            raise ValueError(f'No Painter Texture Set matches mesh material {name!r}')
        base = f'/Painter/Mesh{index}'
        mesh = UsdGeom.Mesh.Define(stage, base)
        mesh.GetPrim().SetDisplayName(name)
        mesh.CreateFaceVertexCountsAttr([3] * len(faces))
        corners = [corner for face in faces for corner in face]
        vertex_ids = dict.fromkeys(c[0] for c in corners)
        remap = {original: local for local, original in enumerate(vertex_ids)}
        mesh.CreatePointsAttr([points[original] for original in vertex_ids])
        mesh.CreateFaceVertexIndicesAttr([remap[c[0]] for c in corners])
        mesh.CreateSubdivisionSchemeAttr('none')
        if all(c[1] is not None for c in corners):
            st = UsdGeom.PrimvarsAPI(mesh).CreatePrimvar('st', Sdf.ValueTypeNames.TexCoord2fArray, 'faceVarying')
            st.Set([uvs[c[1]] for c in corners])
        else:
            raise ValueError(f'Painter mesh material {name!r} has missing UVs')
        if all(c[2] is not None for c in corners):
            mesh.CreateNormalsAttr([normals[c[2]] for c in corners])
            mesh.SetNormalsInterpolation('faceVarying')
        material = UsdShade.Material.Define(stage, base + '/Material')
        material.GetPrim().SetCustomDataByKey('beaver:painterTextureSet', name)
        if source:
            material.GetPrim().SetCustomDataByKey('beaver:painterSource', str(source))
        if context is not None:
            # Keep this set's authoring inventory inside the packaged USD and
            # material JSON, so saves and USD reevaluation retain the link.
            selected = [s for s in context['textureSets'] if s['originalName'] == name]
            if len(selected) != 1:
                raise ValueError('Ambiguous or missing Painter authoring context for ' + name)
            per_set = dict(context, textureSets=selected)
            material.GetPrim().SetCustomDataByKey('beaver:painterContext', json.dumps(per_set))
        shader = UsdShade.Shader.Define(stage, base + '/Material/Surface')
        shader.CreateIdAttr('UsdPreviewSurface')
        material.CreateSurfaceOutput().ConnectToSource(shader.ConnectableAPI(), 'surface')
        reader = UsdShade.Shader.Define(stage, base + '/Material/UV')
        reader.CreateIdAttr('UsdPrimvarReader_float2')
        reader.CreateInput('varname', Sdf.ValueTypeNames.Token).Set('st')
        for key, filename in manifest[name].items():
            color = key in ('diffuseColor', 'emissiveColor')
            vector = color or key == 'normal'
            texture = UsdShade.Shader.Define(stage, base + '/Material/' + key)
            texture.CreateIdAttr('UsdUVTexture')
            texture.CreateInput('file', Sdf.ValueTypeNames.Asset).Set(Sdf.AssetPath(filename))
            texture.CreateInput('sourceColorSpace', Sdf.ValueTypeNames.Token).Set('sRGB' if color else 'raw')
            texture.CreateInput('st', Sdf.ValueTypeNames.Float2).ConnectToSource(reader.ConnectableAPI(), 'result')
            if key == 'normal':
                texture.CreateInput('scale', Sdf.ValueTypeNames.Float4).Set(Gf.Vec4f(2, 2, 2, 1))
                texture.CreateInput('bias', Sdf.ValueTypeNames.Float4).Set(Gf.Vec4f(-1, -1, -1, 0))
            shader.CreateInput(key, Sdf.ValueTypeNames.Float3 if vector else Sdf.ValueTypeNames.Float).ConnectToSource(texture.ConnectableAPI(), 'rgb' if vector else 'r')
        UsdShade.MaterialBindingAPI.Apply(mesh.GetPrim()).Bind(material)
    stage.GetRootLayer().Save()


if __name__ == '__main__':
    import argparse
    import pathlib
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--directory', type=pathlib.Path, required=True)
    parser.add_argument('--output', type=pathlib.Path, required=True)
    parser.add_argument('--source', required=True)
    args = parser.parse_args()
    convert(args.directory, args.output, args.source)
