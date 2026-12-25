import math
from PIL import Image,ImageDraw
from g import G,H,put
W,HH=36,30; FL=27   # canvas, floor
K='1f1b28'
PAL={'hue':dict(b='86d28f',h='b9edb0',s='5fb072',d='3f8a58',y='fbf1c4',Y='e6d494'),
'boo':dict(b='e6e3ff',h='ffffff',s='c2bbf0',d='978dd6',y='f6f4ff',Y='d6d0f7'),
'tako':dict(b='f79ab2',h='ffc6d2',s='dd7391',d='b4506f',y='ffd7df',Y='f1a9ba'),
'mochi':dict(b='fbf6ee',h='ffffff',s='e2d6c8',d='bfae9d',y='ffffff',Y='efe6da')}
def blob(g,cx,cy,rx,ry,p,sq=2.6):
    f=lambda x,y,ox=0,oy=0,k=1:(abs((x-cx-ox)/(rx*k))**sq+abs((y-cy-oy)/(ry*k))**sq)<=1
    g.f(lambda x,y:f(x,y),p['s']); g.f(lambda x,y:f(x,y) and f(x,y,-1.1,-1.5,1.0),p['b'])
    g.f(lambda x,y:f(x,y) and ((x-cx+rx*.38)/(rx*.42))**2+((y-cy+ry*.66)/(ry*.16))**2<=1,p['h'])
def face(g,cx,cy,mood,dx=0,dy=0,gap=5):
    for m in (-1,1):
        x=cx+m*gap
        X=int(x-1)+dx; Y=int(cy)+dy
        if mood=='happy': g.d([(X-1,Y+1),(X,Y),(X+1,Y),(X+2,Y+1)],K)
        elif mood=='shut': g.d([(X-1,Y+1),(X,Y+2),(X+1,Y+2),(X+2,Y+1)],K)
        elif mood=='worry':
            g.d([(X,Y),(X+1,Y),(X,Y+1),(X+1,Y+1),(X,Y+2),(X+1,Y+2)],K); g.d([(X,Y)],'ffffff'); g.d([(X-1,Y-2),(X,Y-3),(X+1,Y-4)] if m<0 else [(X,Y-4),(X+1,Y-3),(X+2,Y-2)],K)
        else:
            g.d([(X+i,Y+j) for i in (0,1) for j in (0,1,2)],K); g.d([(X,Y)],'ffffff')
        c=x+m*2.6; g.d([(int(c)-(1 if m>0 else 0)+dx,Y+4),(int(c)+(0 if m>0 else 1)+dx,Y+4)],'ff9b96')
    M=int(cx)+dx; Y=int(cy)+dy+3
    if mood=='happy': g.d([(M-1,Y),(M,Y),(M-1,Y+1),(M,Y+1)],'a8475a')
    elif mood=='worry': g.d([(M-1,Y+1),(M,Y),(M+1,Y+1)],K)
    elif mood!='shut': g.d([(M-2,Y),(M-1,Y+1),(M,Y+1),(M+1,Y)],K)
def feet(g,p,xs,step=0):
    for i,x in enumerate(xs):
        up=1 if step and i%2==step%2 else 0
        g.r(x,FL-2-up,x+3,FL-1-up,p['d']); g.r(x,FL-1-up,x+4-.5,FL-up,p['s'])
