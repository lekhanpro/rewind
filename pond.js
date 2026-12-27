// The koi pond of Rewind's home screen, drawn for a whole page: three koi seen from above, printed as dots on a grid of 200 by 100.
// It works beside the page, so that scrolling never waits for it. The water and what swims in it are two pictures, and the title stands
// between them. An original scene; the idea of printing one as dots was learned from ascii.rest (MIT).
const cl=v=>v<0?0:v>1?1:v,sm=(a,b,v)=>{const k=cl((v-a)/(b-a));return k*k*(3-2*k)},mix=(a,b,k)=>a+(b-a)*k,S=Math.sin,C=Math.cos,PI=Math.PI
const hash=(x,y)=>{let h=Math.imul(x|0,374761393)+Math.imul(y|0,668265263);h=Math.imul(h^(h>>>13),1274126177);return((h^(h>>>16))>>>0)/4294967296}
const noise=(x,y)=>{const i=Math.floor(x),j=Math.floor(y),f=x-i,g=y-j,u=f*f*(3-2*f),v=g*g*(3-2*g),a=hash(i,j),b=hash(i+1,j),c=hash(i,j+1),d=hash(i+1,j+1);return a+(b-a)*u+(c-a)*v+(a-b-c+d)*u*v}
const lut=(T,s)=>{if(s<=T[0][0])return T[0][1];for(let i=1;i<T.length;i++)if(s<=T[i][0]){const[a,p]=T[i-1],[b,q]=T[i],k=(s-a)/(b-a),o=T[Math.max(0,i-2)],n=T[Math.min(T.length-1,i+1)],m0=(q-o[1])/((b-o[0])||1)*(b-a),m1=(n[1]-p)/((n[0]-a)||1)*(b-a),k2=k*k,k3=k2*k;return p*(2*k3-3*k2+1)+m0*(k3-2*k2+k)+q*(3*k2-2*k3)+m1*(k3-k2)}return T[T.length-1][1]}
const W=200,H=100,SS=3,SW=W*SS,SH=H*SS,NN=SW*SH,N=W*H
const TH=false?{page:'#eef2e8',ground:'#8fc0b6',ink:'#12363a',dim:'#53665f',box:'#e0e8dc',acc:'#b0381a',logo:'#17505a',dot:'#d9482a',
  water:[['#2f6d72',4],['#4a898a',4],['#4a898a',3],['#6ba59f',3],['#6ba59f',2],['#a9d3c5',1],['#a9d3c5',2],['#c9e5d6',3],['#e4f3e2',3],['#fbfdf0',4]]}
 :{page:'#081214',ground:'#0a2126',ink:'#e6efe6',dim:'#7b908d',box:'#0e1d20',acc:'#ff7a4d',logo:'#e4f0e6',dot:'#ff6a3c',
  water:[['#0f3a40',1],['#0f3a40',2],['#14484d',2],['#14484d',3],['#1a5c5c',3],['#24756f',3],['#3a978a',3],['#66b7a2',3],['#a3d8bb',3],['#e2f4d8',4]]}
const WH=[false?'#6b98a4':'#a3b8b4',false?'#c2d6da':'#cdd9d1','#f1f3e6','#fffef6'],RD=['#a92c17','#dc4722','#fb6433','#ff9560'],GD=['#a86a17','#dc9a2a','#fdc452','#ffeaa4'],BK=['#060d13','#1b2f3a','#4f7582'],LF=false?['#2a6547','#40865c','#66ab70','#acd495']:['#143a2a','#225c3d','#3f8450','#8cc177'],PT=['#d17d90','#f0a9b0','#fcd9d4','#fffef6']
const r4=(a,s=4)=>a.map(c=>[c,s])
const MAT={1:{plate:false?'#a4c3c8':WH[0],ramp:r4(WH)},2:{plate:RD[0],ramp:r4(RD)},3:{plate:GD[0],ramp:r4(GD)},4:{plate:BK[0],ramp:[[BK[0],4],[BK[0],4],[BK[1],4],[BK[2],4],[WH[0],4]]},
 5:{plate:LF[0],ramp:r4(LF)},6:{plate:PT[0],ramp:r4(PT)},
 7:{ramp:false?[[WH[0],3],[WH[1],3],[WH[1],4],[WH[2],4],[WH[3],4]]:[['#66b7a2',2],[WH[0],3],[WH[1],3],[WH[2],4],[WH[3],4]]},                         // white veil
 8:{ramp:[[GD[0],3],[GD[1],3],[GD[2],3],[GD[2],4],[GD[3],4]]}}                                                                                       // gold veil
