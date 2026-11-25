"""Bounded uniform Catmull-Clark for smooth USD cages, retaining UV seams/subsets.
Creased/Loop cages remain on the importer fallback with an explicit diagnostic.
"""
import numpy as np


def refine(points, faces, uv, materials, boundary='edgeAndCorner', pin_boundary=False):
    counts=np.array([len(f) for f in faces],dtype=np.int64)
    indices=np.concatenate(faces);face_ids=np.repeat(np.arange(len(faces)),counts)
    starts=np.cumsum(counts)-counts;corner=np.arange(len(indices))
    first=np.repeat(starts,counts);end=np.repeat(starts+counts,counts)
    following=np.where(corner==end-1,first,corner+1);previous=np.where(corner==first,end-1,corner-1)
    pairs=np.sort(np.column_stack((indices,indices[following])),axis=1)
    edges,edge_ids,edge_counts=np.unique(pairs,axis=0,return_inverse=True,return_counts=True)
    if (edge_counts>2).any():raise ValueError('Nonmanifold subdivision cage')
    centers=np.zeros((len(faces),3));np.add.at(centers,face_ids,points[indices]);centers/=counts[:,None]
    edge_faces=np.zeros((len(edges),3));np.add.at(edge_faces,edge_ids,centers[face_ids])
    mid=(points[edges[:,0]]+points[edges[:,1]])/2
    edge_points=(points[edges[:,0]]+points[edges[:,1]]+edge_faces)/4
    edge_points[edge_counts==1]=mid[edge_counts==1]
    n=np.bincount(indices,minlength=len(points));face_sum=np.zeros_like(points);np.add.at(face_sum,indices,centers[face_ids])
    edge_sum=np.zeros_like(points);edge_n=np.zeros(len(points))
    for side in (0,1):np.add.at(edge_sum,edges[:,side],mid);np.add.at(edge_n,edges[:,side],1)
    f=face_sum/np.maximum(n[:,None],1);r=edge_sum/np.maximum(edge_n[:,None],1)
    vertex=(f+2*r+(n[:,None]-3)*points)/np.maximum(n[:,None],1)
    boundary_sum=np.zeros_like(points);boundary_n=np.zeros(len(points));boundary_edges=edges[edge_counts==1]
    for side in (0,1):
        np.add.at(boundary_sum,boundary_edges[:,side],points[boundary_edges[:,1-side]])
        np.add.at(boundary_n,boundary_edges[:,side],1)
    selected=boundary_n==2;vertex[selected]=(6*points[selected]+boundary_sum[selected])/8
    vertex[(boundary_n>0)&(boundary_n!=2)]=points[(boundary_n>0)&(boundary_n!=2)]
    if boundary=='edgeAndCorner':vertex[(n==1)&(boundary_n>0)]=points[(n==1)&(boundary_n>0)]
    if pin_boundary:vertex[boundary_n>0]=points[boundary_n>0]
    vertex[n==0]=points[n==0]
    output=np.concatenate((vertex,edge_points,centers))
    quads=np.column_stack((indices,len(points)+edge_ids,len(points)+len(edges)+face_ids,len(points)+edge_ids[previous]))
    out_uv=[]
    for data in uv:
        center=np.zeros((len(faces),2));np.add.at(center,face_ids,data);center/=counts[:,None]
        out_uv.append(np.stack((data,(data+data[following])/2,center[face_ids],(data[previous]+data)/2),axis=1).reshape(-1,2))
    return output,quads,out_uv,np.repeat(materials,counts)


FV_PINNED = {'cornersOnly':('edgeAndCorner',False),'cornersPlus1':('edgeAndCorner',False),
             'cornersPlus2':('edgeAndCorner',False),'boundaries':('edgeAndCorner',True),
             'none':('edgeOnly',False)}


