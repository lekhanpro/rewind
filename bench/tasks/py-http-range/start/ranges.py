"""Range requests for the download server."""


class Unsatisfiable(Exception):
    """Answer with 416."""


def parse_range(header, size):
    """The part of a `size` byte file to send, as (start, stop), or None for all of it."""
    if not header.startswith("bytes="):
        return None
    first, _, last = header[len("bytes="):].partition("-")
    start = int(first) if first else 0
    stop = int(last) if last else size
    if start > size:
        raise Unsatisfiable(header)
    return start, min(stop, size)


def content_range(start, stop, size):
    return f"bytes {start}-{stop}/{size}"