// ---------------------------------------------------------------- time
const LOOP=24
const glide=u=>{const r=.32;u=cl(u);const v=1/(1-r),f=x=>v*(x/2-r/(2*PI)*S(PI*x/r));return u<r?f(u):u>1-r?1-f(1-u):v*(u-r/2)}
const clock=t=>{t=((t%LOOP)+LOOP)%LOOP;return t<.6?0:t<12?glide((t-.6)/11.4):t<13.4?1:t<23.4?1-glide((t-13.4)/10):0}
// ---------------------------------------------------------------- koi
const cr=(a,b,c,d,t)=>.5*(2*b+(c-a)*t+(2*a-5*b+4*c-d)*t*t+(3*b-a-3*c+d)*t*t*t)
const mkPath=P=>{const X=[],Y=[],D=[0],n=P.length-1,g=j=>j<0?[2*P[0][0]-P[1][0],2*P[0][1]-P[1][1]]:j>n?[2*P[n][0]-P[n-1][0],2*P[n][1]-P[n-1][1]]:P[j]
 for(let i=0;i<n;i++)for(let k=0;k<40;k++){const t=k/40,q=[g(i-1),g(i),g(i+1),g(i+2)];X.push(cr(q[0][0],q[1][0],q[2][0],q[3][0],t));Y.push(cr(q[0][1],q[1][1],q[2][1],q[3][1],t))}
 for(let i=1;i<X.length;i++)D.push(D[i-1]+Math.hypot(X[i]-X[i-1],Y[i]-Y[i-1]))
 return d=>{let a=0,b=D.length-1;while(b-a>1){const m=(a+b)>>1;if(D[m]<=d)a=m;else b=m}const k=(d-D[a])/(D[b]-D[a]);return[mix(X[a],X[b],k),mix(Y[a],Y[b],k)]}}
const HALF=[[0,.046],[.025,.060],[.06,.073],[.12,.089],[.20,.106],[.30,.120],[.40,.119],[.52,.104],[.65,.080],[.78,.054],[.90,.036],[1,.030]]
const KOI=[
 {k:'gold',L:42,P:[[198,-3],[156,7],[120,15],[86,18.8],[58,20.8],[35,29],[19,46],[12,71],[8,95]],d0:126,d1:171,sh:[7,10],o:1.9},
 {k:'black',L:47,P:[[233,11],[208,35],[183,55],[159,70],[133,78.5],[107,80],[81,83],[53,93],[21,109]],d0:124,d1:162,sh:[7,11],o:.4},
 {k:'kohaku',L:58,P:[[-70,41.5],[-28,61.5],[10,71.5],[42,71.5],[70,62.5],[96,47.9],[124,39.7],[152,45],[176,59.5],[200,81.5]],d0:170,d1:225,sh:[8,13],o:0}]
// A little smaller and further apart than at home, so that the title can always be read.
KOI.forEach((f,i)=>{f.L*=[.88,.9,.84][i];const way=mkPath(f.P);f.at=d=>{const[x,y]=way(d);return[x,y+(tall?[-15,2,9]:[-3,5,11])[i]]}})
const blob=(s,n,cs,cn,rs,rn)=>1-Math.hypot((s-cs)/rs,(n-cn)/rn)
const wob=(s,n,a,b)=>.42*(noise(s*11+a,n*1.7+b)-.5)+.14*(noise(s*30+b,n*4+a)-.5)
const SKIN={
 kohaku:(s,n)=>Math.max(blob(s,n,.108,.05,.064,.74),blob(s,n,.345,-.35,.13,.95),blob(s,n,.435,.20,.075,.72),blob(s,n,.655,.30,.085,.85),blob(s,n,.72,-.10,.05,.7),blob(s,n,.90,0,.030,.8))+wob(s,n,3,9)>0?2:1,
 gold:()=>3,
 black:(s,n)=>Math.max(blob(s,n,.335,.42,.115,.80),blob(s,n,.625,-.30,.095,.85),blob(s,n,.70,.25,.045,.6),blob(s,n,.90,0,.040,1.5))+.8*wob(s,n,30,4)>0?1:4}
