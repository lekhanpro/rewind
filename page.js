// Everything that moves on the page. A scene only works while it is on the screen.
'use strict'
const $=i=>document.getElementById(i),all=(s,o=document)=>[...o.querySelectorAll(s)]
const cl=(v,a=0,b=1)=>v<a?a:v>b?b:v,mix=(a,b,k)=>a+(b-a)*k,sm=(a,b,v)=>{const k=cl((v-a)/(b-a));return k*k*(3-2*k)},part=(a,b,v)=>cl((v-a)/(b-a))
const still=document.documentElement.classList.contains('flat'),dpr=()=>Math.min(2,devicePixelRatio||1)
// Scenes: `tick(now, dt)` runs on every frame while the scene can be seen, and the loop sleeps when none does.
const live=new Set(),scenes=new Map();let busy=false,last=0
const frame=n=>{const dt=Math.min(.1,(n-last)/1000);last=n;for(const s of live)s.tick(n/1000,dt);if(live.size&&!still)requestAnimationFrame(frame);else busy=false}
const run=()=>{if(!busy){busy=true;last=performance.now();requestAnimationFrame(frame)}}
const seen=new IntersectionObserver(es=>{for(const e of es){const s=scenes.get(e.target);if(e.isIntersecting){live.add(s);s.on&&s.on(true);run()}else{live.delete(s);s.on&&s.on(false)}}},{rootMargin:'60px'})
const scene=(el,s)=>{scenes.set(el,s);seen.observe(el)}
const sized=(c,f)=>new ResizeObserver(()=>{const k=dpr();c.width=Math.round(c.clientWidth*k);c.height=Math.round(c.clientHeight*k);f&&f();if(still)run()}).observe(c)

// ---------------------------------------------------------------- the pond, drawn by a worker, so that it never holds up the page
{const top=$('top'),w=$('water'),f=$('fish')
 if(w.transferControlToOffscreen&&window.Worker)try{
  const pond=new Worker('pond.js'),a=w.transferControlToOffscreen(),b=f.transferControlToOffscreen();w.style.opacity=f.style.opacity=0
  pond.onmessage=()=>{w.style.opacity=f.style.opacity=1};pond.postMessage({water:a,fish:b,still},[a,b])
  const fit=()=>pond.postMessage({size:[top.clientWidth,top.clientHeight,Math.min(1.5,devicePixelRatio||1)]});let q;new ResizeObserver(()=>{clearTimeout(q);q=setTimeout(fit,60)}).observe(top)
  let y=scrollY,seenNow=false
  scene(top,{on:v=>{seenNow=v;pond.postMessage({awake:v&&!document.hidden})},tick:(n,dt)=>{const d=scrollY-y;y=scrollY;if(d&&dt)pond.postMessage({push:cl(1+d/dt/420,-3.2,4)})}})
  document.addEventListener('visibilitychange',()=>pond.postMessage({awake:seenNow&&!document.hidden}))
  let gone=0;const drop=e=>{const r=top.getBoundingClientRect();pond.postMessage({drop:[e.clientX-r.left,e.clientY-r.top]})}
  top.addEventListener('pointerdown',drop);top.addEventListener('pointermove',e=>{if(e.pointerType=='mouse'&&e.timeStamp-gone>420){gone=e.timeStamp;drop(e)}})
 }catch{}}

// ---------------------------------------------------------------- companions: the frames of the program, one PNG each
const PETS=['hue','mochi','biscuit','pip','tako','axo','boo'],crew=fetch('crew/crew.json').then(r=>r.json()),pics={}
const picture=id=>pics[id]||(pics[id]=new Promise((ok,no)=>{const i=new Image();i.onload=()=>ok(i);i.onerror=no;i.src=`crew/${id}.png`}))
class Pet{constructor(c,id){this.g=c.getContext('2d');this.act='idle';this.since=0;this.n=-1;this.id=id;Promise.all([crew,picture(id)]).then(([m,i])=>{this.m=m;this.i=i;this.draw(0);run()})}
 set(act,now){if(act!=this.act){this.act=act;this.since=now}}
 // `at` in seconds, or the time since the act began.
 draw(now,at=now-this.since){const m=this.m;if(!m)return;const l=m[this.id][this.act],n=l[Math.floor((at%(l.length/m.fps)+l.length/m.fps)*m.fps)%l.length];if(n==this.n)return;this.n=n;this.g.clearRect(0,0,m.w,m.h);this.g.drawImage(this.i,n%m.columns*m.w,Math.floor(n/m.columns)*m.h,m.w,m.h,0,0,m.w,m.h)}}

