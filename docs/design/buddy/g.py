import math
from PIL import Image,ImageDraw
def H(s): return tuple(int(s[i:i+2],16) for i in (0,2,4))
class G:
    def __init__(s,w=46,h=38): s.w,s.h=w,h; s.p={}
    def f(s,fn,c,only=None):
        for y in range(s.h):
            for x in range(s.w):
                if fn(x+.5,y+.5) and (only is None or s.p.get((x,y)) in only): s.p[x,y]=c
    def e(s,cx,cy,rx,ry,c,only=None,rot=0):
        a,b=math.cos(rot),math.sin(rot)
        s.f(lambda x,y:(((x-cx)*a+(y-cy)*b)/rx)**2+((-(x-cx)*b+(y-cy)*a)/ry)**2<=1,c,only)
    def line(s,pts,r0,r1,c,only=None):
        n=len(pts)-1
        for i in range(n):
            (x0,y0),(x1,y1)=pts[i],pts[i+1]
            for k in range(9):
                u=(i+k/8)/n; r=r0+(r1-r0)*u; X=x0+(x1-x0)*k/8; Y=y0+(y1-y0)*k/8
                s.f(lambda x,y:(x-X)**2+(y-Y)**2<=r*r,c,only)
    def r(s,x0,y0,x1,y1,c,only=None): s.f(lambda x,y:x0<=x<=x1 and y0<=y<=y1,c,only)
    def d(s,pts,c):
        for q in pts: s.p[q]=c
    def outline(s,c):
        add=[(x,y) for y in range(-1,s.h+1) for x in range(-1,s.w+1) if (x,y) not in s.p and any(q in s.p for q in ((x+1,y),(x-1,y),(x,y+1),(x,y-1)))]
        for q in add: s.p[q]=c
def eye(g,x,y,r,look=(0,0),w='ffffff',p='1c1a24'):
    g.e(x,y,r,r,w); g.e(x+look[0],y+look[1],r*.62,r*.62,p); g.d([(int(x+look[0]-r*.3),int(y+look[1]-r*.35))],'ffffff')
def chameleon(t=0,col=('7cc48a','a9e0a6','559b6c','f4e9b8'),look=(1,0),tongue=0,shut=False):
    b,h,s,belly=col; g=G(58,38); o='22312b'
    # spiral tail
    turns=1.9; pts=[]
    for k in range(60):
        u=k/59; a=math.pi*1.0-u*turns*2*math.pi+t; r=8.2*(1-u)+.9
        pts.append((11+r*math.cos(a)*1,24-r*math.sin(a)*1))
    pts=[(20,20),(17,17.5)]+[p for p in pts]
    g.line(pts,2.1,1.0,b)
    g.line(pts[6:],.55,.35,h)
    # body arched
    g.e(27,20,11,8.2,b); g.e(27,24,8.5,4.4,belly,[b]); g.e(26,14.6,7,2.2,h,[b])
    for k in range(5): g.e(19.5+k*3.6,12.6-(1.1 if 0<k<4 else 0),1.3,1.5,s)
    for k,x in enumerate((21,26,31)): g.e(x,19+k%2,1.5,1.5,s,[b,h])
    # head with casque
    g.e(39,16,8,6.6,b); g.f(lambda x,y: 5<y<16 and 32+ (16-y)*.15<x<32+ (y-5)*1.05,b); g.f(lambda x,y: 6.5<y<13 and 33.6<x<32.4+(y-5)*.62,h,[b])
    g.e(44,18.2,6.2,4.0,b); g.e(44,20,5.6,2.3,belly,[b])
    # smile
    g.d([(38,18),(39,19),(40,19),(41,19),(42,19),(43,19),(44,19),(45,19),(46,19),(47,18),(48,18)],o); g.d([(37,17),(36,17)],'f2a08c'); g.d([(48,16)],o)
    # legs
    for x,k in ((20,0),(33,1)): g.line([(x,25),(x-1.5+k,29),(x+.5+k,32)],2.0,1.6,s); g.e(x+2+k,32.6,2.8,1.2,s)
    g.line([(26,26),(27,30),(27,32)],1.7,1.4,b); g.e(28.6,32.6,2.4,1.1,b)
    # turret eye
    g.e(41,13,4.8,4.8,h); g.e(41,13,4.8,4.8,s,[]) 
    if shut: g.d([(38,13),(39,14),(40,14),(41,14),(42,14),(43,13)],o)
    else: eye(g,41.4,13,3.4,look)
    if tongue:
        L=int(tongue); g.d([(46+k,18+(1 if k>3 else 0)) for k in range(L)],'f2808f'); g.e(46+L,19,1.5,1.5,'f2808f')
    g.outline(o); return g
