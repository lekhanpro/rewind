"""uv run -q --with selenium python snap.py DIR T1 T2 ...      stills DIR/still-0.png ...
   uv run -q --with selenium python snap.py DIR video SECONDS   DIR/video.mp4, 20 frames a second
The page DIR/index.html must set window.shot = t => {draw the frame at time t, in seconds} once ready."""
import sys,time,subprocess,os,tempfile
from concurrent.futures import ThreadPoolExecutor
from selenium import webdriver
from selenium.webdriver.firefox.options import Options
D=os.path.abspath(sys.argv[1])
def start(w,h):
    o=Options();o.add_argument('-headless');o.binary_location='/usr/bin/firefox';d=webdriver.Firefox(options=o);d.set_window_size(w,h+86);d.get('file://'+D+'/index.html?t=0.01')
    for _ in range(80):
        if d.execute_script('return !!window.shot'): return d
        time.sleep(.25)
    raise SystemExit('window.shot was never set')
if sys.argv[2]=='video':
    n=int(float(sys.argv[3])*20);f=tempfile.mkdtemp(dir=D);K=2
    def work(k):
        d=start(1280,720)
        for i in range(k,n,K): d.execute_script(f'window.shot({i/20})');d.save_screenshot(f'{f}/{i:04d}.png')
        d.quit()
    with ThreadPoolExecutor(K) as e: list(e.map(work,range(K)))
    subprocess.run(['ffmpeg','-loglevel','error','-y','-framerate','20','-i',f'{f}/%04d.png','-c:v','libx264','-crf','17','-pix_fmt','yuv420p','-vf','scale=trunc(iw/2)*2:trunc(ih/2)*2',D+'/video.mp4'],check=True)
else:
    d=start(1536,864)
    for i,t in enumerate(sys.argv[2:]): d.execute_script(f'window.shot({t})');d.save_screenshot(f'{D}/still-{i}.png')
    d.quit()
