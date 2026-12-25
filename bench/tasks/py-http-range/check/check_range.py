from ranges import Unsatisfiable, content_range, parse_range

ok = {
    "bytes=0-99": (0, 100), "bytes=0-0": (0, 1), "bytes=999-999": (999, 1000), "bytes=500-": (500, 1000),
    "bytes=0-": (0, 1000), "bytes=-500": (500, 1000), "bytes=-1": (999, 1000), "bytes=-1000": (0, 1000),
    "bytes=-5000": (0, 1000), "bytes=990-5000": (990, 1000), "bytes=0-999": (0, 1000), "bytes=0-1000": (0, 1000),
}
for header, want in ok.items():
    got = parse_range(header, 1000)
    assert got is not None and tuple(got) == want, (header, got, want)
for header in ["items=0-5", "bytes=0-1,5-6", "bytes=", "bytes=-", "bytes=a-b", "bytes=5-2", "bytes=1-2-3", "bytes=--5", "0-5",
               "bytes=2000-1999"]:
    got = parse_range(header, 1000)
    assert got is None, (header, got)
for header, size in [("bytes=1000-", 1000), ("bytes=1000-1001", 1000), ("bytes=-0", 1000), ("bytes=0-", 0), ("bytes=-5", 0)]:
    try:
        got = parse_range(header, size)
    except Unsatisfiable:
        continue
    raise AssertionError((header, size, got))
assert content_range(0, 100, 1000) == "bytes 0-99/1000"