def moth(t=0,look=(0,0),shut=False):
    g=G(50,40); o='3a2b33'; w1,w2,w3='e9b9a0','f6dcc4','c98a7a'; f='fbf3e4'; fs='e3d2bd'
    fl=math.sin(t)*2
    for m in (1,-1):
        X=lambda x:25+m*x
        g.e(X(13+fl*.3),16-fl*.4,10,8.5,w1,rot=m*.45); g.e(X(10),27,7,6.4,w3,rot=-m*.5)
        g.e(X(14+fl*.3),15.5-fl*.4,6.2,5,w2,[w1],m*.45); g.e(X(14.5+fl*.3),15.5-fl*.4,2.9,2.9,'5d4a78',[w2]); g.e(X(14.5+fl*.3),15.5-fl*.4,1.3,1.3,'ffd98a',['5d4a78'])
        g.e(X(10.5),28,3.6,3.2,w1,[w3])
        an=[(X(2.5),11),(X(4),6.5),(X(7),3.2),(X(10.5),2)]; g.line(an,.8,.6,fs)
        for k in range(5): u=k/4; x=3.5+u*7; y=8-u*6; g.line([(X(x),y),(X(x+1.3),y+2.6)],.55,.5,fs)
    g.e(25,27,5.2,8.2,f); 
    for k in range(3): g.r(20,26+k*3,30,26.9+k*3,fs,[f])
    g.e(25,20.5,7.4,4.4,fs); g.e(25,19.7,7,4,f)
    for k in range(7): g.e(19+k*2,22.6,1.1,1.5,f)
    g.e(25,14.6,7.4,6.2,f)
    for m in (1,-1):
        if shut: g.d([(int(25+m*3.4+q),15) for q in (-1,0,1,)],o)
        else: eye(g,25+m*3.5,14.8,2.7,look,'2b2233','2b2233'); g.d([(int(25+m*3.5-1),13),(int(25+m*3.5),13)],'ffffff')
        g.d([(25+(5 if m>0 else -7),18),(25+(6 if m>0 else -6),18)],'f2a08c')
    g.d([(24,18),(25,18)],o)
    for m in (1,-1): g.line([(25+m*3,33.5),(25+m*3.4,36)],.9,.8,o)
    g.outline(o); return g
