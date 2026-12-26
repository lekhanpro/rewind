"""Takes values out of an original page, for assets and for finding where a port goes wrong.
   uv run -q --with selenium python tools/dump.py ID dark|light T 'EXPRESSION' FILE
The page is drawn at time T, then EXPRESSION is evaluated in it; every top level name of its script is in reach.
FILE.json gets JSON. Anything else gets the raw bytes of a typed array (little endian); FILE.z raw deflate, for kit::unpack."""
import base64, json, sys, zlib
from page import firefox, show

theme, version, t, code, path = sys.argv[1:]
JS = '''const v = window.eval(arguments[0]); if (arguments[1]) return JSON.stringify(v)
const b = new Uint8Array(v.buffer, v.byteOffset, v.byteLength); let s = ''
for (let i = 0; i < b.length; i += 32768) s += String.fromCharCode(...b.subarray(i, i + 32768)); return btoa(s)'''
with firefox() as d:
    show(d, theme, version, t)
    out = d.execute_script(JS, code, path.endswith('.json'))
if path.endswith('.json'):
    data = json.dumps(json.loads(out)).encode()
else:
    data = raw = base64.b64decode(out)
    print(len(raw), 'bytes')
    if path.endswith('.z'):
        z = zlib.compressobj(9, zlib.DEFLATED, -15)
        data = z.compress(raw) + z.flush()
open(path, 'wb').write(data)
print(path, len(data), 'bytes on disk')
