"""Makes the pause menu's icon (icon_data.rs) from menu-icon.gray, icon.ps1's one-colour picture: the outline of every
part, joined into one closed line by bridges of no width, as the menu draws one filled shape.
menu-icon.py <menu-icon.gray> <icon_data.rs>"""
import sys,math
raw=open(sys.argv[1],'rb').read(); N=1280; K=20.0
on=lambda x,y: 0<=x<N and 0<=y<N and raw[y*N+x]>=128
# Walk the edges between filled and empty pixels, filled side on the right: outlines turn one way, holes the other.
nxt={}
for y in range(N):
    for x in range(N):
        if not on(x,y): continue
        if not on(x,y-1): nxt.setdefault((x,y),[]).append((x+1,y))
        if not on(x+1,y): nxt.setdefault((x+1,y),[]).append((x+1,y+1))
        if not on(x,y+1): nxt.setdefault((x+1,y+1),[]).append((x,y+1))
        if not on(x-1,y): nxt.setdefault((x,y+1),[]).append((x,y))
loops=[]
while nxt:
    a=next(iter(nxt)); loop=[a]; p=a
    while True:
        q=nxt[p].pop()
        if not nxt[p]: del nxt[p]
        if q==a: break
        loop.append(q); p=q
    loops.append(loop)
def area(l): return sum(l[i-1][0]*l[i][1]-l[i][0]*l[i-1][1] for i in range(len(l)))/2
loops=[l for l in loops if abs(area(l))>60]
def dist(p,a,b):
    dx,dy=b[0]-a[0],b[1]-a[1]; n=math.hypot(dx,dy)
    return math.hypot(p[0]-a[0],p[1]-a[1]) if n==0 else abs(dx*(a[1]-p[1])-dy*(a[0]-p[0]))/n
def simple(l,tol):
    keep=set(); stack=[(0,len(l)-1)]; keep|={0,len(l)-1}
    while stack:
        i,j=stack.pop(); best=0; at=-1
        for k in range(i+1,j):
            d=dist(l[k],l[i],l[j])
            if d>best: best,at=d,k
        if best>tol: keep.add(at); stack+=[(i,at),(at,j)]
    return [l[k] for k in sorted(keep)]
def closed(l,tol):
    far=max(range(len(l)),key=lambda k:math.hypot(l[k][0]-l[0][0],l[k][1]-l[0][1]))
    return simple(l[:far+1],tol)[:-1]+simple(l[far:]+[l[0]],tol)[:-1]
loops=sorted((closed(l,2.6) for l in loops),key=lambda l:-abs(area(l)))
path=loops.pop(0)
while loops:
    d,i,n,j=min((math.hypot(p[0]-q[0],p[1]-q[1]),i,n,j) for n,l in enumerate(loops) for j,q in enumerate(l) for i,p in enumerate(path))
    l=loops.pop(n); path=path[:i+1]+l[j:]+l[:j+1]+path[i:]
out='''// Upgrade GT(a)'s menu icon: two palms with "Up" between them. Made by engine/art/icon.ps1 and menu-icon.py; the parts
// are joined by lines of no width, so it is drawn filled.

pub const VIEWBOX_W: f32 = 64.0_f32;
pub const VIEWBOX_H: f32 = 64.0_f32;

pub const ICON_POLY: &[(f32, f32)] = &[
'''+''.join(f'    ({x/K:.2f}_f32, {y/K:.2f}_f32),\n' for x,y in path)+'];\n'
open(sys.argv[2],'w',encoding='utf-8',newline='\n').write(out); print(len(path),'points')
