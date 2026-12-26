"""What compare.py, dump.py and show.py share: the original pages in a headless Firefox, and a build of one theme alone."""
import contextlib, fcntl, os, re, subprocess, sys, time
from pathlib import Path

CRATE = Path(__file__).resolve().parent.parent
ROOT = CRATE.parent.parent
PAGES = ROOT / 'docs/design/themes'
WORK = Path(os.environ.get('CARGO_TARGET_DIR') or ROOT / 'target/themes-tool')
IDS = ['koi', 'starry', 'wave', 'fuji', 'almond', 'monet', 'glass', 'crane', 'blackhole', 'collision', 'nebula', 'neurons', 'leonardo']


def build(only):
    """Builds examples/show.rs in release mode with one theme alone (or 'all'), so that a file somebody else is in the
    middle of cannot break it. The build happens in a copy of the crate made of links."""
    d = WORK / 'port' / only
    (d / 'src').mkdir(parents=True, exist_ok=True)
    others = [i for i in IDS if only not in (i, 'all')]
    lib = (CRATE / 'src/lib.rs').read_text()
    for i in others:
        lib = re.sub(rf'^pub mod {i};\n|^.*{i}::Port::new.*\n', '', lib, flags=re.M)
    toml = '[workspace]\n[package]\nname = "rw-themes"\nversion = "0.0.0"\nedition = "2024"\n\n'
    toml += (CRATE / 'Cargo.toml').read_text().split('\n\n', 1)[1] + '\n[profile.release]\nlto = "thin"\n'
    for name, text in (('src/lib.rs', lib), ('Cargo.toml', toml)):
        if not (d / name).exists() or (d / name).read_text() != text:
            (d / name).write_text(text)
    links = [(d / n, CRATE / n) for n in ('assets', 'examples')]
    links += [(d / 'src' / p.name, p) for p in (CRATE / 'src').iterdir() if p.name != 'lib.rs' and p.stem not in others]
    for link, to in links:
        if not link.is_symlink():
            link.symlink_to(to)
    env = {**os.environ, 'CARGO_TARGET_DIR': str(d / 'target')}
    env.setdefault('CARGO_BUILD_JOBS', '2')
    if subprocess.run(['cargo', 'build', '-q', '--release', '--example', 'show'], cwd=d, env=env).returncode:
        sys.exit('it does not build')
    return d / 'target/release/examples/show'


@contextlib.contextmanager
def firefox():
    """One headless window of 1536 by 864, never more than two at a time on this machine."""
    from selenium import webdriver
    from selenium.webdriver.firefox.options import Options
    WORK.mkdir(parents=True, exist_ok=True)
    locks = [open(WORK / f'firefox-{n}.lock', 'w') for n in range(2)]
    while True:
        for lock in locks:
            with contextlib.suppress(BlockingIOError):
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
        else:
            time.sleep(.5)
            continue
        break
    o = Options()
    o.add_argument('-headless')
    o.binary_location = '/usr/bin/firefox'
    o.set_preference('layout.css.devPixelsPerPx', '1.0')
    d = webdriver.Firefox(options=o)
    try:
        d.set_window_size(1536, 864 + 86)
        w, h = d.execute_script('return [innerWidth, innerHeight]')
        if (w, h) != (1536, 864):
            d.set_window_size(1536 + 1536 - w, 950 + 864 - h)
        if (size := d.execute_script('return [innerWidth, innerHeight, devicePixelRatio]')) != [1536, 864, 1]:
            sys.exit(f'the window is {size}, not 1536 by 864')
        yield d
    finally:
        d.quit()
        for lock in locks:
            lock.close()


def show(d, theme, version, t):
    """Opens the page afresh at time t: almond and wave remember ink choices, so what was drawn before would show."""
    d.get(f'file://{PAGES}/{theme}.html?theme={version}&t={t}')
    for _ in range(120):
        if d.execute_script('return !!window.shot'):
            break
        time.sleep(.1)
    else:
        sys.exit(f'{theme}: window.shot was never set')
    # these two keep the writing of the name apart from shot(t); draw them as the running page does
    run = {'monet': f'intro=Math.min(1,{t}/.95);shot({t})', 'glass': f'draw({t},{t})'}.get(theme, f'shot({t})')
    d.execute_script('window.eval(arguments[0])', run)
    fonts = d.execute_script('return [...document.fonts].filter(f => f.status == "error").map(f => f.family)')
    if fonts:
        sys.exit(f'{theme}: fonts did not load: {fonts}')
