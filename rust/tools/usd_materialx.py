"""Recover explicitly referenced MaterialX graphs without a usdMtlx plugin.
Only edits the import session and a separate portable overrides layer.
"""
import hashlib, pathlib, posixpath, re, xml.etree.ElementTree as ET
from pxr import Sdf, Usd, UsdShade
TYPES={'float':Sdf.ValueTypeNames.Float,'integer':Sdf.ValueTypeNames.Int,'boolean':Sdf.ValueTypeNames.Bool,'color3':Sdf.ValueTypeNames.Color3f,'color4':Sdf.ValueTypeNames.Color4f,'vector2':Sdf.ValueTypeNames.Float2,'vector3':Sdf.ValueTypeNames.Vector3f,'vector4':Sdf.ValueTypeNames.Float4,'filename':Sdf.ValueTypeNames.Asset,'string':Sdf.ValueTypeNames.String,'surfaceshader':Sdf.ValueTypeNames.Token,'material':Sdf.ValueTypeNames.Token}

def relative_asset(source,path):
    if '[' in source:
        outer,inner=source.split('[',1)
        return outer+'['+posixpath.normpath(posixpath.join(posixpath.dirname(inner.rstrip(']')),path))+']'
    return str((pathlib.Path(source).parent/path).resolve())

def copy_property(importer,attribute):
    path=attribute.GetPath();Sdf.CreatePrimInLayer(importer.materialx_layer,path.GetPrimPath())
    Sdf.CopySpec(importer.stage.GetSessionLayer(),path,importer.materialx_layer,path)

def apply_usd_opinions(importer,material,apis,prefix):
    """Apply opinions authored over the usdMtlx layout of a referenced graph.

    With the usdMtlx plugin, a layer can override a referenced MaterialX node at
    <material>/<node>.inputs:<name> (the OpenPBR Playground authors 120 such
    overrides in material_assignment.usda). Without the plugin those opinions
    have nothing to compose over, so copy their authored values and colour-space
    metadata onto the recovered nodes. As in USD, an existing connection keeps
    precedence over an authored value, and opinions on nodes that the graph
    does not contain stay inert.
    """
    base=material.GetPath();root=Sdf.Path(prefix);applied=0
    for path,api in apis.items():
        over=importer.stage.GetPrimAtPath(base.AppendPath(Sdf.Path(path).MakeRelativePath(root)))
        if not over:continue
        for attribute in over.GetAttributes():
            name=attribute.GetName()
            if not name.startswith('inputs:'):continue
            has_value=attribute.HasAuthoredValue();space=attribute.GetColorSpace() if attribute.HasColorSpace() else ''
            if not has_value and not space:continue
            port=api.GetInput(name[7:])
            if not port:
                if not has_value:continue
                port=api.CreateInput(name[7:],attribute.GetTypeName())
            if has_value:
                value=attribute.Get(importer.time)
                if isinstance(value,Sdf.AssetPath):value=Sdf.AssetPath(value.resolvedPath or value.path)
                port.Set(value);applied+=1
            if space:port.GetAttr().SetColorSpace(space);applied+=1
    return applied