// ---------------------------------------------------------------- time
{const box=$('time'),pin=box.firstElementChild,story=all('.story li'),wrong=$('wrong'),right=$('right'),lines=$('lines'),ruler=$('ruler'),head=$('head'),ride=head.firstElementChild,pip=new Pet(ride.firstElementChild,'pip'),grab=ride.lastElementChild
 const code=all('#code .ln').map(l=>({l,i:l.firstElementChild,b:l.lastElementChild,was:''})),verdict=$('verdict'),label=$('now')
 const THRESHOLDS='TIERS = [(5, 5), (10, 10), (25, 20)]',LOWERED='TIERS = [(4, 5), (9, 10), (24, 20)]',MORE='        if quantity > minimum:',LEAST='        if quantity >= minimum:'
 // What the tape leaves in the air when it runs back.
 const streaks=Array.from({length:26},(_,n)=>{const r=k=>{const v=Math.sin(n*127.1+k*311.7)*43758.5453;return v-Math.floor(v)},i=document.createElement('i'),w=180+r(1)*900;i.style.cssText=`top:${(n+r(2)*.8)/26*100}%;width:${w}px;height:${3+r(3)**3*26}px;background:${['#fff','#fff','#ff5a3d','#8ed3b1'][r(4)*4|0]}`;lines.append(i);return{i,w,o:.55+r(5)*.45,x:r(6),v:.45+r(7)*1.5}})
 // Steps of the first attempt on the tape, and of the second, which leaves it at step 2.
 const ONE=['start','you ask','it reads','it edits','it tests'],TWO=[,,,innerWidth<700?'again':'you ask again','it edits','it tests']
 const STEPS=5.35
 // Where the tape stands at p: on which attempt, and at which step.
 const at=p=>p<.40?[0,mix(0,4,part(.02,.40,p))]:p<.50?[0,4]:p<.68?[0,mix(4,2,part(.50,.68,p))]:p<.71?[0,2]:[1,mix(2,5,part(.71,.91,p))]
 // What is typed goes letter by letter: the old letters away, then the new ones there. Backwards it takes itself back.
 const type=(a,b,k)=>{let s=0;while(s<a.length&&a[s]==b[s])s++;let e=0;while(e<a.length-s&&e<b.length-s&&a[a.length-1-e]==b[b.length-1-e])e++;const o=a.length-s-e,n=b.length-s-e,m=Math.round(k*(o+n));return a.slice(0,s)+(m<o?a.slice(s,a.length-e-m):b.slice(s,s+m-o))+a.slice(a.length-e)}
 const put=(n,t,k)=>{const c=code[n];if(c.was!==t){c.was=t;c.b.textContent=t||' '}c.i.style.opacity=k.toFixed(2)}
 let W=0,H=0,p=-1,shown=-1,back=0,turned=0
 const X=t=>{const m=W<700?26:Math.max(40,W*.05);return m+t/STEPS*(W-2*m)},rail=()=>H*(W<700?.68:.72),rise=()=>H*(W<700?.23:.24),Y=(b,t)=>rail()-(b?rise()*sm(2,3,t):0),tall=()=>W<700?88:132
 const draw=(b,t)=>{const g=ruler.getContext('2d'),k=dpr();g.setTransform(k,0,0,k,0,0);g.clearRect(0,0,W,H);g.fillStyle=g.strokeStyle='#06211f';const y=rail(),n=W<700?10:20
  for(let i=0;i<=STEPS*n;i++){const x=X(i/n),big=i%n==0;g.globalAlpha=big?1:.55;g.fillRect(x-1,H-(big?26:i%(n/2)==0?16:10),2,40)}
  g.globalAlpha=1;g.lineCap='round'
  const line=(br,from,to,w,al)=>{if(to<=from)return;g.lineWidth=w;g.globalAlpha=al;g.beginPath();for(let i=0;i<=60;i++){const q=mix(from,to,i/60);g.lineTo(X(q),Y(br,q))}g.stroke();g.globalAlpha=1}
  const far=b?4:reach;line(0,0,4,3,.28);line(0,0,b?2:t,9,1);line(0,b?2:t,b?4:Math.max(far,t),9,.28);if(b)line(1,2,t,9,1)
  g.font=`700 ${W<700?13:Math.max(16,Math.min(26,W*.0145))}px Text,sans-serif`;g.textAlign='center'
  const dot=(br,i,on,name,bad,good)=>{const x=X(i),yy=Y(br,i);g.globalAlpha=1;g.beginPath();g.arc(x,yy,W<700?8:11,0,7);g.fillStyle=on?(bad?'#fff':good?'#fff':'#06211f'):'#06211f';g.fill();g.lineWidth=4;if(on&&(bad||good)){g.stroke();g.beginPath();const r=4.5;if(bad){g.moveTo(x-r,yy-r);g.lineTo(x+r,yy+r);g.moveTo(x+r,yy-r);g.lineTo(x-r,yy+r)}else{g.moveTo(x-5,yy);g.lineTo(x-1.5,yy+4);g.lineTo(x+5.5,yy-4)}g.lineWidth=3;g.stroke()}g.fillStyle='#06211f'
   if(name){g.globalAlpha=on?1:.72;g.fillText(name,cl(x,34,W-44),yy+(W<700?27:39));g.globalAlpha=1}}
  ONE.forEach((s,i)=>{if(i<=far+.01)dot(0,i,b?i<=2||i==4:i<=t+.01,b&&i==3?'':s,i==4,false)})
  if(b)TWO.forEach((s,i)=>{if(s&&i<=t+.01)dot(1,i,true,s,false,i==5)})}
 let reach=0
 const show=(q,now)=>{const[b,t]=at(q);if(q==p&&!turned)return;turned=0;p=q
  reach=q<.02?0:q<.40?t:4
  // The tape runs back: everything undoes itself, because it is the same picture at an earlier time.
  back=q>.50&&q<.68?Math.min(sm(.50,.53,q),sm(.68,.655,q)):0
  put(0,b?THRESHOLDS:type(THRESHOLDS,LOWERED,part(2.25,2.95,t)),b?0:sm(2.2,2.4,t)*.62)
  put(5,b?type(MORE,LEAST,part(3.3,3.8,t)):MORE,b?sm(3.2,3.4,t)*.72:0)
  const R=Math.hypot(W,innerHeight)/92,f=b?0:sm(3.5,4,t),g=b?sm(4.45,5,t):0,o=code[b?5:0].l.getBoundingClientRect(),z=pin.getBoundingClientRect(),fx=o.left-z.left+o.width*.42,fy=o.top-z.top+o.height/2
  if(!still){wrong.style.transform=`translate(${fx}px,${fy}px) scale(${(f*R).toFixed(4)})`;right.style.transform=`translate(${fx}px,${fy}px) scale(${(g*R).toFixed(4)})`}
  const v=b?t>4.55?'python3 -m unittest\nOK':t>4.1?'python3 -m unittest':'':t>3.55?'python3 -m unittest\ntest_hint_for_next_tier: 1 != 2':t>3.1?'python3 -m unittest':'';if(verdict.textContent!=v)verdict.textContent=v
  const w=back?'◂◂ rewinding':b?(t>2.05?'second attempt':'as it was'):t>=.5?'first attempt':'';if(label.textContent!=w)label.textContent=w
  streaks.forEach(l=>{l.i.style.opacity=(back*l.o).toFixed(2);if(back){const far=W+l.w,x=(((l.x+(t-2)*l.v)%1)+1)%1*far-l.w;l.i.style.transform=`translate3d(${x.toFixed(1)}px,0,0)`}})
  // Which words are there, and how they come and go. Backwards they lean against the wind.
  const n=q<.345?0:q<.50?1:q<.695?2:q<.89?3:4,edge=[0,.345,.50,.695,.89,1]
  if(!still)story.forEach((s,i)=>{const a=edge[i],z=edge[i+1],inn=i?sm(a-.004,a+.022,q):1,out=i<4?1-sm(z-.022,z-.002,q):1,k=Math.min(inn,out);s.style.opacity=k.toFixed(3);s.style.visibility=k>.01?'visible':'hidden';if(k>.01)s.style.transform=`translate3d(${((i==2?1:-1)*(1-inn)*9+(i==2?-1:0)*(1-out)*9).toFixed(2)}vw,${i==2?0:((1-inn)*5-(1-out)*5).toFixed(2)}vh,0) skewX(${(i==2?back*9:0).toFixed(1)}deg)`})
  head.style.transform=`translate(${X(t).toFixed(1)}px,0)`;const hold=cl(X(t),tall()*.55,W-tall()*.55)-X(t);ride.style.transform=`translate(${hold.toFixed(1)}px,${(Y(b,t)-tall()-(W<700?3:4)).toFixed(1)}px)`;grab.style.opacity=q<.10?1:0
  head.setAttribute('aria-valuenow',Math.round(q*100));head.setAttribute('aria-valuetext',b?`second attempt, ${TWO[Math.floor(t)]||'step 2'}`:`${back?'going back, ':'first attempt, '}${ONE[Math.floor(t)]}`)
  draw(b,t);shown=n}
 const progress=()=>cl(-box.getBoundingClientRect().top/(box.offsetHeight-innerHeight)),to=q=>scrollTo({top:scrollY+box.getBoundingClientRect().top+q*(box.offsetHeight-innerHeight),behavior:'instant'})
 let soft=-1,moved=0
 const act=(q,now)=>{const[b,t]=at(q),go=now-moved<.18;pip.set(back?'walk':q>=.90?'pass':!b&&t>=3.98?'fail':t<.9?'idle':t%1>.12&&t<4?(b?t>4:t>3)?'run':t>(b?3:2)?'type':'think':'idle',now);pip.draw(now,back?-t*1.4:undefined)}
 scene(box,{tick(now,dt){if(!W)return;if(still){show(1,0);pip.act='pass';pip.draw(0,.3);return}
  const q=progress();if(soft<0||Math.abs(q-soft)>.25)soft=q;const e=soft;soft+=(q-soft)*(1-Math.exp(-dt*14));if(Math.abs(q-soft)<.00012)soft=q;if(e!=soft)moved=now;show(soft,now);act(soft,now)}})
 sized(ruler,()=>{W=ruler.clientWidth;H=ruler.clientHeight;turned=1;p=-1})
 // Dragging looks for the nearest moment at that place of the tape. At an end that is the way ahead: from the failure back in time.
 let drag=null
 const seek=x=>{let best=null,cost=1e9;const here=drag.p,b0=at(here)[0];for(let i=0;i<=1000;i++){const q=i/1000,[b,t]=at(q),d=Math.abs(X(t)-x),c=d+Math.abs(q-here)*(q<here?W*.62:W*.5)+(d>14?400:0);if(c<cost){cost=c;best=q}}drag.p=best;to(best)}
 if(!still){head.addEventListener('pointerdown',e=>{if(e.button)return;drag={p:progress(),off:e.clientX-X(at(progress())[1])};head.setPointerCapture(e.pointerId);e.preventDefault();head.focus({preventScroll:true})})
 head.addEventListener('pointermove',e=>{if(drag)seek(cl(e.clientX-drag.off,X(0),X(5)))})
 for(const n of['pointerup','pointercancel'])head.addEventListener(n,()=>drag=null)
 head.addEventListener('keydown',e=>{const d={ArrowRight:.03,ArrowUp:.03,ArrowLeft:-.03,ArrowDown:-.03,PageUp:.12,PageDown:-.12}[e.key];if(d){e.preventDefault();to(cl(progress()+d))}else if(e.key=='Home'||e.key=='End'){e.preventDefault();to(e.key=='End'?1:0)}})}
 else head.tabIndex=-1}