def uv_topology(importer, mesh, name, interpolation, indices, boundary, fv_rule, keep, starts, counts):
    """Return (points, faces, boundary, pin_boundary) to subdivide a UV set smoothly, or None.

    USD subdivides vertex and face-varying primvars with the surface. Face-varying
    data uses its own topology (the primvar indices), whose seams act as boundaries
    under faceVaryingLinearInterpolation; textures painted on the smooth surface
    (e.g. Substance on Maya smooth-mesh UVs) only line up with smoothed UVs.
    `cornersOnly` and `cornersPlus2` are approximated by `cornersPlus1`, which pins
    island corners and vertices where more than two face-varying boundary edges meet.
    """
    if interpolation=='vertex':rule=(boundary,False)
    elif interpolation=='faceVarying' and fv_rule!='all':rule=FV_PINNED.get(fv_rule,FV_PINNED['cornersPlus1'])
    else:return None
    from pxr import UsdGeom
    primvar=UsdGeom.PrimvarsAPI(mesh).FindPrimvarWithInheritance(name)
    values=primvar.Get(importer.time)
    if values is None or len(values)==0:return None
    values=np.asarray(values,dtype=np.float64)
    if values.ndim!=2 or values.shape[1]!=2:return None
    if interpolation=='vertex':corner_index=np.asarray(indices,dtype=np.int64)
    elif primvar.IsIndexed():corner_index=np.asarray(primvar.GetIndices(importer.time),dtype=np.int64)
    else:corner_index=np.arange(len(indices),dtype=np.int64)
    if len(corner_index)!=len(indices) or (corner_index<0).any() or (corner_index>=len(values)).any():return None
    faces=[corner_index[start:start+count] for i,(start,count) in enumerate(zip(starts,counts)) if keep[i]]
    points=np.column_stack((values,np.zeros(len(values))))
    return points,faces,rule[0],rule[1]


def refine_uv_topology(topology):
    if topology is None:return None
    points,faces,boundary,pin=topology
    try:
        points,faces,_,_=refine(points,faces,[],np.zeros(len(faces),dtype=np.uint32),boundary,pin)
    except ValueError:
        return None  # Nonmanifold UV topology keeps linear per-face interpolation.
    return points,list(faces),boundary,pin


def subdivision_levels(options):
    requested = max(0, min(3, int(options.get('subdivisionLevels', 1))))
    limit = max(0, min(3, int(options.get('maxSubdivisionLevel', 3))))
    return requested, min(requested, limit)


def adaptive_levels(points, indices, starts, counts, world, meters, bias, limit):
    corners = np.arange(len(indices))
    first = np.repeat(starts, counts)
    last = np.repeat(starts + counts - 1, counts)
    following = np.where(corners == last, first, corners + 1)
    edges = (points[indices[following]] - points[indices]) @ world[:3, :3]
    rms_edge = np.sqrt(np.mean(np.sum(edges ** 2, axis=1))) * meters
    target_edge = 0.1 * 2 ** -max(-3.0, min(3.0, float(bias)))
    # Each Catmull-Clark step approximately halves the cage edge length.
    return sum(rms_edge > target_edge * 2 ** level for level in range(limit))


