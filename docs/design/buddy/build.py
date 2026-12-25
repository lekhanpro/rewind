import math
from HersheyFonts import HersheyFonts
f=HersheyFonts(); f.load_default_font('scripts'); L=list(f.lines_for_text('rewind'))
S=[]
for a,b in L:
    if S and math.dist(S[-1][-1],a)<.6: S[-1].append(b)
    else: S.append([a,b])
S.sort(key=lambda q:min(p[0] for p in q))
xs=[p[0] for q in S for p in q]; ys=[p[1] for q in S for p in q]; k=640/(max(xs)-min(xs))
T=lambda p:((p[0]-min(xs))*k+20,(p[1]-min(ys))*k+16); d='';dot=None
for q in S:
    q=[T(p) for p in q]
    if max(math.dist(q[0],p) for p in q)<30: dot=q[0]; continue
    d+=f'M{q[0][0]:.1f} {q[0][1]:.1f}'
    for i in range(len(q)-1):
        p0,p1,p2,p3=q[max(i-1,0)],q[i],q[i+1],q[min(i+2,len(q)-1)]
        d+=f'C{p1[0]+(p2[0]-p0[0])/6:.1f} {p1[1]+(p2[1]-p0[1])/6:.1f} {p2[0]-(p3[0]-p1[0])/6:.1f} {p2[1]-(p3[1]-p1[1])/6:.1f} {p2[0]:.1f} {p2[1]:.1f}'
hh=(max(ys)-min(ys))*k+36
h=open('page.html').read().replace('__D__',d).replace('__H__',f'{hh:.0f}').replace('__DX__',f'{dot[0]:.0f}').replace('__DY__',f'{dot[1]+6:.0f}').replace('__PET__',open('pet.js').read())
open('index.html','w').write(h)