def arm(g,p,a,b): g.line([a,b],1.35,1.35,p['s']); g.e(b[0],b[1],1.5,1.4,p['b'])
def base(who,mood='idle',dx=0,dy=0,tail=0,step=0,bob=0,arms=None):
    p=PAL[who]; g=G(W,HH); cx,cy=18,17+bob
    if who=='hue':
        pts=[(10,21),(6.5,22.2)]+[(4.6+(3.9*(1-k/26)+.2)*math.cos(1.57-k/26*9.5*(1-tail*.55)),18.4-(3.9*(1-k/26)+.2)*-math.sin(1.57-k/26*9.5*(1-tail*.55))) for k in range(27)]
        g.line(pts,1.35,.75,p['s']); g.line(pts[2:16],.5,.4,p['h'])
        feet(g,p,(11,16,21),step); blob(g,cx,cy,10,8.6,p)
        for k in range(4): g.e(11.6+k*2.5,8.9-(.9 if 0<k<3 else 0)+bob,1.0,1.5,p['d'])
        g.f(lambda x,y:abs((x-cx-1.5)/6.2)**2+abs((y-cy-6.2)/3.4)**2<=1,p['y'],[p['b'],p['s']]); g.f(lambda x,y:abs((x-cx-1.5)/6.2)**2+abs((y-cy-6.2)/3.4)**2<=1 and int(y)%2==0 and y>cy+4,p['Y'],[p['y']])
        for x,y in ((10,14),(9.5,17),(12,12)): g.e(x,y+bob,.9,.8,p['d'],[p['b'],p['s'],p['h']])
        fx=cx+1.5
        for m in (-1,1): g.e(fx+m*5,cy-3.6,3.5,3.4,p['h']); g.e(fx+m*5+.5,cy-3.1,3.1,3.0,p['b'])
        face(g,fx,cy-4.4,mood,dx,dy)
    if who=='boo':
        cy-=1; blob(g,cx,cy,9.6,9.2,p,2.3); g.r(cx-9.6,cy,cx+9.6,cy+7.2,p['b']); g.f(lambda x,y:x>cx+7 and cy-2<y<cy+7.2 and x<cx+9.6,p['s'])
        for k in range(4): g.e(cx-7.2+k*4.8,cy+7.4+(.8 if (k+step)%2 else 0),2.4,2.6,p['b'] if k<3 else p['s'])
        g.f(lambda x,y:y>cy+6.2,p['s'],[p['b']]); 
        g.line([(cx+4,cy-8.6),(cx+6,cy-11),(cx+8.4,cy-10)],1.1,.6,p['s'])
        face(g,cx,cy-2.4,mood,dx,dy)
    if who=='tako':
        for k in range(5):
            x=cx-9+k*4.5; w=math.sin(step*1.6+k*1.3)*.8; g.line([(cx+(x-cx)*.7,20),(x,24),(x+(x-cx)*.16+w,FL-1.1)],1.9,1.25,p['b'] if k%2 else p['s']); g.d([(int(x+(x-cx)*.1),24)],p['y'])
        cy-=2; blob(g,cx,cy,10,9.2,p,2.3)
        for x,y,r in ((24.6,8.2,1.1),(26,11,.8),(22.4,6.7,.7)): g.e(x,y+bob,r,r,p['d'],[p['b'],p['s'],p['h']])
        face(g,cx,cy-.8,mood,dx,dy)
    if who=='mochi':
        t=math.sin(tail*6)*1.5; g.line([(27,24),(31,23),(32.4,19+t),(31,16.6+t)],1.4,1.1,p['s']); g.e(31,16.6+t,1.2,1.2,p['d'])
        feet(g,p,(10.5,22),step); 
        for m in (-1,1):
            g.f(lambda x,y:abs(x-(cx+m*6.6))<(y-(3.6+bob))*.62 and y<12+bob,p['b'] if m<0 else p['s']); g.f(lambda x,y:abs(x-(cx+m*6.6))<(y-(6+bob))*.55 and y<10+bob,'ffb7b0')
        blob(g,cx,cy,10.6,8.4,p); g.e(cx+5.4,cy-5.4,3.2,2.4,p['Y'],[p['b'],p['h']])
        face(g,cx,cy-2.6,mood,dx,dy)
        for m in (-1,1): g.d([(int(cx+m*10.4),int(cy+1)),(int(cx+m*11.4),int(cy+1))],p['d'])
    g.p2=p; g.cx=cx+(1.5 if who=='hue' else 0); g.cy=cy; return g
def laptop(g,k=0):
    x,y=11,19; g.r(x,y,x+14,y+7,'3b3f4f'); g.r(x,y,x+14,y+.9,'565c72'); g.r(x-1,y+7,x+15,y+8,'6d7390')
    g.e(18,y+3.8,1.6,1.4,'f2808f')
    for m in (0,1): g.e(x+1.2+m*11.6,y+6.6-((k+m)%2),1.7,1.4,g.p2['b'])
def glasses(g,dx=0):
    cx=g.cx; Y=int(g.cy-(4.4 if g.p2 is PAL['hue'] else 2.4))+1
    for m in (-1,1):
        X=cx+m*5; g.f(lambda x,y: 5.2<=(x-X)**2+(y-Y-.4)**2<=11.5,'e9b44c')
    g.d([(int(cx)-1,Y),(int(cx),Y)],'e9b44c')
def book(g):
    g.r(10,21,18,27,'d9654f'); g.r(18,21,26,27,'c4543f'); g.r(11,20,17.6,25.6,'fff8e8'); g.r(18.4,20,25,25.6,'f0e6d0')
    for y in (21,23): g.r(12,y,16,y+.9,'c9bda5'); g.r(20,y,24,y+.9,'c9bda5')
    for x in (10,26): g.e(x,24.5,1.5,1.5,g.p2['b'])