const mat=new Uint8Array(NN),lev=new Float32Array(NN),fa=new Float32Array(NN),fm=new Uint8Array(NN),shade=new Float32Array(N),tmp=new Float32Array(N),halo=new Float32Array(N),edge=new Uint8Array(N)
// one strip of skin or fin: a grid of points with two coordinates, painted by a function of those coordinates
const GX=new Float32Array(4000),GY=new Float32Array(4000)
const sheet=(nu,nv,pt,paint,sc=SS,w=SW,h=SH)=>{const m=nv+1;for(let i=0;i<=nu;i++)for(let j=0;j<=nv;j++){const p=pt(i/nu,j/nv);GX[i*m+j]=p[0]*sc;GY[i*m+j]=p[1]*sc}
 const tri=(a,b,c,ua,va,ub,vb,uc,vc)=>{const ax=GX[a],ay=GY[a],bx=GX[b],by=GY[b],cx=GX[c],cy=GY[c],D=(bx-ax)*(cy-ay)-(cx-ax)*(by-ay);if(Math.abs(D)<1e-7)return
  const x0=Math.max(0,Math.ceil(Math.min(ax,bx,cx)-.5)),x1=Math.min(w-1,Math.floor(Math.max(ax,bx,cx)-.5)),y0=Math.max(0,Math.ceil(Math.min(ay,by,cy)-.5)),y1=Math.min(h-1,Math.floor(Math.max(ay,by,cy)-.5))
  for(let y=y0;y<=y1;y++)for(let x=x0;x<=x1;x++){const X=x+.5-ax,Y=y+.5-ay,q=(X*(cy-ay)-(cx-ax)*Y)/D,r=((bx-ax)*Y-X*(by-ay))/D;if(q<-1e-4||r<-1e-4||q+r>1.0001)continue;paint(y*w+x,ua+(ub-ua)*q+(uc-ua)*r,va+(vb-va)*q+(vc-va)*r)}}
 for(let i=0;i<nu;i++)for(let j=0;j<nv;j++){const a=i*m+j,b=a+1,c=a+m,d=c+1,u0=i/nu,u1=(i+1)/nu,v0=j/nv,v1=(j+1)/nv;tri(a,c,b,u0,v0,u1,v0,u0,v1);tri(c,d,b,u1,v0,u1,v1,u0,v1)}}
const LX=-.55,LY=-.62,LZ=.56 // light, from the upper left
const pose=(f,p,sway)=>{const d=mix(f.d0,f.d1,p),L=f.L,ph=2*PI*d/(L*.62)+f.o
 const NT=200,TX=[],TY=[];for(let i=-3;i<=NT+3;i++){const a=f.at(d-i/100*L);TX.push(a[0]);TY.push(a[1])} // the path under the fish, once
 // the wave is born at the head and travels to the tail; past the body it goes on into the veil
 const wave=(s,lag)=>{const q=Math.min(s,1.30);return L*(.010+.020*s+.064*q*q)*S(ph-2*PI*.92*s-lag)}
 const fr=(s,lag=0)=>{const q=Math.max(0,Math.min(NT-1e-6,s*100)),i=Math.floor(q),k=q-i,j=i+3,x=mix(TX[j],TX[j+1],k),y=mix(TY[j],TY[j+1],k),tx=TX[j-2]-TX[j+3],ty=TY[j-2]-TY[j+3],l=Math.hypot(tx,ty)
  const o=wave(s,lag),g=(wave(s-.01,lag)-wave(s+.01,lag))/(.02*L),hx=tx/l,hy=ty/l,m=Math.hypot(1,g);return[x-hy*o,y+hx*o,(hx-hy*g)/m,(hy+hx*g)/m]} // place and heading; the right side is (-hy,hx)
 return{d,L,ph,fr,sway}}
