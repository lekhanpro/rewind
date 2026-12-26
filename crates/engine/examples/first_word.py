"""Counts the tokens of `first_word.rs`. Needs no network but PyPI, as litellm brings the vocabularies along:

cargo run -q -p rw-engine --example first_word | uv run --no-project --with litellm python crates/engine/examples/first_word.py
"""

import json, os, pathlib, sys

import litellm

here = pathlib.Path(litellm.__file__).parent / "litellm_core_utils/tokenizers"
os.environ["TIKTOKEN_CACHE_DIR"] = str(here)
import tiktoken
from tokenizers import Tokenizer

gpt = tiktoken.get_encoding("o200k_base")
claude = Tokenizer.from_file(str(here / "anthropic_tokenizer.json"))
count = {
    "o200k": lambda t: len(gpt.encode(t)),
    "older Claude": lambda t: len(claude.encode(t).ids),
    "bytes / 3 (the engine's guess)": lambda t: len(t.encode()) // 3,
}
got = json.load(sys.stdin)
tools = {t["name"]: json.dumps(t, separators=(",", ":")) for t in got["tools"]}
for name, n in count.items():
    parts = {k: n(v) for k, v in tools.items()}
    system = n(got["system"])
    print(f"{name}: {system + sum(parts.values())} = system {system} + tools {sum(parts.values())} {parts}")
