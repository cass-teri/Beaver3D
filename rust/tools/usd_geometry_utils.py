def triangulate(points):
    """Ear clipping returns corner indices, preserving independent face-varying data."""
    if len(points)==3: return [(0,1,2)]
    normal=[0.,0.,0.]
    for a,b in zip(points, points[1:]+points[:1]):
        normal[0]+=(a[1]-b[1])*(a[2]+b[2]);normal[1]+=(a[2]-b[2])*(a[0]+b[0]);normal[2]+=(a[0]-b[0])*(a[1]+b[1])
    axis=max(range(3),key=lambda i:abs(normal[i]));axes=[i for i in range(3) if i!=axis]
    xy=[(float(p[axes[0]]),float(p[axes[1]])) for p in points]
    area=sum(a[0]*b[1]-a[1]*b[0] for a,b in zip(xy,xy[1:]+xy[:1]));sign=1 if area>=0 else -1
    def edge(a,b,c): return (b[0]-a[0])*(c[1]-a[1])-(b[1]-a[1])*(c[0]-a[0])
    extent=max(max(p[i] for p in xy)-min(p[i] for p in xy) for i in range(2));eps=max(extent*extent*1e-12,1e-20)
    ring=list(range(len(points)));result=[]
    while len(ring)>3:
        found=False
        for i,b in enumerate(ring):
            a=ring[i-1];c=ring[(i+1)%len(ring)]
            if sign*edge(xy[a],xy[b],xy[c])<=eps: continue
            if any(all(sign*e>=-eps for e in (edge(xy[a],xy[b],xy[q]),edge(xy[b],xy[c],xy[q]),edge(xy[c],xy[a],xy[q]))) for q in ring if q not in (a,b,c)): continue
            result.append((a,b,c));ring.pop(i);found=True;break
        if not found:
            # Remove a redundant collinear corner, rather than fan-triangulating a concavity.
            for i,b in enumerate(ring):
                if abs(edge(xy[ring[i-1]],xy[b],xy[ring[(i+1)%len(ring)]]))<=eps:
                    ring.pop(i);found=True;break
            if not found: raise ValueError('Non-simple or degenerate polygon could not be triangulated')
    if len(ring)==3: result.append(tuple(ring))
    return result