def export(importer,mesh,points,counts,indices,world,binding,face_materials):
    _, levels = subdivision_levels(importer.options)
    scheme=str(mesh.GetSubdivisionSchemeAttr().Get(importer.time))
    if levels<=0 or scheme!='catmullClark':return None
    if len(counts)>50000:
        importer.warn('Subdivision cage exceeds 50000-face refinement budget: '+str(mesh.GetPath()));return None
    if mesh.GetCreaseIndicesAttr().Get(importer.time) or mesh.GetCornerIndicesAttr().Get(importer.time):
        importer.warn('Creased subdivision uses the control-cage fallback: '+str(mesh.GetPath()));return None
    boundary=str(mesh.GetInterpolateBoundaryAttr().Get(importer.time))
    if boundary not in ('edgeOnly','edgeAndCorner'):
        importer.warn('Unsupported subdivision boundary mode: '+str(mesh.GetPath()));return None
    points=np.asarray(points,dtype=np.float64);counts=np.asarray(counts,dtype=np.int64);indices=np.asarray(indices,dtype=np.int64)
    if counts.sum()!=len(indices) or (counts<3).any() or (indices<0).any() or (indices>=len(points)).any():raise ValueError('Invalid subdivision topology')
    starts=np.cumsum(counts)-counts;face_ids=np.repeat(np.arange(len(counts)),counts)
    holes=set(mesh.GetHoleIndicesAttr().Get(importer.time) or [])
    keep=np.array([i not in holes for i in range(len(counts))]);corner_keep=keep[face_ids]
    matrix=np.asarray(world,dtype=np.float64)
    bias=importer.options.get('adaptiveLodBias')
    if bias is not None and keep.any():
        kept_counts = counts[keep]
        kept_starts = np.cumsum(kept_counts) - kept_counts
        levels = adaptive_levels(points, indices[corner_keep], kept_starts, kept_counts,
                                 matrix, importer.meters, bias, levels)
        if levels == 0:
            return None
    materials=np.array([face_materials.get(i,binding) for i in range(len(counts))],dtype=np.uint32)[keep]
    faces=[indices[start:start+count] for i,(start,count) in enumerate(zip(starts,counts)) if keep[i]]
    if not faces:return 0
    uv=[];smooth=[];names=importer.texture_uv_names or ['st']
    fv_rule=str(mesh.GetFaceVaryingLinearInterpolationAttr().Get(importer.time) or 'cornersPlus1')
    for name in names[:2]:
        values,interpolation=importer.primvar(mesh,name)
        if values is None:data=np.zeros((len(indices),2))
        else:
            selection={'constant':np.zeros(len(indices),dtype=int),'uniform':face_ids,'vertex':indices,'varying':indices,'faceVarying':np.arange(len(indices))}.get(interpolation)
            if selection is None:raise ValueError('Unsupported UV interpolation')
            data=np.asarray(values,dtype=np.float64)[selection]
        uv.append(data[corner_keep])
        smooth.append(uv_topology(importer,mesh,name,interpolation,indices,boundary,fv_rule,keep,starts,counts))
    while len(uv)<2:uv.append(uv[0].copy());smooth.append(smooth[0])
    for step in range(levels):
        if sum(map(len,faces))>400000:
            importer.warn(f"Subdivision limited to level {step} by the face budget: {mesh.GetPath()}")
            if step==0:return None
            break
        points,faces,uv,materials=refine(points,faces,uv,materials,boundary)
        smooth=[refine_uv_topology(topology) for topology in smooth]
    for slot,topology in enumerate(smooth):
        if topology is not None:
            # Same corner order as the refined positions: each refine() emits
            # one quad per input corner in input order.
            uv[slot]=topology[0][np.concatenate(topology[1])][:,:2]
    faces=np.asarray(faces,dtype=np.int64)
    from usd_mesh import normalized
    normals=np.zeros_like(points)
    quad_points=points[faces];face_normal=normalized(np.cross(quad_points,np.roll(quad_points,-1,axis=1)).sum(axis=1))
    np.add.at(normals,faces.reshape(-1),np.repeat(face_normal,4,axis=0));normals=normalized(normals)
    position=points@matrix[:3,:3]+matrix[3,:3]
    try: normal=normals@np.linalg.inv(matrix[:3,:3]).T
    except np.linalg.LinAlgError: normal=None
    if importer.up=='Z':
        position=position[:,[0,2,1]]*[1,1,-1]
        if normal is not None:normal=normal[:,[0,2,1]]*[1,1,-1]
    position*=importer.meters
    if normal is not None:normal=normalized(normal)
    corners=np.arange(len(faces)*4).reshape(-1,4)
    tri=np.stack((corners[:,[0,1,2]],corners[:,[0,2,3]]),axis=1).reshape(-1,3)
    if (world.GetDeterminant()<0)!=(str(mesh.GetOrientationAttr().Get(importer.time))=='leftHanded'):tri=tri[:,[0,2,1]]
    vertex=faces.reshape(-1)[tri]
    dtype=np.dtype([('values','<f4',(30,)),('material','<u4')]);records=np.empty(len(tri),dtype=dtype)
    triangle_positions=position[vertex]
    geometric=normalized(np.cross(triangle_positions[:,1]-triangle_positions[:,0],triangle_positions[:,2]-triangle_positions[:,0]))
    keep=(geometric**2).sum(axis=1)>=0.5
    triangle_normals=np.broadcast_to(geometric[:,None,:],triangle_positions.shape) if normal is None else normal[vertex]
    records['values'][:,:9]=triangle_positions.reshape(-1,9);records['values'][:,9:18]=triangle_normals.reshape(-1,9)
    for slot,data in enumerate(uv):records['values'][:,18+6*slot:24+6*slot]=data[tri].reshape(-1,6)
    records['material']=np.repeat(materials,2)
    if not np.isfinite(records['values']).all():raise ValueError('Nonfinite subdivision geometry')
    importer.file.write(records[keep].tobytes());return int(keep.sum())