const drawKoi=(f,p,sway,shadow)=>{const g=pose(f,p,sway),L=f.L,sk=SKIN[f.k]
 const out=shadow?(q=>(q[0]+=f.sh[0],q[1]+=f.sh[1],q)):(q=>q)
 const sh=k=>i=>{if(shade[i]<k)shade[i]=k},ar=shadow?[1,W,H]:[SS,SW,SH]
 const veil=alpha=>shadow?sh(.6):(i,u,v)=>{const a=alpha(u,v);if(a<=0||mat[i]&&a<.5)return;mat[i]=0;fa[i]=a;fm[i]=f.k=='gold'?8:7}
 const rays=(v,n)=>.5+.5*C(v*n*2*PI)
 // paired fins: root on the flank, a rounded fan of rays held out sideways and swept back by the water
 const fan=(s0,side,len,a0,a1,scull,n)=>{const[x,y,hx,hy]=g.fr(s0),w=lut(HALF,s0)*L*.78,rx=-hy*side,ry=hx*side
  sheet(12,16,(u,v)=>{const root=(v-.3)*.060*L,l=len*L*(1.06-.56*Math.pow(v,1.15)-.16*sm(.16,0,v)),a=mix(a0,a1,v)+scull+u*u*(.42+.10*v)+.09*S(u*3-g.ph*.5+side);return out([x+rx*(w+C(a)*l*u)-hx*(root+S(a)*l*u),y+ry*(w+C(a)*l*u)-hy*(root+S(a)*l*u)])},
   veil((u,v)=>(.44+.34*(1-u)+.22*rays(v,n)*(.35+.65*u)+.26*sm(.12,0,v))*sm(1.0,.93,u)),...ar)}
 const sc=.10*S(g.ph*.5+.6)+.05*sway
 fan(.55,1,.185,.60,1.32,sc*.6,3);fan(.55,-1,.185,.60,1.32,-sc*.6,3)
 fan(.245,1,.31,.16,1.18,sc,4);fan(.245,-1,.31,.16,1.18,-sc,4)
 // tail: one wide forked veil. Every ray follows the body's own path, the outer rays longest and latest, so it trails and folds
 sheet(24,28,(u,v)=>{const q=v*2-1,e=Math.abs(q),l=.33+.27*Math.pow(e,1.5)-.10*sm(.80,1,e),s=.975+l*u,[x,y,hx,hy]=g.fr(s,u*(.30+.40*e)+.20*u*q)
   const o=L*(.026*q*(1-u)+Math.pow(u,.8)*(.170*q+.030*S(q*5.2-g.ph+3.5*u)));return out([x-hy*o,y+hx*o])},
  veil((u,v)=>{const q=v*2-1,e=Math.abs(q),fold=C(q*5.2-g.ph+3.5*u);return(.40+.34*(1-u)+.24*rays(v+.02*u,5)*(.3+.7*u)-.16*fold*u+.20*sm(.90,1,e))*sm(1,.95,u)}),...ar)
 // body
 sheet(56,10,(u,v)=>{const s=u*u*(.0)+u,[x,y,hx,hy]=g.fr(s),n=v*2-1,w=lut(HALF,s)*L*Math.sqrt(cl(s/.045+.10)*cl((1-s)/.05+.08));return out([x-hy*n*w,y+hx*n*w])},
  shadow?sh(1):(i,s,v)=>{const n=v*2-1,z=Math.sqrt(Math.max(0,1-n*n)),[,,hx,hy]=FR[Math.min(63,s*64|0)],nx=-hy*n,ny=hx*n
   let m=sk(s,n),l=.30+.62*Math.max(0,nx*LX+ny*LY+z*LZ)+.10*z
   const hl=Math.pow(Math.max(0,nx*LX*.7+ny*LY*.7+z*.83),18);l+=.26*hl
   if(s>.20&&s<.95){const a=s*L*.62,b=n*3.1*(1-.35*s),e=((Math.floor(a)&1)?.5:0),sc=Math.hypot((a%1)-.15,((b+e)%1+1)%1-.5);l+=(f.k=='gold'?.17:.07)*(.42-sc)} // scales
   l-=.20*sm(.018,.0,Math.abs(s-.205-.030*(1-n*n)))*sm(.15,.5,Math.abs(n))                       // gill cover
   if(s<.19)l+=.05
   l-=.10*sm(.45,.85,Math.abs(n))*sm(.055,.0,Math.abs(s-.10))                                 // soft hollow of the cheek; the eyes are not seen from above
   if(m==4)l=.10+.80*Math.pow(cl(l-.34),1.1)+.30*hl+.42*sm(.72,.98,Math.abs(n))*sm(-.2,.5,nx*LX+ny*LY)+.46*sm(.26,.16,s)*Math.max(sm(.74,.95,Math.abs(n)),sm(.035,.0,s))*sm(.5,-.2,nx*LX+ny*LY)
   mat[i]=m;lev[i]=l;fa[i]=0},...ar)
 if(shadow)return
 // back fin, folded to one side by the swing of the body
 sheet(20,4,(u,v)=>{const s=.36+.36*u+.05*v,[x,y,hx,hy]=g.fr(s),lean=L*(.022+.030*S(g.ph-2*PI*.92*.6-.6)),o=lean*v*Math.pow(S(PI*Math.min(1,u*.86+.10)),.7);return[x-hy*o,y+hx*o]},
  (i,u,v)=>{if(mat[i]){lev[i]+=v<.30?-.16:.12;}})}
