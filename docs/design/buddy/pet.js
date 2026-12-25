// Hue. A 30x24 grid of flat pixels; every act is a function of time, so it can be ported as is.
const PW=30,PH=24,FLOOR=22,C={b:'#5ecfa0',d:'#3fa67d',l:'#8fe6c0',k:'#17241f',r:'#ff7f7a',y:'#ffd166',w:'#ffffff',g:'#4a5166',G:'#2f3546',s:'#8fd0ff',p:'#b9a5f0',o:'#c98d4f'}
const MIX={pass:'#7fe08a',fail:'#e58a72'}
function pet(act,t){
  const P=new Map(),px=(x,y,c)=>{x=Math.round(x);y=Math.round(y);if(x>=0&&y>=0&&x<PW&&y<PH)P.set(x+y*PW,C[c]||c)},rc=(x,y,w,h,c)=>{for(let j=0;j<h;j++)for(let i=0;i<w;i++)px(x+i,y+j,c)}
  const S=Math.sin,step=(f,n)=>Math.floor(t*f)%n,on=(f,a,b)=>t*f%1>=a&&t*f%1<b
  let X=8,Y=11,H=8,look=0,up=0,eyes=on(.31,.4,.43)||on(.47,.7,.72)?'shut':'open',legs=0,armL=0,armR=0,tail=0,body='b',sq=0
  if(act=='idle'){sq=step(1.1,2);look=on(.13,.3,.45)?1:on(.13,.6,.72)?-1:0;tail=step(1.6,2)}
  if(act=='walk'||act=='rewind'){legs=1+step(7,2);Y-=step(7,2);look=act=='walk'?1:-1;tail=act=='rewind'?step(9,4):step(4,2)}
  if(act=='wave'){armR=2+step(6,2);eyes=on(.5,.3,.8)?'happy':eyes}
  if(act=='type'){look=0;up=-1;armL=armR=9}
  if(act=='read'){look=[-1,0,1,1][step(2.2,4)];up=-1;armL=armR=9}
  if(act=='think'){look=1;up=1;tail=step(2,2)}
  if(act=='test'){look=[1,1,0,1][step(1.8,4)]}
  if(act=='run'){Y-=step(5,2);legs=1+step(5,2);eyes='happy';tail=step(5,2)}
  if(act=='coffee'){const u=t*.4%1;armR=9;eyes=u>.45&&u<.8?'shut':'open'}
  if(act=='pass'){const u=t*1.5%1;Y-=Math.round(Math.max(0,S(u*Math.PI))*5);sq=u<.1||u>.92?1:0;armL=armR=2+step(8,2);eyes='happy';legs=u>.12&&u<.88?3:0}
  if(act=='fail'){eyes='sad';sq=1;look=step(1.2,4)==1?-1:step(1.2,4)==3?1:0}
  if(act=='sleep'){eyes='shut';sq=1+step(.8,2);}
  if(act=='ask'){armR=9;eyes=eyes;legs=step(2.4,2)?4:0}
  if(act=='bug'){const u=t*.45%1;look=1;up=u<.5?1:0;if(u>.66)eyes='happy'}
  if(act=='block'){eyes='sad'}
  Y+=sq;H-=sq
  const F=Y+H                                             // underside
  // tail, behind the body: four frames of a curl
  const T=[[[7,-1],[6,-1],[5,-2],[4,-3],[4,-4],[5,-5],[6,-5],[6,-4]],[[7,-1],[6,-1],[5,-1],[4,-2],[3,-3],[3,-4],[4,-5],[5,-5],[5,-4]],[[7,-1],[6,0],[5,0],[4,-1],[3,-2],[3,-3],[4,-4],[5,-3]],[[7,-1],[6,-1],[5,-1],[4,-1],[4,-2],[4,-3],[5,-3]]][tail%4]
  for(const[a,b]of T)px(a,F+b,'d')
  // legs
  const L=[9,12,17,20];L.forEach((x,i)=>{const lift=legs==1?i%2:legs==2?(i+1)%2:0;const len=legs==3?1:FLOOR-F-lift;rc(x,F,2,Math.max(1,len),'d');if(legs==4&&i==3)rc(x,F,2,1,'d')})
  // body, square with clipped corners, one light row, one dark row
  rc(X,Y,15,H,body);for(const[a,b]of[[X,Y],[X+14,Y]])P.delete(a+b*PW);rc(X+1,Y,13,1,'l');rc(X,F-1,15,1,'d')
  // crest: three steps, its own silhouette
  rc(X+4,Y-1,2,1,'d');rc(X+7,Y-2,2,2,'d');rc(X+10,Y-1,2,1,'d')
  // arms
  const arm=(s,a)=>{const x=s<0?X-2:X+15;if(a==0)rc(x,Y+4,2,2,'b');if(a==2){rc(x,Y+2,2,2,'b');rc(x+(s<0?-1:1),Y,2,2,'b')}if(a==3){rc(x,Y+3,2,2,'b');rc(x+(s<0?-1:1),Y+1,2,2,'b')}}
  if(!(act=='sleep')){arm(-1,armL);arm(1,armR)}
  // face
  const ex=[X+3+look,X+10+look],ey=Y+2-(up>0?1:0)+(up<0?1:0)
  for(const x of ex){if(eyes=='open')rc(x,ey,2,3,'k');if(eyes=='shut')rc(x,ey+1,2,1,'k');if(eyes=='happy'){px(x-1,ey+1,'k');px(x,ey,'k');px(x+1,ey,'k');px(x+2,ey+1,'k')}if(eyes=='sad'){rc(x,ey+1,2,2,'k')}}
  if(eyes=='sad'){px(ex[0],ey-1,'k');px(ex[0]+1,ey-2,'k');px(ex[1],ey-2,'k');px(ex[1]+1,ey-1,'k')}
  // props
  if(act=='type'){const k=step(8,2);rc(9,Y+5,13,6,'G');rc(9,Y+5,13,1,'g');rc(15,Y+7,1,2,'l');px(14,Y+8,'l');px(16,Y+7,'l');rc(8,FLOOR-1,15,1,'g');rc(7,FLOOR-3-k,3,2,'b');rc(21,FLOOR-4+k,3,2,'b')}
  if(act=='read'){rc(8,Y+5,7,6,'w');rc(16,Y+5,7,6,'w');rc(15,Y+5,1,6,'o');rc(8,FLOOR-1,15,1,'r');for(const y of[1,3])for(const x of[9,17])rc(x,Y+5+y,x==9&&y==1+2*(step(.6,2))?4:5,1,'#b9c0cc');for(const x of ex){for(const[a,b]of[[-1,0],[-1,1],[-1,2],[0,-1],[1,-1],[2,0],[2,1],[2,2],[0,3],[1,3]])px(x+a,ey+b,'y')}rc(ex[0]+3,ey+1,ex[1]-ex[0]-4,1,'y');rc(6,FLOOR-4,2,2,'b');rc(23,FLOOR-4,2,2,'b')}
  if(act=='think'){const n=step(2,4);for(let i=0;i<n;i++)rc(24+i*2,Y-3-i*2,i==2?3:i+1,i==2?3:i+1,'w')}
  if(act=='test'){const s=Math.round(S(t*2.4)*2),x=22+s,y=Y+1;rc(x,y,5,1,'y');rc(x,y+6,5,1,'y');rc(x-1,y+1,1,5,'y');rc(x+5,y+1,1,5,'y');rc(x,y+1,5,5,'#c9f0ff');px(x+1,y+2,'w');px(x+2,y+2,'w');px(x+1,y+3,'w');rc(x+2,y+7,1,3,'o');rc(x+1,y+8,2,2,'b')}
  if(act=='run'){rc(X+1,Y-1,13,1,'g');rc(X-1,Y,2,1,'g');rc(X+14,Y,2,1,'g');rc(X-2,Y+1,2,4,'r');rc(X+15,Y+1,2,4,'r');for(const i of[0,1]){const u=(t*.8+i*.5)%1,x=25+i*2+S(u*6),y=8-u*7;rc(x,y,1,3,'y');rc(x-1,y+2,1,1,'y');px(x+1,y,'y')}}
  if(act=='coffee'){const u=t*.4%1,lift=u>.4&&u<.85?3:0;rc(22,Y+4-lift,4,4,'w');rc(26,Y+5-lift,1,2,'w');rc(22,Y+4-lift,4,1,'o');rc(21,Y+5-lift,2,2,'b');if(!lift)for(const i of[0,1])px(23+i*2+(step(3,2)?0:1)-1,Y+1-step(2,3)+i,'#c9ced9')}
  if(act=='pass'){for(let i=0;i<18;i++){const u=(t*.7+i*.137)%1,x=(i*7.3+3)%PW,y=u*18-1;if(!P.has(Math.round(x)+Math.round(y)*PW))px(x+S(t*3+i),y,['y','r','s','p'][i%4])}}
  if(act=='fail'){const u=t*.8%1;rc(24,Y-1+u*6,1,2,'s');px(24,Y-2+u*6,'w')}
  if(act=='sleep'){rc(X+2,Y-1,11,1,'w');rc(X+4,Y-3,8,2,'p');rc(X+7,Y-4,7,2,'p');rc(X+13,Y-4,2,2,'w');for(let i=0;i<2;i++){const u=(t*.35+i*.5)%1,x=24+u*4,y=9-u*8,z=u>.5?3:2;for(let k=0;k<=z;k++){px(x+k,y,'w');px(x+z-k,y+k,'w');px(x+k,y+z,'w')}}}
  if(act=='ask'){rc(22,Y-5,8,7,'w');rc(25,Y+2,1,7,'o');rc(24,Y+5,2,2,'b');rc(25,Y-4,2,1,'r');rc(27,Y-3,1,1,'r');rc(26,Y-2,1,1,'r');rc(26,Y,1,1,'r')}
  if(act=='bug'){const u=t*.45%1,bx=27+Math.round(S(t*9)),by=6+Math.round(S(t*5)*1.5);if(u<.58){rc(bx,by,2,2,'y');px(bx-1,by-1+step(14,2),'w');px(bx+2,by-1+step(14,2),'w')}if(u>.5&&u<.64){const r=u<.57?(u-.5)/.07:(.64-u)/.07,x0=X+13,y0=Y+5,n=Math.round(14*r);for(let i=0;i<n;i++)px(x0+i*.95,y0-i*.55,'r')}}
  if(act=='block'){rc(X+2,Y-3,11,3,'y');rc(X,Y-1,15,1,'y');rc(X+6,Y-4,3,4,'#ffe29a');rc(24,Y+1,5,5,'r');rc(25,Y+3,3,1,'w');rc(26,Y+6,1,5,'o');rc(24,Y+5,2,2,'b')}
  return P
}
const ACTS={idle:'Waiting',walk:'Walking',wave:'Hello',think:'Thinking',read:'Reading',type:'Editing',run:'Running a command',test:'Testing',pass:'Tests passed',fail:'Tests failed',rewind:'Rewinding',bug:'Catching a bug',ask:'Asking you',block:'Sandbox said no',coffee:'Long wait',sleep:'Asleep'}
if(typeof module!='undefined')module.exports={pet,ACTS,PW,PH}