// ---------------------------------------------------------------- race
{const box=$('race'),lanes=all('.lane',box),pets=lanes.map((l,i)=>new Pet(l.querySelector('canvas'),['biscuit','mochi','tako'][i])),said=lanes.map(l=>l.querySelector('strong')),flag=box.querySelector('.flag')
 // Where each is at p, as a part of the way to the line.
 const way=[p=>part(.05,.56,p)**.8,p=>.5*part(.05,.35,p)+.5*sm(.30,.66,p),p=>.62*part(.05,.6,p)+.38*part(.55,.86,p)**1.4],done=[.56,.66,.86]
 let W=0,go=0,soft=-1,was=[0,0,0];sized(box.querySelector('.pin').appendChild(Object.assign(document.createElement('canvas'),{style:'position:absolute;width:100%;height:1px;top:0;visibility:hidden',ariaHidden:'true'})),()=>{W=innerWidth;go=1})
 scene(box,{tick(now,dt){const r=box.getBoundingClientRect(),q=still?1:cl(-r.top/(r.height-innerHeight));if(soft<0||Math.abs(q-soft)>.3)soft=q;soft+=(q-soft)*(1-Math.exp(-dt*12));if(still)soft=1
  const f=flag.offsetLeft;pets.forEach((p,i)=>{const c=lanes[i].querySelector('canvas'),w=c.offsetWidth,k=way[i](soft),over=soft>=done[i],x=k*(f-w*(i?.40:.86));c.style.transform=`translate(${x.toFixed(1)}px,0)`;p.set(over?(i?'pass':'fail'):'walk',now);p.draw(now,over?undefined:x/w*1.9+i*.3);if(still)p.draw(0,.35);said[i].classList.toggle('on',over);if(i==1)lanes[1].classList.toggle('won',over)})}})}