let FR=[]
// ---------------------------------------------------------------- pond floor: pale round stones, drawn once
const FW=W+16,FH=H+16,FLOOR=new Float32Array(FW*FH)
for(let y=0;y<FH;y++)for(let x=0;x<FW;x++){const wx=x+4*noise(x*.05,y*.05),wy=y+4*noise(x*.05+9,y*.05+4);let b=9,b2=9,id=0,ox=0,oy=0;const U=wx/15,V=wy/10.5,i=Math.floor(U),j=Math.floor(V)
 for(let q=-1;q<2;q++)for(let p=-1;p<2;p++){const cx=i+p+.18+.64*hash(i+p,j+q),cy=j+q+.18+.64*hash(i+p+77,j+q),d=Math.hypot(U-cx,V-cy);if(d<b){b2=b;b=d;id=hash(i+p+5,j+q+9);ox=U-cx;oy=V-cy}else if(d<b2)b2=d}
 const e=sm(.02,.34,b2-b);FLOOR[y*FW+x]=e*(.56+.42*(id-.4)+.34*(-ox*.7-oy*.9))-.05*(1-e)}
const floorAt=(x,y)=>{x+=8;y+=8;const i=Math.max(0,Math.min(FW-2,Math.floor(x))),j=Math.max(0,Math.min(FH-2,Math.floor(y))),f=x-i,g=y-j,k=j*FW+i;return mix(mix(FLOOR[k],FLOOR[k+1],f),mix(FLOOR[k+FW],FLOOR[k+FW+1],f),g)}
// light net: bright threads where two slow noises meet
const caus=(x,y,t)=>{const a=noise(x+t*.5,y-t*.22),b=noise(x*1.03+9.3-t*.35,y*1.03-4.1+a*.55+t*.3);return cl(1-Math.abs(a-b)*7.5)}
// ---------------------------------------------------------------- lotus
const PADS=[[186,13,18,2.5],[160,4,10.5,.9],[197,37,9,3.6],[7,95,14,5.4],[30,101,9,4.3]]
const drawPads=(p,sway)=>{for(const[cx0,cy0,r,an]of PADS){const cx=cx0+.5*S(p*5+an)+.25*sway,cy=cy0+.4*C(p*4+an*2),A=an+.03*S(p*6+an)
  for(let y=Math.max(0,Math.floor((cy-r-1)*SS));y<Math.min(SH,(cy+r+1)*SS);y++)for(let x=Math.max(0,Math.floor((cx-r-1)*SS));x<Math.min(SW,(cx+r+1)*SS);x++){const X=(x+.5)/SS-cx,Y=(y+.5)/SS-cy,d=Math.hypot(X,Y)/r;if(d>1.02)continue
   let a=Math.atan2(Y,X)-A;a=Math.atan2(S(a),C(a));const ed=1-.02*S(a*7+an);if(d>ed||Math.abs(a)<.19*(1-.35*d)&&d>.10)continue
   const k=(a/(2*PI)*11+11.5)%1,ve=Math.abs(k-.5)/11*2*PI*d*r;const li=(X*.6+Y*.7)/r;let l=.34-.26*sm(.05,.95,li);if(ve<.58&&d<.90&&d>.07)l+=.34*(1-.35*sm(-.2,.9,li));if(d<.075)l=.95;if(d*r>ed*r-1.05)l=li<.25?.68+.32*sm(.1,-.7,li):.40
   const i=y*SW+x;mat[i]=5;lev[i]=l;fa[i]=0}}
 // flower: three rings of cupped petals, cream at the heart and rose at the tips, seen a little from one side
 const fx=169+.4*S(p*5+2)+.2*sway,fy=23+.35*C(p*4+1);for(const[n,rr,ww,o,b,ox]of[[9,16.2,.27,.22,.62,0],[8,12.2,.30,.57,.84,-.4],[7,8.0,.36,.12,1.02,-.8]])for(let q=0;q<n;q++){const a=o+q/n*2*PI+.10*S(q*2.4+n),ca=C(a),sa=S(a),R=rr*(1+.06*S(q*3.7+n))*(1-.12*sa),X0=fx+ox,Y0=fy+ox*1.2
  for(let y=Math.max(0,Math.floor((Y0-R)*SS));y<(Y0+R)*SS;y++)for(let x=Math.floor((X0-R)*SS);x<Math.min(SW,(X0+R)*SS);x++){const X=(x+.5)/SS-X0,Y=(y+.5)/SS-Y0,u=(X*ca+Y*sa)/R,v=-X*sa+Y*ca;if(u<=0||u>=1)continue;const w=ww*R*1.95*Math.pow(u,.62)*Math.pow(1-u,.72);if(Math.abs(v)>w)continue
   const i=y*SW+x,ed=w-Math.abs(v),low=v*(-sa*.6+ca*.75)>0;mat[i]=6;fa[i]=0;lev[i]=ed<(low?.80:.25)?.02:b-.50*u*u+.16-.14*(ca*.6+sa*.7)+(Math.abs(v)<.4&&u<.8?.10:0)}}
 {const X0=fx-1,Y0=fy-1.2;for(let y=Math.floor((Y0-4)*SS);y<(Y0+4)*SS;y++)for(let x=Math.floor((X0-4)*SS);x<(X0+4)*SS;x++){const X=(x+.5)/SS-X0,Y=(y+.5)/SS-Y0,d=Math.hypot(X,Y);if(d<2.2){const i=y*SW+x;mat[i]=3;lev[i]=d<1.1?.98:.52-.10*(X+Y)/2;fa[i]=0}}}}
