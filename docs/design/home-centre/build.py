import re,json,os
D='/home/lekhan/Projects/rewind/docs/design/themes/'; I=open('inject.html').read(); os.makedirs('out',exist_ok=True)
N='/tmp/claude-1000/s/372611773803/scratchpad/art/themes/'
NEW=json.load(open('new.json')) if os.path.exists('new.json') else {}   # key: [loop seconds, opening moment]
import sys
for k in sys.argv[1:] or 'koi starry wave almond monet glass'.split()+list(NEW):
    h=open(N+k+'/index.html' if k in NEW else D+k+'.html').read(); L=[]
    for m in re.finditer(r"[\"']?page[\"']?: ?[\"'](#[0-9a-f]{6})",h):
        s=h[max(0,m.start()-10):m.start()+700]; g=lambda n:(re.search(r"[\"']?\b"+n+r"[\"']?: ?[\"'](#[0-9a-f]{6})",s) or [0,None])[1]
        L.append(dict(page=m[1],ink=g('ink') or g('text'),dim=g('dim'),box=g('box') or g('field'),accent=g('acc') or g('accent') or g('sun2') or g('sun') or g('red')))
    if k=='crane': L=[dict(page='#08080a',ink='#ece9e2',dim='#8b8a88',box='#131316',accent='#e8452c'),dict(page='#ece5d8',ink='#1d1b19',dim='#66615a',box='#e2dacb',accent='#b3341f')]
    if len(L)<2: print('??',k,L); continue
    lum=lambda c:sum(int(c[i:i+2],16) for i in (1,3,5)); L=sorted(L[:2],key=lambda x:lum(x['page']))
    for t,l in zip(('dark','light'),L):
        for f in l: l[f]=l[f] or ('#f0ede4' if t=='dark' else '#222')
        o=h.replace('location.search',repr('?theme='+t+'&t=2')); i=o.rindex('</body>') if '</body>' in o else len(o)
        open(f'out/{k}-{t}.html','w').write(o[:i]+I.replace('__LOOK__',json.dumps(l)).replace('__KEY__',k).replace('__LEN__',str(NEW.get(k,[24,0])[0])).replace('__START__',str(NEW.get(k,[24,0])[1])).replace('__DARK__',str(t=='dark').lower())+o[i:])
    print(k,L)
