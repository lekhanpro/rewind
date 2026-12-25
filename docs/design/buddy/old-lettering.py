import math
from PIL import Image,ImageDraw
from HersheyFonts import HersheyFonts
CW,CH=12,24
def hexc(s): return tuple(int(s[i:i+2],16) for i in (0,2,4))
BG=hexc('16161a')
# ---- sprites: letters -> colours. each char one pixel, two pixels per cell row
def body(w,h,r):
    g=[['.']*w for _ in range(h)]
    for y in range(h):
        for x in range(w):
            dx=max(r-x-.5,x+.5-(w-r),0); dy=max(r-y-.5,y+.5-(h-r),0)
            if dx*dx+dy*dy<=r*r: g[y][x]='b'
    return g
def big(t=0,mood='work',look=0):
    W,H=34,24; g=[['.']*W for _ in range(H)]
    b=body(30,19,4)
    for y,row in enumerate(b):
        for x,c in enumerate(row):
            if c=='b': g[y+1][x+2]='b' if y<16 else 's'
    for x in range(5,29): g[2][x]='h' if g[2][x]=='b' else g[2][x]
    # label strip
    for y in range(4,14):
        for x in range(5,29): g[y][x]='l'
    for x,y in ((5,4),(28,4),(5,13),(28,13)): g[y][x]='b'
    # reels
    for cx in (10.5,23.5):
        for y in range(H):
            for x in range(W):
                d=math.hypot(x+.5-cx,y+.5-9)
                if d<4.6: g[y][x]='e'
        if mood=='blink':
            for y in range(3,15):
                for x in range(int(cx-5),int(cx+5)):
                    if g[y][x]=='e': g[y][x]='l'
            for x in range(int(cx-3),int(cx+4)): g[9][x]='e'
            continue
        if mood=='happy':
            for y in range(3,15):
                for x in range(int(cx-5),int(cx+6)):
                    if 0<=x<W and g[y][x]=='e': g[y][x]='l'
            for dx in range(-4,5):
                y=9-round(3*(1-(dx/4)**2)) +1
                g[y][int(cx+dx)]='e'; g[y+1][int(cx+dx)]='e'
            continue
        for k in range(3):
            a=t+k*2*math.pi/3
            px,py=cx+2.5*math.cos(a),9+2.5*math.sin(a)
            for y in range(H):
                for x in range(W):
                    if math.hypot(x+.5-px,y+.5-py)<1.05: g[y][x]='w'
        g[8][int(cx+look)]='w' ; 
    # mouth
    for x in range(15,19): g[15][x]='e'
    g[14][14]='e'; g[14][19]='e'
    # cheeks
    for x in (6,7,26,27): g[15][x]='c'
    # feet
    for x0 in (8,22):
        for y in range(20,23):
            for x in range(x0,x0+4): g[y][x]='f'
        g[22][x0-1 if x0<15 else x0+4]='f'
    return g
def small(k=0,mood='work',step=0):
    s=["..bbbbbbbbbbbb..",".bbbbbbbbbbbbbb.",".blEEEllllEEElb.",".blEEEllllEEElb.",".blEEEllllEEElb.",".bbbbbbeebbbbbb.","..ssssssssssss..","...ff......ff..."]
    g=[list(r) for r in s]
    pos=[(0,0),(1,0),(2,0),(2,1),(2,2),(1,2),(0,2),(0,1)]
    for x0 in (3,10):
        for y in range(3):
            for x in range(3): g[2+y][x0+x]='e'
        if mood=='blink':
            for y in range(3):
                for x in range(3): g[2+y][x0+x]='l' if y!=1 else 'e'
        elif mood=='happy':
            for y in range(3):
                for x in range(3): g[2+y][x0+x]='l'
            g[3][x0]=g[3][x0+2]=g[2][x0+1]='e'
        else:
            for o in (0,4): x,y=pos[(k+o)%8]; g[2+y][x0+x]='w'
    if step%2: g[7]=list("....ff....ff....")
    return g
PAL={'butter':dict(b='f3d9a0',h='fbeac4',s='d9b877',l='fff6e2',e='2a2430',w='fff6e2',c='f2937f',f='b9925a'),
'sky':dict(b='8fb8f0',h='b9d4fa',s='6d97d6',l='eef5ff',e='1d2433',w='ffffff',c='f2a0a0',f='4f76b3'),
'lilac':dict(b='b9a5f0',h='d6c9fb',s='9681d3',l='f6f2ff',e='241f33',w='ffffff',c='f59bb0',f='7461b0'),
'mint':dict(b='8edcb8',h='baf0d5',s='67b993',l='f0fff8',e='1b2b25',w='ffffff',c='f59b8f',f='4b9474')}
def px(d,g,ox,oy,p):
    for y,row in enumerate(g):
        for x,c in enumerate(row):
            if c!='.': d.rectangle([ox+x*CW,oy+y*CH//2,ox+(x+1)*CW-1,oy+(y+1)*CH//2-1],fill=hexc(p[c]))
def script(text,cols,rows,frac=1,phase=0):
    f=HersheyFonts(); f.load_default_font('scripts')
    L=[]
    for (a,b) in f.lines_for_text(text): L.append((a,b))
    xs=[p[0] for l in L for p in l]; ys=[p[1] for l in L for p in l]
    sx=(cols*2-2)/(max(xs)-min(xs)); s=min(sx,(rows*4-4)/(max(ys)-min(ys)))
    tot=sum(math.dist(a,b) for a,b in L); acc=0; dots=set()
    for a,b in L:
        n=max(2,int(math.dist(a,b)*s*2))
        for i in range(n+1):
            if acc+math.dist(a,b)*i/n>tot*frac: return dots
            x=(a[0]+(b[0]-a[0])*i/n-min(xs))*s+1; y=(a[1]+(b[1]-a[1])*i/n-min(ys))*s+2
            y+=math.sin(x/16+phase)*.6
            for dx in (0,1): dots.add((round(x+dx),round(y)))
            dots.add((round(x),round(y)+1))
        acc+=math.dist(a,b)
    return dots
def braille(d,dots,ox,oy,col):
    for x,y in dots:
        cx,cy=x//2,y//4
        X=ox+cx*CW+CW*(.28+.46*(x%2)); Y=oy+cy*CH+CH*(.14+.24*(y%4)); d.ellipse([X-2.1,Y-2.1,X+2.1,Y+2.1],fill=hexc(col))
im=Image.new('RGB',(130*CW,64*CH),BG); d=ImageDraw.Draw(im)
for i,(n,p) in enumerate(PAL.items()):
    px(d,big(.4+i*.5),(2+i%4*32)*CW - (i*0),CH*1,p)
    for j,(m,k,st) in enumerate((('work',0,0),('work',1,1),('blink',0,0),('happy',0,0))):
        px(d,small(k,m,st),(3+i*32+(j%2)*15)*CW,CH*(15+(j//2)*5),p)
px(d,big(0,'happy'),2*CW,26*CH,PAL['butter']); px(d,big(0,'blink'),40*CW,26*CH,PAL['butter'])
px(d,big(.8),6*CW,44*CH,PAL['butter'])
braille(d,script('rewind',74,13),44*CW,44*CH,'f2937f')
im.save('m.png')