// ---------------------------------------------------------------- ripples: rings that open as time runs and close when it is rewound
const RIP=[[150,26,.10,1],[52,48,.52,1]]
const ring=(x,y,p)=>{let gx=0,gy=0;for(const[cx,cy,b,k]of RIP){const q=p-b;if(q<=0)continue;const dx=x-cx,dy=y-cy,r=Math.hypot(dx,dy)+1e-3,R=q*78,e=R-r;if(e<-3||e>17)continue;const a=k*sm(-3,1,e)*sm(17,4,e)*sm(80,25,R)*sm(0,4,R)*C(e*1.05);gx+=a*dx/r;gy+=a*dy/r}return[gx,gy]}
// ---------------------------------------------------------------- picture
const BAY=[0,8,2,10,12,4,14,6,3,11,1,9,15,7,13,5].map(v=>(v+.5)/16-.5)
const OUT={m:new Uint8Array(N),l:new Float32Array(N),c:new Float32Array(N),fm:new Uint8Array(N),fl:new Float32Array(N),w:new Float32Array(N)}
const blur=(a,r)=>{for(let k=0;k<2;k++){for(let y=0;y<H;y++)for(let x=0;x<W;x++){let s=0;for(let d=-r;d<=r;d++)s+=a[y*W+Math.max(0,Math.min(W-1,x+d))];tmp[y*W+x]=s/(2*r+1)}for(let y=0;y<H;y++)for(let x=0;x<W;x++){let s=0;for(let d=-r;d<=r;d++)s+=tmp[Math.max(0,Math.min(H-1,y+d))*W+x];a[y*W+x]=s/(2*r+1)}}}
const render=t=>{const p=clock(t),sway=S(2*PI*t/LOOP*3)
 mat.fill(0);fa.fill(0);fm.fill(0);shade.fill(0)
 for(const f of KOI)drawKoi(f,p,sway,true)
 for(const[cx,cy,r]of PADS)for(let y=0;y<H;y++)for(let x=0;x<W;x++)if(Math.hypot(x-cx-5,y-cy-7)<r)shade[y*W+x]=1
 blur(shade,1)
 for(const f of KOI){const g=pose(f,p,sway);FR=[];for(let i=0;i<64;i++)FR.push(g.fr((i+.5)/64));drawKoi(f,p,sway,false)}
 drawPads(p,sway)
 const cnt=new Uint8Array(10),sum=new Float32Array(10)
 for(let y=0;y<H;y++)for(let x=0;x<W;x++){const j=y*W+x;cnt.fill(0);sum.fill(0);let F=0,FM=0,tot=0
  for(let v=0;v<SS;v++)for(let u=0;u<SS;u++){const i=(y*SS+v)*SW+x*SS+u,m=mat[i];if(m){cnt[m]++;sum[m]+=lev[i];tot++}else if(fa[i]>0){F+=fa[i];FM=fm[i]}}
  let b=0;for(let m=1;m<7;m++)if(cnt[m]>cnt[b]||!b&&cnt[m])b=m
  OUT.m[j]=tot>=3?b:0;OUT.l[j]=b?sum[b]/cnt[b]:0;OUT.c[j]=tot/9;OUT.fm[j]=FM;OUT.fl[j]=F/9}
 // a lone cell that juts out of a colour patch joins the patch around it, so markings keep a clean outline
 for(let y=1;y<H-1;y++)for(let x=1;x<W-1;x++){const j=y*W+x,m=OUT.m[j];if(m!=1&&m!=2&&m!=4)continue;const q=k=>(OUT.m[j-1]==k)+(OUT.m[j+1]==k)+(OUT.m[j-W]==k)+(OUT.m[j+W]==k);if(q(m)>1)continue;for(const k of[1,2,4])if(k!=m&&q(k)>1){OUT.m[j]=k;if(m==4)OUT.l[j]=.75;else if(k==4)OUT.l[j]=.15;break}}
 // on pale water the fish need company: the water deepens by a tone around them, and every pale edge gets a thin cool contour
 if(false){for(let j=0;j<N;j++)halo[j]=OUT.m[j]>0&&OUT.m[j]<5||OUT.fl[j]>.14?1:0;for(let y=0;y<H;y++)for(let x=0;x<W;x++){const j=y*W+x,e=halo[j]?Math.min(x?halo[j-1]:1,x<W-1?halo[j+1]:1,y?halo[j-W]:1,y<H-1?halo[j+W]:1):1;edge[j]=e?0:1}blur(halo,4)}
 const ct=p*7+.25*sway
 for(let y=0;y<H;y++)for(let x=0;x<W;x++){const j=y*W+x,[rx,ry]=ring(x,y,p),wx=.9*S(y*.16+ct*.9)+.5*S(x*.11-ct*.7),wy=.7*S(x*.13+ct*.8)
  const n1=caus(x*.066+rx*.16+3,y*.088+ry*.16+5,ct*.35),n2=caus(x*.115+rx*.2+31,y*.15+ry*.2+17,ct*.5),net=n1*n1*.75+n2*n2*.30,pool=Math.exp(-(((x-92)/104)**2)-(((y-44)/62)**2))
  let l=.22+.27*pool+.47*floorAt(x+wx+rx*2.2,y+wy+ry*2.2)*(.52+.48*pool);l+=.62*net*(.40+.60*pool)*(1-.65*l)
  l*=1-(false?.86:.70)*shade[j];if(false){l=(l-.45)*1.22+.40;l=(l>.66?.66+(l-.66)*.6:l)-.27*halo[j]};l+=-(rx*LX+ry*LY)*.34;OUT.w[j]=l}}
