"""Range requests for the download server."""


class Unsatisfiable(Exception):
    """Answer with 416."""


def parse_range(header, size):
    """The part of a `size` byte file to send, as (start, stop), or None for all of it."""
    if not header.startswith("bytes=") or "," in header:
        return None
    first, _, last = header[len("bytes="):].partition("-")
    try:
        if not first:
            return size - int(last), size
        start = int(first)
        stop = int(last) + 1 if last else size
    except ValueError:
        return None
    if start >= size:
        raise Unsatisfiable(header)
    return start, min(stop, size)


def content_range(start, stop, size):
    return f"bytes {start}-{stop - 1}/{size}"
