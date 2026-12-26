"""python3 tools/show.py ARGS...   builds the theme named in ARGS alone, in release mode, and runs examples/show.rs"""
import subprocess, sys
from page import IDS, build

sys.exit(subprocess.run([build(next((a for a in sys.argv[1:] if a in IDS), 'all')), *sys.argv[1:]]).returncode)