// ---------------------------------------------------------------- printing: every dot is a small stamp, made once
let water,fish,wc,fc,VW=0,VH=0,DPR=1,cell=9,tall=false,ox=0,oy=0,WI=null,FI=null,stamps=new Map()
const hex=h=>[1,3,5].map(i=>parseInt(h.slice(i,i+2),16))
const stamp=(ink,size,under)=>{const key=ink+size+(under||'');let s=stamps.get(key);if(s)return s
 s=new Uint32Array(cell*cell);const a=hex(ink),u=under?hex(under):null,r=[0,.19,.29,.39,.50][size]*cell,m=(cell-1)/2
 for(let y=0;y<cell;y++)for(let x=0;x<cell;x++){const k=cl(r+.5-Math.hypot(x-m,y-m)),q=u?a.map((v,i)=>v*k+u[i]*(1-k)):a;s[y*cell+x]=((u?255:Math.round(255*k))<<24|Math.round(q[2])<<16|Math.round(q[1])<<8|Math.round(q[0]))>>>0}
 stamps.set(key,s);return s}
const press=(img,w,h,gx,gy,s)=>{const X=(tall?gy:gx)*cell-ox,Y=(tall?gx:gy)*cell-oy;if(X<=-cell||Y<=-cell||X>=w||Y>=h)return
 for(let y=0;y<cell;y++){const py=Y+y;if(py<0||py>=h)continue;const o=py*w;for(let x=0;x<cell;x++){const px=X+x;if(px>=0&&px<w)img[o+px]=s[y*cell+x]}}}