def lens(g,s=0):
    x,y=30.6+s,19.5; g.line([(x-.8,y+3.6),(x-2,y+6.4)],1.0,1.0,'a8703f'); g.e(x,y,3.9,3.9,'e9b44c'); g.e(x,y,2.8,2.8,'c9ecf5'); g.d([(int(x)-2,int(y)-1),(int(x)-1,int(y)-2)],'ffffff'); g.e(x-2.2,y+5.6,1.7,1.5,g.p2['b'])
def phones(g):
    cx,cy=g.cx,g.cy; g.f(lambda x,y: 88<=(x-cx)**2+(y-cy+1)**2*1.15<=120 and y<cy-1,'3f4a78'); 
    for m in (-1,1): g.e(cx+m*10,cy-.4,1.9,3.1,'5a68a8'); g.e(cx+m*10-.4,cy-1,.9,1.9,'8796d6')
    for x,y in ((31,5),(33,9)): g.d([(x,y),(x,y+1),(x,y+2),(x-1,y+2),(x+1,y)],'ffd166')
def cap(g):
    cx,cy=g.cx,g.cy-8.2; g.f(lambda x,y: 0<y-(cy-6.2)<6.6 and abs(x-cx-(cy-y)*.45)<(y-(cy-6.2))*1.0+.4,'6f86d6'); g.f(lambda x,y: 0<y-(cy-6.2)<6.6 and abs(x-cx-(cy-y)*.45)<(y-(cy-6.2))*1.0+.4 and int(y+x*.5)%4==0,'93a7ee'); g.r(cx-7,cy-.4,cx+7,cy+1.6,'eef1ff'); g.e(cx+3.6,cy-6.2,1.6,1.5,'eef1ff')
    for i,(x,y) in enumerate(((29,7),(32,2))):
        z=2+i; g.d([(x+k,y) for k in range(z+1)]+[(x+z-k,y+k) for k in range(z+1)]+[(x+k,y+z) for k in range(z+1)],'aeb8e6')
def party(g):
    import random; r=random.Random(4)
    for _ in range(16):
        x,y=r.randrange(1,35),r.randrange(0,14)
        if (x,y) not in g.p: g.p[x,y]=r.choice(('ffd166','f2808f','8fd0ff','a8e6a1'))
    for m in (-1,1): arm(g,g.p2,(g.cx+m*9,g.cy+2),(g.cx+m*12.4,g.cy-3.4))
def drop(g,k=0): g.e(31,8.6+k,1.4,1.9,'8fd0ff'); g.d([(31,6+k),(30,8+k)],'d9f1ff')
def pose(who,n):
    if n=='idle': g=base(who); 
    if n=='type': g=base(who,'idle',0,1); laptop(g)
    if n=='read': g=base(who,'idle',0,1); glasses(g); book(g)
    if n=='test': g=base(who,'idle',1,0); lens(g)
    if n=='run': g=base(who,'happy',step=1); phones(g)
    if n=='pass': g=base(who,'happy',bob=-1); party(g)
    if n=='fail': g=base(who,'worry'); drop(g)
    if n=='sleep': g=base(who,'shut'); cap(g)
    return g
def frames(who):
    F={}
    F['idle']=[base(who),base(who,'shut'),base(who,dx=1),base(who,dx=-1)]
    F['walk']=[base(who,step=1,bob=-1),base(who,step=2)]
    def mk(f,*a): f(*a); return a[0]
    F['type']=[]; 
    for k in (0,1): g=base(who,'idle',0,1); laptop(g,k); F['type'].append(g)
    F['read']=[]
    for dx in (-1,0,1,0): g=base(who,'idle',dx,1); glasses(g); book(g); F['read'].append(g)
    F['test']=[]
    for q in (0,-1,0,1): g=base(who,'idle',1 if q>=0 else 0,0); lens(g,q); F['test'].append(g)
    F['run']=[]
    for k in (1,2): g=base(who,'happy',step=k,bob=-(k%2)); phones(g); F['run'].append(g)
    F['pass']=[]
    for b in (0,-2,-3,-2): g=base(who,'happy',bob=b); party(g); F['pass'].append(g)
    F['fail']=[]
    for k in (0,2,4): g=base(who,'worry'); drop(g,k); F['fail'].append(g)
    F['sleep']=[]
    for b in (0,1): g=base(who,'shut',bob=b); cap(g); F['sleep'].append(g)
    F['rewind']=[base(who,'idle',-1,0,tail=t,bob=0,step=k%2) for k,t in enumerate((0,.3,.6,.9,.6,.3))]
    return F
P=['idle','type','read','test','run','pass','fail','sleep']
if __name__=='__main__':
    z=5; im=Image.new('RGB',(8*37*z+20,4*31*z+20),H('16161a'))
    for j,w in enumerate(PAL):
        for i,n in enumerate(P): put(im,pose(w,n),10+i*37*z,10+j*31*z,z)
    im.save('d.png')