def diver(t=0,look=(0,0),shut=False):
    g=G(46,42); o='2b2a35'; br,bh,bs='e2a95c','f6cf8e','b47d3c'; su,sh='5b7fa8','7ea3c9'; gl='bfe6ee'
    g.line([(23,2),(24,-1),(27,-4)],1,1,'f2937f')
    g.e(23,30,9,7.5,su); g.e(21,28,5,4,sh,[su]); g.r(14,28.5,32,31,'3f5c80',[su,sh]); g.r(21,28.5,25,31,bh)
    arm=math.sin(t)*2
    g.line([(15,27),(10,30),(9,33+arm)],2.6,2.2,su); g.e(8.6,34+arm,2.5,2.2,bs)
    g.line([(31,27),(36,25),(38,20-arm)],2.6,2.2,su); g.e(38.4,18.6-arm,2.5,2.2,bs)
    for x in (18,28): g.line([(x,35),(x,38)],2.7,2.6,su); g.e(x+(1 if x>20 else -1),39,3.8,1.9,bs)
    g.e(23,24.6,9.4,2.8,bs); g.e(23,23.8,9,2.2,br)
    g.e(23,13.5,11.4,10.6,br); g.e(19.5,8.5,5.5,3.2,bh,[br]); g.e(27,20,8,3,bs,[br])
    g.e(23,14,8.6,7.6,bs); g.e(23,14,7.6,6.7,gl); g.f(lambda x,y: 0<(x+y-31)<2.6,'e4f7f9',[gl])
    for a in range(8): g.d([(int(23+10*math.cos(a*math.pi/4+.39)),int(13.5+9.2*math.sin(a*math.pi/4+.39)))],bh)
    g.e(11.5,14,1.9,2.8,bs); g.e(34.5,14,1.9,2.8,bs); g.r(20.5,1.6,25.5,4,bs)
    for m in (1,-1):
        if shut: g.d([(int(23+m*3+q),14) for q in (-1,0,1)],o)
        else: g.e(23+m*3.1+look[0],14+look[1],1.6,2.2,o); g.d([(int(23+m*3.1+look[0]-.6),12+int(look[1]))],'ffffff')
        g.d([(23+(4 if m>0 else -6),17),(23+(5 if m>0 else -5),17)],'f2a08c')
    g.d([(21,17),(22,18),(23,18),(24,17)],o)
    g.outline(o)
    for k,(x,y,r) in enumerate(((36,9,1.8),(40,5,1.2),(37,2,.8))): g.e(x,y-math.sin(t+k),r,r,'9fd3df')
    return g
def octo(t=0,look=(0,0),shut=False):
    g=G(50,38); o='34223f'; b,h,s='e58fa6','f7b9c4','bd6685'
    for k in range(6):
        m=-1 if k<3 else 1; j=k if k<3 else k-3
        x0=25+m*(3+j*3.6); w=math.sin(t+k*1.1)*1.4
        end=(25+m*(7+j*6.2),33-j*3.2+w)
        pts=[(x0,22),(x0+m*(1+j*1.6),28),(end[0]-m*1.5,34-j*2+w*.4),end,(end[0]+m*1.8,end[1]-2.2)]
        g.line(pts,2.7,1.2,s if j==1 else b)
    g.e(25,13.5,11.2,11.4,b); g.e(25,21,9,5,b); g.e(21,7,4.6,2.8,h,[b],-.4); g.e(30,21.5,8,3.2,s,[b])
    for x,y,r in ((31,6,1.5),(33.5,9.5,1),(28.6,4.6,.8)): g.e(x,y,r,r,s,[b])
    for m in (1,-1):
        if shut: g.d([(int(25+m*4.6+q),15) for q in (-2,-1,0,1)],o)
        else: eye(g,25+m*4.6,14.6,3.3,look)
        g.d([(25+(7 if m>0 else -9),19),(25+(8 if m>0 else -8),19)],'fbd0c0')
    g.d([(23,18),(24,19),(25,19),(26,18)],o)
    g.outline(o); return g
def put(im,g,ox,oy,z):
    d=ImageDraw.Draw(im)
    for (x,y),c in g.p.items(): d.rectangle([ox+x*z,oy+y*z,ox+(x+1)*z-1,oy+(y+1)*z-1],fill=H(c))
if __name__=='__main__':
    im=Image.new('RGB',(1500,1120),H('16161a')); z=9
    put(im,chameleon(0),60,40,z); put(im,moth(0),700,40,z)
    put(im,diver(0),60,470,z); put(im,octo(0),600,480,z)
    red=('e58a72','f6b79c','b95d50','f7e3c0'); blu=('7fb0e0','aed3f5','5580b5','f1ead0')
    put(im,chameleon(1.6,blu,(-1,0)),30,920,5); put(im,chameleon(0,red,(0,1)),330,920,5); put(im,chameleon(0,tongue=9),630,920,5); put(im,chameleon(3,shut=True),960,920,5)
    im.save('c.png')