// ---------------------------------------------------------------- crew
{const box=$('pets'),names=$('names'),trick=$('trick');crew.then(m=>{const list=PETS.map((id,i)=>{const b=document.createElement('button'),c=document.createElement('canvas');c.width=m.w;c.height=m.h;b.type='button';b.append(c);b.setAttribute('aria-label',`${m[id].name} the ${m[id].animal}`);b.setAttribute('aria-pressed','false');box.append(b);names.append(Object.assign(document.createElement('span'),{textContent:m[id].name}));return{b,id,p:new Pet(c,id)}})
  let who=-1
  const pick=i=>{if(i==who)return;who=i;const n=performance.now()/1000;list.forEach((l,k)=>{l.b.setAttribute('aria-pressed',k==i);l.p.set(k==i?'trick':'idle',n)});const o=m[list[i].id];trick.textContent=`${o.name} the ${o.animal} ${o.does}.`;if(still){list.forEach((l,k)=>l.p.draw(0,k==i?1.9:0))}}
  list.forEach((l,i)=>{l.b.onpointerenter=l.b.onfocus=l.b.onclick=()=>{auto=0;pick(i)}});let auto=1,next=0;pick(0)
  // Until somebody touches one, they take turns.
  scene($('crew'),{tick(now){if(auto&&!still){if(!next)next=now+5;if(now>next){next=now+5;pick((who+1)%7)}}if(!still)list.forEach((l,i)=>l.p.draw(now,i==who?undefined:now+i*1.7))}})})}