def recover(importer,material):
    references=[]
    for spec in material.GetPrim().GetPrimStack():
        for ref in spec.referenceList.GetAppliedItems():
            if ref.assetPath.lower().endswith('.mtlx'):
                references.append((Sdf.ComputeAssetPathRelativeToLayer(spec.layer,ref.assetPath),ref.primPath.name))
    # An explicit reference is authoritative. Do not match arbitrary similar names.
    if not references:return False
    source,target=references[0];data,_,resolved=importer.asset_bytes(Sdf.AssetPath(source))
    root=ET.fromstring(data.replace(b'<UDIM>',b'&lt;UDIM&gt;').replace(b'<UVTILE>',b'&lt;UVTILE&gt;'))
    if len(list(root.iter()))>10000:raise ValueError('MaterialX graph exceeds 10000 elements')
    materials=[e for e in root.iter('surfacematerial') if e.get('name')==target]
    if len(materials)!=1:raise ValueError('MaterialX reference does not identify one material: '+target)
    terminal=next((e for e in materials[0] if e.tag=='input' and e.get('name')=='surfaceshader'),None)
    if terminal is None:raise ValueError('MaterialX material has no surface input')
    prefix='/__BeaverMaterialX_'+hashlib.sha256(str(material.GetPath()).encode()).hexdigest()[:16]
    stage=Usd.Stage.CreateInMemory();elements={};apis={};by_path={}
    def collect(parent,parent_path,inherited_space=None):
        for element in parent:
            if element.tag in ('input','output','surfacematerial','nodedef','implementation','look','collection') or not element.get('name'):continue
            name=element.get('name');safe=re.sub('[^a-zA-Z0-9_]','_',name)
            path=parent_path+'/'+safe
            element_space=element.get('colorspace',inherited_space)
            if element.tag=='nodegraph':api=UsdShade.NodeGraph.Define(stage,path);collect(element,path,element_space)
            else:
                api=UsdShade.Shader.Define(stage,path);api.CreateIdAttr('ND_'+element.tag+'_'+element.get('type','float'))
            if element_space:api.GetPrim().SetCustomDataByKey('beaver:colorSpace',element_space)
            elements[(parent_path,name)]=element;apis[path]=api;by_path[path]=element
            for child in element:
                if child.tag in ('input','output'):
                    type_name=TYPES.get(child.get('type','float'))
                    if type_name is None:continue
                    port=api.CreateInput(child.get('name'),type_name) if child.tag=='input' else api.CreateOutput(child.get('name'),type_name)
                    if child.get('value') is not None:
                        text=child.get('value');kind=child.get('type')
                        if kind=='filename':value=Sdf.AssetPath(relative_asset(resolved,text))
                        elif kind=='string':value=text
                        elif kind=='boolean':value=text.lower() in ('true','1')
                        elif kind=='integer':value=int(text)
                        elif kind in ('float',None):value=float(text)
                        else:value=tuple(float(v.strip()) for v in text.split(','))
                        port.Set(value)
                    space=child.get('colorspace',element_space)
                    if space:port.GetAttr().SetColorSpace(space)
                    unit=child.get('unit')
                    if unit:port.GetAttr().SetCustomDataByKey('beaver:unit',unit)
            if element.tag!='nodegraph':api.CreateOutput('out',TYPES.get(element.get('type'),Sdf.ValueTypeNames.Float))
    UsdShade.NodeGraph.Define(stage,prefix);collect(root,prefix,root.get('colorspace'))
    def target_path(parent,name):
        safe=re.sub('[^a-zA-Z0-9_]','_',name)
        local=parent+'/'+safe
        return local if local in apis else prefix+'/'+safe
    for path,api in apis.items():
        element=by_path[path]
        parent=str(Sdf.Path(path).GetParentPath())
        for child in element:
            if child.tag not in ('input','output'):continue
            port=api.GetInput(child.get('name')) if child.tag=='input' else api.GetOutput(child.get('name'))
            name=child.get('nodename') or child.get('nodegraph')
            if name:
                upstream=apis.get(target_path(parent,name))
                if upstream is None:raise ValueError('Unresolved MaterialX node '+name)
                output=child.get('output','out')
                if not upstream.GetOutput(output):upstream.CreateOutput(output,port.GetTypeName())
                port.ConnectToSource(upstream.ConnectableAPI(),output)
            elif child.get('interfacename'):
                upstream=apis.get(parent)
                if upstream is None:raise ValueError('Missing MaterialX interface')
                port.ConnectToSource(upstream.ConnectableAPI(),child.get('interfacename'),UsdShade.AttributeType.Input)
    shader_path=target_path(prefix,terminal.get('nodename',''))
    if shader_path not in apis:raise ValueError('Unresolved MaterialX surface '+shader_path)
    importer.recovered_overrides=getattr(importer,'recovered_overrides',0)+apply_usd_opinions(importer,material,apis,prefix)
    # Keep paths identical across the local graph, import session and saved overlay.
    Sdf.CopySpec(stage.GetRootLayer(),prefix,importer.stage.GetSessionLayer(),prefix)
    Sdf.CopySpec(stage.GetRootLayer(),prefix,importer.materialx_layer,prefix)
    shader=UsdShade.Shader(importer.stage.GetPrimAtPath(shader_path))
    material.CreateSurfaceOutput('mtlx').ConnectToSource(shader.ConnectableAPI(),terminal.get('output','out'))
    copy_property(importer,material.GetSurfaceOutput('mtlx').GetAttr())
    return True