const fit=()=>{const w=Math.round(VW*DPR),h=Math.round(VH*DPR);tall=h>w;const a=tall?H:W,b=tall?W:H;cell=Math.max(3,Math.ceil(Math.max(w/a,h/b)));ox=Math.round((a*cell-w)/2);oy=Math.round((b*cell-h)/2)
 for(const c of[water,fish]){c.width=w;c.height=h}WI=wc.createImageData(w,h);FI=fc.createImageData(w,h);stamps=new Map()}
const own=[] // rings of the visitor: place and age
const print=t=>{for(let i=own.length;i--;)if(own[i][2]>1.15||own[i][2]<0)own.splice(i,1)
 RIP.length=2;const p0=clock(t);for(const[x,y,a]of own)RIP.push([x,y,p0-a,1.3])
 render(t);const w=water.width,h=water.height,A=new Uint32Array(WI.data.buffer),B=new Uint32Array(FI.data.buffer),D=TH.water,n=D.length;B.fill(0)
 for(let y=0;y<H;y++)for(let x=0;x<W;x++){const j=y*W+x,b=BAY[(y&3)*4+(x&3)],l=OUT.w[j]*.80-.05,e=D[Math.max(0,Math.min(n-1,Math.round(l*(n-1)+b*.62)))];press(A,w,h,x,y,stamp(e[0],e[1],TH.ground))
  const m=OUT.m[j];if(m){const R=MAT[m].ramp,k=R[Math.max(0,Math.min(R.length-1,Math.round(OUT.l[j]*(R.length-1)+b*(m>4?.5:.8))))];press(B,w,h,x,y,stamp(k[0],OUT.c[j]<.5?3:k[1],OUT.c[j]<.5?null:MAT[m].plate))}
  else if(OUT.fl[j]>.14+.10*b){const R=MAT[OUT.fm[j]].ramp,k=R[Math.max(0,Math.min(R.length-1,Math.round((OUT.fl[j]*1.12-.1)*(R.length-1)+b*.55)))];press(B,w,h,x,y,stamp(k[0],k[1]))}}
 wc.putImageData(WI,0,0);fc.putImageData(FI,0,0)}
let t=1.2,vel=1,want=1,awake=false,last=0,still=false,timer=0
const loop=()=>{timer=0;if(!awake||!VW)return;const n=performance.now(),dt=Math.min(.12,(n-last)/1000);last=n;vel+=(want-vel)*Math.min(1,dt*5);want+=(1-want)*Math.min(1,dt*2.2);t+=dt*vel*.8;for(const r of own)r[2]+=dt*.10*Math.max(-2,Math.min(2,vel))
 print(t);const cost=performance.now()-n;timer=setTimeout(loop,Math.max(8,Math.min(160,Math.max(40-cost,cost*.6))))}
const go=()=>{if(awake&&!timer&&!still){last=performance.now();loop()}}
onmessage=({data:m})=>{if(m.water){water=m.water;fish=m.fish;wc=water.getContext('2d',{alpha:false});fc=fish.getContext('2d');still=m.still}
 if(m.size){[VW,VH,DPR]=m.size;fit();print(t);postMessage('there')}
 if(m.awake!=null){awake=m.awake;go()}
 if(m.push!=null)want=m.push
 if(m.drop){const[x,y]=m.drop,a=(x*DPR+ox)/cell,b=(y*DPR+oy)/cell;own.push(tall?[b,a,.001]:[a,b,.001]);if(own.length>6)own.shift()}}