// ---------------------------------------------------------------- effort: a plain line. At its far end light runs out from the mark
// through small square pixels, in rings, as it does in the program (crates/buddy/src/burst.rs, whose numbers these are).
{const c=$('wave'),dial=$('dial'),word=$('level'),means=$('means'),box=$('effort'),g=c.getContext('2d')
 const L=[['auto','What the model does by itself'],['low','Quick and cheap, for small changes'],['medium','A good balance for most work'],['high','Takes its time. For work with more than one step'],['max','Everything it has. Slow, and it costs the most']]
 const RINGS=[[.95,1],[.80,.72],[.34,.66],[1.10,.52],[.36,.86],[.36,.60],[1.25,.46]],ROUND=RINGS.reduce((a,b)=>a+b[0],0),ACROSS=.85,STEP=.045,SHADES=25,PARTS=10
 const LEFT=[30,20,54],RIGHT=[50,30,88],VIOLET=[104,66,214],LILAC=[164,150,190],WHITE=[250,246,255],NIGHT=[16,16,16],col=(a,b,k)=>a.map((v,i)=>v+(b[i]-v)*cl(k)),css=a=>`rgb(${a.map(Math.round).join()})`
 const chance=(x,y)=>{let h=Math.imul(x+7,374761393)+Math.imul(y+3,668265263);h=Math.imul(h^(h>>>13),1274126177);return((h^(h>>>16))>>>0)/4294967296}
 let at=2,x=2,on=0,t=0,W=0,H=0,moved=true,beat=-1,noise=new Float32Array(0),size=12,cols=0,rows=0
 const say=()=>{word.textContent=L[at][0];means.textContent=L[at][1];word.style.fontStretch=[70,40,74,112,151][at]+'%';box.classList.toggle('max',at==4);dial.setAttribute('aria-valuenow',at);dial.setAttribute('aria-valuetext',L[at][0])}
 const go=i=>{i=cl(i,0,4);if(i==at)return;if(i==4)t=0;at=i;moved=true;say();if(still)run()}
 const side=()=>W<700?34:Math.max(60,W*.08),X=i=>side()+i/4*(W-2*side()),line=()=>H-Math.min(H*.33,300)*.46
 const burst=()=>{const y=line(),fx=X(4)/size,fy=y/size,wide=cols,now=Math.floor(t/STEP)*STEP-.12,speed=wide/ACROSS,rings=[],tones=[]
  for(const n of[Math.floor(now/ROUND)-1,Math.floor(now/ROUND)]){if(n<0)continue;let a=n*ROUND;for(const[gap,strong]of RINGS){const age=now-a;a+=gap;if(age>=0&&age<2.4)rings.push([age+.05,strong])}}
  const gap=Math.max(1,size/7|0)
  for(let q=0;q<PARTS;q++){const near=1-Math.min(1,Math.abs((q+.5)/PARTS-fx/wide)*1.5),base=col(LEFT,RIGHT,q/(PARTS-1)),tint=col(LILAC,VIOLET,near);for(let b=0;b<SHADES;b++){const v=b/(SHADES-1);tones.push(css(col(NIGHT,col(col(base,tint,v*1.9),WHITE,(v-.5)/.42),on)))}
   const x0=Math.round(q*wide/PARTS)*size;g.fillStyle=tones[q*SHADES];g.fillRect(x0,0,Math.round((q+1)*wide/PARTS)*size-x0,H)}
  for(let j=0;j<rows;j++)for(let i=0;i<cols;i++){const d=Math.hypot(i-fx,j-fy);let best=0
   if(still)best=.62*Math.exp(-d/wide*5);else for(const[age,strong]of rings){const since=age-d/speed;if(since>=0){const v=strong*Math.exp(-1.5*d/wide-since*3.4);if(v>best)best=v}}
   const b=Math.min(SHADES-1,Math.round(best*(.84+.32*noise[j*cols+i])*(SHADES-1)));if(b){g.fillStyle=tones[Math.min(PARTS-1,i*PARTS/wide|0)*SHADES+b];g.fillRect(i*size+gap,j*size+gap,size-gap,size-gap)}}}
 const paint=()=>{const k=dpr();g.setTransform(k,0,0,k,0,0);g.clearRect(0,0,W,H);if(on>0)burst()
  const y=line(),mark=X(x),lit=on>.5,pale='#dcd3f7';g.fillStyle=lit?pale:'#3d3d3d';g.fillRect(X(0),y-2,X(4)-X(0),4);if(!lit){g.fillStyle='#ff7a4d';g.fillRect(X(0),y-2,mark-X(0),4)}
  g.font=`700 ${W<700?16:Math.max(18,Math.min(27,W*.0165))}px Text,sans-serif`;g.textAlign='center';g.lineJoin='round'
  L.forEach((l,i)=>{const q=X(i),there=i<=x+.02;g.beginPath();g.arc(q,y,W<700?6:8,0,7);g.fillStyle=lit?pale:there?'#ff7a4d':'#101010';g.fill();g.lineWidth=3;g.strokeStyle=lit?pale:there?'#ff7a4d':'#767676';g.stroke();if(lit){g.lineWidth=6;g.strokeStyle='rgba(30,20,54,.72)';g.strokeText(l[0],q,y+46)}g.fillStyle=lit?(i==at?'#fff':pale):i==at?'#ff8a5c':'#b5b5b5';g.fillText(l[0],q,y+46)})
  const r=W<700?15:20;g.save();g.translate(mark,y);g.rotate(Math.PI/4);g.fillStyle=lit?'#fff':'#ff7a4d';g.fillRect(-r/1.42,-r/1.42,r*1.42,r*1.42);g.restore()}
 scene(box,{tick(n,dt){if(!W)return;const want=at==4?1:0;if(still){x=at;on=want;paint();return}
  if(x!=at){x+=(at-x)*(1-Math.exp(-dt*15));if(Math.abs(at-x)<.004)x=at;moved=true}
  if(on!=want){on=want?Math.min(1,on+dt/.16):Math.max(0,on-dt/.28);moved=true}
  t+=dt;const now=Math.floor(t/STEP);if(on>0&&now!=beat){beat=now;moved=true}
  // At rest nothing is drawn.
  if(moved){moved=false;paint()}}})
 sized(c,()=>{W=c.clientWidth;H=c.clientHeight;size=Math.max(9,Math.round(W/112));cols=Math.ceil(W/size);rows=Math.ceil(H/size);noise=Float32Array.from({length:cols*rows},(_,i)=>chance(i%cols,i/cols|0));moved=true})
 const near=e=>{const b=dial.getBoundingClientRect();go(Math.round((e.clientX-b.left-side())/(W-2*side())*4))};let down=false
 dial.addEventListener('pointerdown',e=>{down=true;dial.setPointerCapture(e.pointerId);near(e)});dial.addEventListener('pointermove',e=>down&&near(e));for(const n of['pointerup','pointercancel'])dial.addEventListener(n,()=>down=false)
 dial.addEventListener('keydown',e=>{const d={ArrowRight:1,ArrowUp:1,ArrowLeft:-1,ArrowDown:-1}[e.key];if(d){e.preventDefault();go(at+d)}else if(e.key=='Home'||e.key=='End'){e.preventDefault();go(e.key=='End'?4:0)}});say()
 document.fonts.ready.then(()=>{moved=true})}

// ---------------------------------------------------------------- places
{const s=$('strip'),wide=()=>s.firstElementChild.offsetWidth+3;all('[data-go]').forEach(b=>b.onclick=()=>s.scrollBy({left:b.dataset.go*wide(),behavior:still?'auto':'smooth'}))
 let d=null;s.addEventListener('dragstart',e=>e.preventDefault());s.addEventListener('pointerdown',e=>{if(e.pointerType=='mouse'&&!e.button)d={x:e.clientX,l:s.scrollLeft}});addEventListener('pointermove',e=>{if(!d)return;if(Math.abs(e.clientX-d.x)>4)s.classList.add('drag');s.scrollLeft=d.l-(e.clientX-d.x)*1.2});addEventListener('pointerup',()=>{d=null;s.classList.remove('drag')})
 s.scrollLeft=wide()*.35}

// ---------------------------------------------------------------- the film and its parts
{const v=$('v'),box=$('parts'),C=[[0,'Ask','Fix the failing tests.'],[4.5,'It works','On layers above the folder.'],[10.9,'It went wrong','And it says so.'],[14,'Rewind','Back to the start, files too.'],[19.8,'Race','Three lanes, one check.'],[34.6,'Apply','Two files, after a look.']]
 C.forEach(c=>{const b=document.createElement('button');b.type='button';b.append(Object.assign(document.createElement('b'),{textContent:c[1]}),c[2]);b.onclick=()=>{const go=()=>{v.currentTime=c[0]+.05;v.play()};if(v.readyState)go();else{v.addEventListener('loadedmetadata',go,{once:true});v.preload='auto';v.load()}};box.append(b)})
 v.ontimeupdate=()=>{let n=0;C.forEach((c,i)=>{if(v.currentTime>=c[0])n=i});[...box.children].forEach((b,i)=>b.setAttribute('aria-current',i==n))}}

// ---------------------------------------------------------------- the end
{const box=$('bye'),list=PETS.map(id=>{const c=document.createElement('canvas');c.width=30;c.height=22;box.append(c);return new Pet(c,id)});scene(box,{tick:n=>list.forEach((p,i)=>{p.act='pass';p.draw(0,still?.35:n+i*.43)})})}
all('[data-copy]').forEach(b=>b.onclick=async()=>{const c=$(b.dataset.copy);try{await navigator.clipboard.writeText(c.textContent);b.textContent='Copied'}catch{getSelection().selectAllChildren(c);b.textContent='Selected'}setTimeout(()=>b.textContent='Copy',1600)})
